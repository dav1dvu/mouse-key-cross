use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::audio::{AudioRouteMode, AudioStreamer};
use crate::clipboard::{
    apply_remote_clipboard, spawn_clipboard_listener, ClipboardGuard, ClipboardPayload,
};
use crate::config::AppConfig;
use crate::devices::HostInventory;
use crate::latency::{LatencyStats, LatencyTracker};
use crate::peer_hooks::{DeviceFilter, PeerHookController, PeerHookEvent};
use crate::protocol::{Edge, Packet, PACKET_SIZE};
use crate::state::Deduplicator;
use crate::sync_channel::{
    allocate_receive_path, read_stream_header, read_sync_message_interruptible, send_file_streamed,
    write_stream_header, write_sync_message, DeviceRoutingMsg, LayoutSyncMsg, StreamKind,
    SyncMessage, FILE_ACK_BYTE,
};
use crate::topology::DesktopTopology;
use crate::transport::{list_lan_ipv4_interfaces, ReliableQueue};
use crate::win32_input::{self, HighPerfGuard, InputInjector};

const PING_INTERVAL: Duration = Duration::from_millis(250);
const PEER_DEAD_TIMEOUT: Duration = Duration::from_millis(1200);
const IDLE_INPUT_RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineRole {
    A,
    B,
}

impl MachineRole {
    pub fn peer(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Deterministic, symmetric role assignment so both laptops always agree on
/// which laptop is Machine A and which is Machine B — stable across reboots even if DHCP changes IPs.
pub fn determine_local_role(
    local_hostname: &str,
    local_ip: Ipv4Addr,
    peer_hostname: &str,
    peer_ip: Ipv4Addr,
) -> MachineRole {
    let local_key = (local_hostname.to_ascii_lowercase(), local_ip);
    let peer_key = (peer_hostname.to_ascii_lowercase(), peer_ip);
    if local_key <= peer_key {
        MachineRole::A
    } else {
        MachineRole::B
    }
}

pub fn peer_offset_for_role(b_offset_from_a: (i32, i32), role: Option<MachineRole>) -> (i32, i32) {
    match role {
        Some(MachineRole::B) => (-b_offset_from_a.0, -b_offset_from_a.1),
        _ => b_offset_from_a,
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn persist_layout_to_disk(b_offset_from_a: (i32, i32), peer_offset: (i32, i32), updated_at_ms: u64) {
    let mut cfg = AppConfig::load();
    cfg.b_offset_from_a = Some(b_offset_from_a);
    cfg.peer_offset = peer_offset;
    cfg.layout_updated_at_ms = updated_at_ms;
    let _ = cfg.save();
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Idle,
    Searching {
        started_at: Instant,
        timeout_secs: Option<u64>,
    },
    Connected {
        peer_ip: Ipv4Addr,
        peer_name: String,
    },
}

#[derive(Debug, Clone)]
pub struct TransferItem {
    pub id: u64,
    pub filename: String,
    pub outgoing: bool,
    pub transferred: u64,
    pub total: u64,
    pub completed: bool,
    pub saved_path: Option<PathBuf>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SharedRuntimeState {
    pub status: ConnectionStatus,
    pub local_role: Option<MachineRole>,
    pub local_ip: String,
    pub local_inventory: HostInventory,
    pub peer_inventory: Option<HostInventory>,
    pub topology: DesktopTopology,
    pub b_offset_from_a: (i32, i32),
    pub layout_updated_at_ms: u64,
    pub latency: Option<LatencyStats>,
    pub audio_mode: AudioRouteMode,
    pub clipboard_enabled: bool,
    pub last_clipboard_note: String,
    pub transfers: Vec<TransferItem>,
    pub download_dir: PathBuf,
    pub peer_shared_mice: Option<Vec<String>>,
    pub peer_shared_keyboards: Option<Vec<String>>,
    pub local_shared_mice: Option<Vec<String>>,
    pub local_shared_keyboards: Option<Vec<String>>,
    pub status_message: String,
    pub minimize_to_tray_requested: bool,
}

#[derive(Debug)]
pub enum EngineCommand {
    StartPairing {
        timeout_secs: Option<u64>,
        manual_ip: Option<Ipv4Addr>,
    },
    StopPairing,
    Disconnect,
    UpdateTopology {
        b_offset_from_a: (i32, i32),
    },
    UpdateLocalDeviceFilter {
        shared_mice: Option<Vec<String>>,
        shared_keyboards: Option<Vec<String>>,
    },
    UpdatePeerDeviceFilter {
        shared_mice: Option<Vec<String>>,
        shared_keyboards: Option<Vec<String>>,
    },
    SetAudioRoute(AudioRouteMode),
    SetClipboardSync(bool),
    SetDownloadDir(PathBuf),
    SendFiles(Vec<PathBuf>),
    RefreshLocalDevices,
    Shutdown,
}

pub struct EngineHandle {
    pub state: Arc<Mutex<SharedRuntimeState>>,
    pub cmd_tx: Sender<EngineCommand>,
}

impl EngineHandle {
    pub fn start(cfg: &AppConfig, autostart_mode: bool) -> Result<Self> {
        let interfaces = list_lan_ipv4_interfaces();
        let local_ips: Vec<Ipv4Addr> = interfaces.iter().map(|i| i.ip).collect();
        let primary_ip = local_ips
            .first()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());

        let local_inventory = HostInventory::collect_local(primary_ip.clone());
        let default_peer_monitors = vec![crate::topology::MonitorRect {
            id: "PEER1".to_string(),
            name: "Peer Display (1920x1080)".to_string(),
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
            is_primary: true,
        }];
        let initial_b_offset = cfg.b_offset_from_a.unwrap_or(cfg.peer_offset);
        let topology = DesktopTopology::new(
            local_inventory.monitors.clone(),
            default_peer_monitors,
            initial_b_offset,
        );

        let initial_state = SharedRuntimeState {
            status: ConnectionStatus::Idle,
            local_role: None,
            local_ip: primary_ip,
            local_inventory,
            peer_inventory: None,
            topology,
            b_offset_from_a: initial_b_offset,
            layout_updated_at_ms: cfg.layout_updated_at_ms,
            latency: None,
            audio_mode: AudioRouteMode::LocalOnly,
            clipboard_enabled: cfg.clipboard_sync_enabled,
            last_clipboard_note: String::new(),
            transfers: Vec::new(),
            download_dir: PathBuf::from(&cfg.download_dir),
            peer_shared_mice: None,
            peer_shared_keyboards: None,
            local_shared_mice: cfg.shared_mouse_ids.clone(),
            local_shared_keyboards: cfg.shared_keyboard_ids.clone(),
            status_message: String::new(),
            minimize_to_tray_requested: false,
        };

        let state = Arc::new(Mutex::new(initial_state));
        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>();

        let cfg_clone = cfg.clone();
        let state_clone = Arc::clone(&state);
        let cmd_tx_clone = cmd_tx.clone();

        std::thread::Builder::new()
            .name("mkc-engine".to_string())
            .spawn(move || {
                if let Err(err) = run_engine_loop(
                    cfg_clone,
                    autostart_mode,
                    state_clone,
                    cmd_rx,
                    cmd_tx_clone,
                ) {
                    eprintln!("[ENGINE] fatal error: {err:#}");
                }
            })?;

        Ok(Self { state, cmd_tx })
    }
}

fn build_device_filter(
    inv: &HostInventory,
    shared_mice: &Option<Vec<String>>,
    shared_keyboards: &Option<Vec<String>>,
) -> DeviceFilter {
    let allowed_mice = shared_mice.as_ref().map(|ids| {
        inv.mice
            .iter()
            .filter(|m| ids.iter().any(|id| id == &m.id))
            .map(|m| m.handle_raw)
            .collect::<HashSet<u64>>()
    });
    let allowed_keyboards = shared_keyboards.as_ref().map(|ids| {
        inv.keyboards
            .iter()
            .filter(|k| ids.iter().any(|id| id == &k.id))
            .map(|k| k.handle_raw)
            .collect::<HashSet<u64>>()
    });
    DeviceFilter {
        allowed_mice,
        allowed_keyboards,
    }
}

fn run_engine_loop(
    cfg: AppConfig,
    autostart_mode: bool,
    state: Arc<Mutex<SharedRuntimeState>>,
    cmd_rx: Receiver<EngineCommand>,
    _self_tx: Sender<EngineCommand>,
) -> Result<()> {
    let _perf_guard = HighPerfGuard::enable();

    let (hook_tx, hook_rx) = mpsc::sync_channel::<PeerHookEvent>(4096);
    let (clip_tx, clip_rx) = mpsc::channel::<ClipboardPayload>();
    let clip_guard = Arc::new(ClipboardGuard::new(cfg.clipboard_sync_enabled));
    let _ = spawn_clipboard_listener(clip_tx, Arc::clone(&clip_guard));

    let (init_topo, init_filter) = {
        let s = state.lock().expect("state lock");
        (
            s.topology.clone(),
            build_device_filter(
                &s.local_inventory,
                &s.local_shared_mice,
                &s.local_shared_keyboards,
            ),
        )
    };

    let hooks = PeerHookController::start(hook_tx, init_topo, init_filter)?;

    // Hot-path UDP data socket (24800)
    let data_sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.data_port))?;
    data_sock.set_nonblocking(true)?;

    // Discovery UDP socket (24801)
    let disc_sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.discovery_port))?;
    let _ = disc_sock.set_broadcast(true);
    disc_sock.set_nonblocking(true)?;

    // Cold-path TCP sync listener (24802)
    let tcp_listener =
        TcpListener::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.sync_port)).ok();
    if let Some(ref l) = tcp_listener {
        let _ = l.set_nonblocking(true);
    }

    let mut injector = InputInjector::new();
    let mut reliable = ReliableQueue::new();
    let mut dedup = Deduplicator::new(256);
    let mut latency = LatencyTracker::new(64);
    let mut audio = AudioStreamer::new();

    let mut local_ips: Vec<Ipv4Addr> = list_lan_ipv4_interfaces().iter().map(|i| i.ip).collect();
    let mut peer_addr: Option<SocketAddr> = None;
    let mut searching_deadline: Option<Instant> = None;
    let mut is_searching = false;
    let mut manual_target_ip: Option<Ipv4Addr> = None;

    if autostart_mode {
        is_searching = true;
        searching_deadline = Some(
            Instant::now() + Duration::from_secs(crate::config::AUTOSTART_SEARCH_TIMEOUT_SECS),
        );
        if let Ok(mut s) = state.lock() {
            s.status = ConnectionStatus::Searching {
                started_at: Instant::now(),
                timeout_secs: Some(crate::config::AUTOSTART_SEARCH_TIMEOUT_SECS),
            };
        }
    }

    // Active TCP sync session channels (control + clipboard only; file transfers use isolated streams)
    let mut sync_tx: Option<Sender<SyncMessage>> = None;
    let mut sync_stop: Option<Arc<AtomicBool>> = None;
    let mut sync_alive: Option<Arc<AtomicBool>> = None;
    let tcp_dialing = Arc::new(AtomicBool::new(false));
    let mut last_tcp_connect_attempt = Instant::now() - Duration::from_secs(10);
    let mut connected_at: Option<Instant> = None;
    let mut last_iface_refresh = Instant::now() - Duration::from_secs(10);

    let mut mouse_seq: u32 = 0;
    let mut last_incoming_mouse_seq: u32 = 0;
    let mut ping_seq: u32 = 0;
    let mut last_ping_sent = Instant::now();
    let mut last_ping_timestamp = Instant::now();
    let mut last_peer_seen = Instant::now();
    let mut last_remote_input = Instant::now();
    let mut last_exit_edge = Edge::Right;
    let mut last_disc_broadcast = Instant::now() - Duration::from_secs(5);
    let mut last_stats_push = Instant::now();
    let mut active_remote_in = false;
    let mut next_transfer_id: u64 = 1;

    let mut udp_buf = [0u8; 64];
    let mut disc_buf = [0u8; 64];

    let start_control_session = |stream: TcpStream,
                                 state: &Arc<Mutex<SharedRuntimeState>>,
                                 clip_guard: &Arc<ClipboardGuard>,
                                 hooks_topology_tx: Sender<SyncMessage>|
     -> Option<(Sender<SyncMessage>, Arc<AtomicBool>, Arc<AtomicBool>)> {
        // CRITICAL on Windows: accepted sockets inherit nonblocking=true from TcpListener!
        // Resetting to blocking mode ensures read_timeout sleeps in kernel (0% CPU) instead of spinning!
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let reader_stream = stream.try_clone().ok()?;
        let mut writer_stream = stream;
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));

        let (out_tx, out_rx) = mpsc::channel::<SyncMessage>();

        // Writer thread
        let stop_w = Arc::clone(&stop);
        let alive_w = Arc::clone(&alive);
        std::thread::Builder::new()
            .name("mkc-sync-tx".to_string())
            .spawn(move || {
                while !stop_w.load(Ordering::Acquire) {
                    match out_rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(msg) => {
                            if write_sync_message(&mut writer_stream, &msg).is_err() {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                stop_w.store(true, Ordering::Release);
                alive_w.store(false, Ordering::Release);
            })
            .ok()?;

        // Reader thread (uses read_sync_message_interruptible so 200ms read timeouts NEVER desync frames)
        let stop_r = Arc::clone(&stop);
        let alive_r = Arc::clone(&alive);
        let state_r = Arc::clone(state);
        let clip_r = Arc::clone(clip_guard);
        std::thread::Builder::new()
            .name("mkc-sync-rx".to_string())
            .spawn(move || {
                let mut stream = reader_stream;
                while !stop_r.load(Ordering::Acquire) {
                    match read_sync_message_interruptible(&mut stream, &stop_r) {
                        Ok(msg) => match msg {
                            SyncMessage::Inventory(inv) => {
                                let _ = hooks_topology_tx.send(SyncMessage::Inventory(inv));
                            }
                            SyncMessage::LayoutUpdate(l) => {
                                let _ = hooks_topology_tx.send(SyncMessage::LayoutUpdate(l));
                            }
                            SyncMessage::DeviceRouting(r) => {
                                let _ = hooks_topology_tx.send(SyncMessage::DeviceRouting(r));
                            }
                            SyncMessage::ClipboardText(text) => {
                                let snippet: String = text.chars().take(60).collect();
                                let _ = apply_remote_clipboard(
                                    &ClipboardPayload::Text(text),
                                    &clip_r,
                                );
                                if let Ok(mut s) = state_r.lock() {
                                    s.last_clipboard_note = format!("Text: {snippet}");
                                }
                            }
                            SyncMessage::ClipboardImage {
                                width,
                                height,
                                compressed_dib,
                            } => {
                                let _ = apply_remote_clipboard(
                                    &ClipboardPayload::ImageDibZlib {
                                        compressed: compressed_dib,
                                        width,
                                        height,
                                    },
                                    &clip_r,
                                );
                                if let Ok(mut s) = state_r.lock() {
                                    s.last_clipboard_note = format!("Image: {width}x{height} px");
                                }
                            }
                            SyncMessage::FileStart(_)
                            | SyncMessage::FileChunk { .. }
                            | SyncMessage::FileComplete { .. } => {}
                        },
                        Err(_) => {
                            break;
                        }
                    }
                }
                stop_r.store(true, Ordering::Release);
                alive_r.store(false, Ordering::Release);
            })
            .ok()?;

        // Immediately send local inventory & saved canonical layout upon TCP connect
        if let Ok(s) = state.lock() {
            let _ = out_tx.send(SyncMessage::Inventory(s.local_inventory.clone()));
            let _ = out_tx.send(SyncMessage::LayoutUpdate(LayoutSyncMsg {
                b_offset_from_a: s.b_offset_from_a,
                updated_at_ms: s.layout_updated_at_ms,
            }));
        }

        Some((out_tx, stop, alive))
    };

    let (inbound_ctrl_tx, inbound_ctrl_rx) = mpsc::channel::<SyncMessage>();
    let (accepted_ctrl_tx, accepted_ctrl_rx) = mpsc::channel::<TcpStream>();

    loop {
        let mut did_work = false;

        // Reap dead TCP control session so we auto-reconnect cleanly (fixes permanent clipboard loss)
        if sync_alive
            .as_ref()
            .is_some_and(|alive| !alive.load(Ordering::Acquire))
        {
            sync_tx = None;
            if let Some(stop) = sync_stop.take() {
                stop.store(true, Ordering::SeqCst);
            }
            sync_alive = None;
        }

        // 1. Process UI / Tray commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            did_work = true;
            match cmd {
                EngineCommand::Shutdown => {
                    if let Some(peer) = peer_addr {
                        let leave = Packet::LeaveScreen {
                            id: reliable.alloc_id(),
                            pos_ratio: 32768,
                        }
                        .encode();
                        for _ in 0..3 {
                            let _ = data_sock.send_to(&leave, peer);
                        }
                    }
                    injector.release_all();
                    audio.stop();
                    if let Some(stop) = sync_stop.take() {
                        stop.store(true, Ordering::SeqCst);
                    }
                    return Ok(());
                }
                EngineCommand::StartPairing {
                    timeout_secs,
                    manual_ip,
                } => {
                    local_ips = list_lan_ipv4_interfaces().iter().map(|i| i.ip).collect();
                    manual_target_ip = manual_ip;
                    is_searching = true;
                    searching_deadline =
                        timeout_secs.map(|secs| Instant::now() + Duration::from_secs(secs));
                    if let Ok(mut s) = state.lock() {
                        s.status = ConnectionStatus::Searching {
                            started_at: Instant::now(),
                            timeout_secs,
                        };
                        s.status_message.clear();
                    }
                }
                EngineCommand::StopPairing => {
                    is_searching = false;
                    searching_deadline = None;
                    manual_target_ip = None;
                    if peer_addr.is_none() {
                        if let Ok(mut s) = state.lock() {
                            s.status = ConnectionStatus::Idle;
                            s.status_message.clear();
                        }
                    }
                }
                EngineCommand::Disconnect => {
                    if let Some(peer) = peer_addr.take() {
                        let leave = Packet::LeaveScreen {
                            id: reliable.alloc_id(),
                            pos_ratio: 32768,
                        }
                        .encode();
                        for _ in 0..3 {
                            let _ = data_sock.send_to(&leave, peer);
                        }
                    }
                    hooks.set_peer_online(false);
                    injector.release_all();
                    audio.stop();
                    reliable.clear();
                    sync_tx = None;
                    if let Some(stop) = sync_stop.take() {
                        stop.store(true, Ordering::SeqCst);
                    }
                    sync_alive = None;
                    connected_at = None;
                    is_searching = false;
                    searching_deadline = None;
                    if let Ok(mut s) = state.lock() {
                        s.status = ConnectionStatus::Idle;
                        s.local_role = None;
                        s.peer_inventory = None;
                        s.latency = None;
                        s.audio_mode = AudioRouteMode::LocalOnly;
                    }
                }
                EngineCommand::UpdateTopology { b_offset_from_a } => {
                    let updated_at_ms = now_epoch_ms();
                    let local_peer_offset = if let Ok(mut s) = state.lock() {
                        s.b_offset_from_a = b_offset_from_a;
                        s.layout_updated_at_ms = updated_at_ms;
                        let po = peer_offset_for_role(b_offset_from_a, s.local_role);
                        s.topology.peer_offset = po;
                        hooks.update_topology(s.topology.clone());
                        po
                    } else {
                        b_offset_from_a
                    };
                    persist_layout_to_disk(b_offset_from_a, local_peer_offset, updated_at_ms);
                    if let Some(ref tx) = sync_tx {
                        let _ = tx.send(SyncMessage::LayoutUpdate(LayoutSyncMsg {
                            b_offset_from_a,
                            updated_at_ms,
                        }));
                    }
                }
                EngineCommand::UpdateLocalDeviceFilter {
                    shared_mice,
                    shared_keyboards,
                } => {
                    if let Ok(mut s) = state.lock() {
                        s.local_shared_mice = shared_mice;
                        s.local_shared_keyboards = shared_keyboards;
                        let filter = build_device_filter(
                            &s.local_inventory,
                            &s.local_shared_mice,
                            &s.local_shared_keyboards,
                        );
                        hooks.update_device_filter(filter);
                    }
                }
                EngineCommand::UpdatePeerDeviceFilter {
                    shared_mice,
                    shared_keyboards,
                } => {
                    if let Ok(mut s) = state.lock() {
                        s.peer_shared_mice = shared_mice.clone();
                        s.peer_shared_keyboards = shared_keyboards.clone();
                    }
                    if let Some(ref tx) = sync_tx {
                        let _ = tx.send(SyncMessage::DeviceRouting(DeviceRoutingMsg {
                            target_shared_mice: shared_mice,
                            target_shared_keyboards: shared_keyboards,
                            audio_mode: None,
                        }));
                    }
                }
                EngineCommand::SetAudioRoute(mode) => {
                    match &mode {
                        AudioRouteMode::LocalOnly => {
                            audio.stop();
                            if let Some(ref tx) = sync_tx {
                                let _ = tx.send(SyncMessage::DeviceRouting(DeviceRoutingMsg {
                                    target_shared_mice: None,
                                    target_shared_keyboards: None,
                                    audio_mode: Some(AudioRouteMode::LocalOnly),
                                }));
                            }
                        }
                        AudioRouteMode::SendToPeer { target_speaker } => {
                            if let Some(SocketAddr::V4(v4)) = peer_addr {
                                let _ = audio.start_sender(
                                    *v4.ip(),
                                    cfg.audio_port,
                                    target_speaker.clone(),
                                );
                                if let Some(ref tx) = sync_tx {
                                    let _ = tx.send(SyncMessage::DeviceRouting(DeviceRoutingMsg {
                                        target_shared_mice: None,
                                        target_shared_keyboards: None,
                                        audio_mode: Some(AudioRouteMode::ReceiveFromPeer {
                                            local_speaker: target_speaker.clone(),
                                        }),
                                    }));
                                }
                            }
                        }
                        AudioRouteMode::ReceiveFromPeer { local_speaker } => {
                            let _ = audio.start_receiver(cfg.audio_port, local_speaker.clone());
                            if let Some(ref tx) = sync_tx {
                                let _ = tx.send(SyncMessage::DeviceRouting(DeviceRoutingMsg {
                                    target_shared_mice: None,
                                    target_shared_keyboards: None,
                                    audio_mode: Some(AudioRouteMode::SendToPeer {
                                        target_speaker: local_speaker.clone(),
                                    }),
                                }));
                            }
                        }
                    }
                    if let Ok(mut s) = state.lock() {
                        s.audio_mode = mode;
                    }
                }
                EngineCommand::SetClipboardSync(enabled) => {
                    clip_guard.set_enabled(enabled);
                    if let Ok(mut s) = state.lock() {
                        s.clipboard_enabled = enabled;
                    }
                }
                EngineCommand::SetDownloadDir(dir) => {
                    if let Ok(mut s) = state.lock() {
                        s.download_dir = dir;
                    }
                }
                EngineCommand::SendFiles(paths) => {
                    if let Some(SocketAddr::V4(v4)) = peer_addr {
                        let target_tcp = SocketAddr::V4(SocketAddrV4::new(*v4.ip(), cfg.sync_port));
                        for path in paths {
                            let tid = next_transfer_id;
                            next_transfer_id += 1;
                            let filename = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "file".to_string());
                            let total = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                            if let Ok(mut s) = state.lock() {
                                s.transfers.insert(
                                    0,
                                    TransferItem {
                                        id: tid,
                                        filename,
                                        outgoing: true,
                                        transferred: 0,
                                        total,
                                        completed: false,
                                        saved_path: Some(path.clone()),
                                        error: None,
                                    },
                                );
                                s.transfers.truncate(20);
                            }

                            let state_f = Arc::clone(&state);
                            std::thread::Builder::new()
                                .name("mkc-file-tx".to_string())
                                .spawn(move || {
                                    let res = TcpStream::connect_timeout(
                                        &target_tcp,
                                        Duration::from_secs(3),
                                    )
                                    .map_err(anyhow::Error::from)
                                    .and_then(|mut stream| {
                                        let _ = stream.set_nodelay(true);
                                        send_file_streamed(&mut stream, tid, &path, |sent, _| {
                                            if let Ok(mut s) = state_f.lock() {
                                                if let Some(item) = s
                                                    .transfers
                                                    .iter_mut()
                                                    .find(|t| t.id == tid && t.outgoing)
                                                {
                                                    item.transferred = sent;
                                                }
                                            }
                                        })
                                    });
                                    if let Ok(mut s) = state_f.lock() {
                                        if let Some(item) = s
                                            .transfers
                                            .iter_mut()
                                            .find(|t| t.id == tid && t.outgoing)
                                        {
                                            match res {
                                                Ok(sent) => {
                                                    item.transferred = sent;
                                                    item.completed = true;
                                                }
                                                Err(e) => {
                                                    item.error = Some(e.to_string());
                                                }
                                            }
                                        }
                                    }
                                })
                                .ok();
                        }
                    }
                }
                EngineCommand::RefreshLocalDevices => {
                    let ip = list_lan_ipv4_interfaces()
                        .first()
                        .map(|i| i.ip.to_string())
                        .unwrap_or_else(|| "127.0.0.1".to_string());
                    let inv = HostInventory::collect_local(ip.clone());
                    if let Ok(mut s) = state.lock() {
                        s.local_ip = ip;
                        s.topology.local_monitors = inv.monitors.clone();
                        s.local_inventory = inv.clone();
                        let filter = build_device_filter(
                            &s.local_inventory,
                            &s.local_shared_mice,
                            &s.local_shared_keyboards,
                        );
                        hooks.update_topology(s.topology.clone());
                        hooks.update_device_filter(filter);
                    }
                    if let Some(ref tx) = sync_tx {
                        let _ = tx.send(SyncMessage::Inventory(inv));
                    }
                }
            }
        }

        // 2. Process inbound TCP control updates (Inventory / Layout / DeviceRouting)
        while let Ok(msg) = inbound_ctrl_rx.try_recv() {
            did_work = true;
            match msg {
                SyncMessage::Inventory(inv) => {
                    if let Ok(mut s) = state.lock() {
                        s.topology.peer_monitors = inv.monitors.clone();
                        let my_ip = s
                            .local_ip
                            .parse::<Ipv4Addr>()
                            .unwrap_or(Ipv4Addr::LOCALHOST);
                        let peer_ip = match &s.status {
                            ConnectionStatus::Connected { peer_ip, .. } => *peer_ip,
                            _ => inv.ip.parse::<Ipv4Addr>().unwrap_or(Ipv4Addr::LOCALHOST),
                        };
                        let role = determine_local_role(
                            &s.local_inventory.hostname,
                            my_ip,
                            &inv.hostname,
                            peer_ip,
                        );
                        s.local_role = Some(role);
                        s.topology.peer_offset = peer_offset_for_role(s.b_offset_from_a, s.local_role);
                        if let ConnectionStatus::Connected { ref mut peer_name, .. } = s.status {
                            *peer_name = inv.hostname.clone();
                        }
                        s.peer_inventory = Some(inv);
                        hooks.update_topology(s.topology.clone());
                    }
                }
                SyncMessage::LayoutUpdate(l) => {
                    let mut reply_newer: Option<LayoutSyncMsg> = None;
                    let mut to_persist: Option<((i32, i32), (i32, i32), u64)> = None;
                    if let Ok(mut s) = state.lock() {
                        let accept = l.updated_at_ms > s.layout_updated_at_ms
                            || (l.updated_at_ms == s.layout_updated_at_ms
                                && s.local_role == Some(MachineRole::B));
                        if accept {
                            s.b_offset_from_a = l.b_offset_from_a;
                            s.layout_updated_at_ms = l.updated_at_ms;
                            let po = peer_offset_for_role(s.b_offset_from_a, s.local_role);
                            s.topology.peer_offset = po;
                            hooks.update_topology(s.topology.clone());
                            to_persist = Some((s.b_offset_from_a, po, s.layout_updated_at_ms));
                        } else if s.layout_updated_at_ms > l.updated_at_ms {
                            reply_newer = Some(LayoutSyncMsg {
                                b_offset_from_a: s.b_offset_from_a,
                                updated_at_ms: s.layout_updated_at_ms,
                            });
                        }
                    }
                    if let Some((b_off, po, ts)) = to_persist {
                        persist_layout_to_disk(b_off, po, ts);
                    }
                    if let Some(msg_back) = reply_newer {
                        if let Some(ref tx) = sync_tx {
                            let _ = tx.send(SyncMessage::LayoutUpdate(msg_back));
                        }
                    }
                }
                SyncMessage::DeviceRouting(r) => {
                    if r.target_shared_mice.is_some() || r.target_shared_keyboards.is_some() {
                        if let Ok(mut s) = state.lock() {
                            if let Some(m) = r.target_shared_mice {
                                s.local_shared_mice = Some(m);
                            }
                            if let Some(k) = r.target_shared_keyboards {
                                s.local_shared_keyboards = Some(k);
                            }
                            let filter = build_device_filter(
                                &s.local_inventory,
                                &s.local_shared_mice,
                                &s.local_shared_keyboards,
                            );
                            hooks.update_device_filter(filter);
                        }
                    }
                    if let Some(amode) = r.audio_mode {
                        match &amode {
                            AudioRouteMode::LocalOnly => audio.stop(),
                            AudioRouteMode::ReceiveFromPeer { local_speaker } => {
                                let _ = audio.start_receiver(cfg.audio_port, local_speaker.clone());
                            }
                            AudioRouteMode::SendToPeer { target_speaker } => {
                                if let Some(SocketAddr::V4(v4)) = peer_addr {
                                    let _ = audio.start_sender(
                                        *v4.ip(),
                                        cfg.audio_port,
                                        target_speaker.clone(),
                                    );
                                }
                            }
                        }
                        if let Ok(mut s) = state.lock() {
                            s.audio_mode = amode;
                        }
                    }
                }
                _ => {}
            }
        }

        // 3. Outgoing local clipboard -> TCP sync
        while let Ok(payload) = clip_rx.try_recv() {
            let mut send_failed = false;
            if let Some(ref tx) = sync_tx {
                match payload {
                    ClipboardPayload::Text(t) => {
                        let snippet: String = t.chars().take(60).collect();
                        if tx.send(SyncMessage::ClipboardText(t)).is_ok() {
                            if let Ok(mut s) = state.lock() {
                                s.last_clipboard_note = format!("Sent text: {snippet}");
                            }
                        } else {
                            send_failed = true;
                        }
                    }
                    ClipboardPayload::ImageDibZlib {
                        compressed,
                        width,
                        height,
                    } => {
                        if tx
                            .send(SyncMessage::ClipboardImage {
                                width,
                                height,
                                compressed_dib: compressed,
                            })
                            .is_ok()
                        {
                            if let Ok(mut s) = state.lock() {
                                s.last_clipboard_note = format!("Sent image: {width}x{height} px");
                            }
                        } else {
                            send_failed = true;
                        }
                    }
                }
            }
            if send_failed {
                sync_tx = None;
                if let Some(stop) = sync_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                sync_alive = None;
            }
        }

        // 4. Handle 60s autostart search timeout -> stop searching & minimize to tray!
        if is_searching {
            if let Some(deadline) = searching_deadline {
                if Instant::now() >= deadline {
                    is_searching = false;
                    searching_deadline = None;
                    if let Ok(mut s) = state.lock() {
                        s.status = ConnectionStatus::Idle;
                        s.minimize_to_tray_requested = true;
                        s.status_message =
                            "No peer found after 60s — minimized to tray.".to_string();
                    }
                }
            }
        }

        // 5. Discovery broadcast & listener on UDP 24801
        // Refresh local LAN/Wi-Fi interfaces periodically while searching (critical after Windows boot
        // when Wi-Fi connects 5-20s after --autostart launches, preventing self-pairing!).
        if (is_searching || local_ips.is_empty())
            && last_iface_refresh.elapsed() >= Duration::from_secs(2)
        {
            last_iface_refresh = Instant::now();
            let refreshed = list_lan_ipv4_interfaces();
            if !refreshed.is_empty() {
                local_ips = refreshed.iter().map(|i| i.ip).collect();
                let primary_ip = refreshed[0].ip.to_string();
                if let Ok(mut s) = state.lock() {
                    if s.local_ip != primary_ip {
                        s.local_ip = primary_ip.clone();
                        s.local_inventory.ip = primary_ip;
                    }
                }
            }
        }

        if is_searching && peer_addr.is_none() && last_disc_broadcast.elapsed() >= Duration::from_millis(400) {
            last_disc_broadcast = Instant::now();
            let req = Packet::DiscoverReq {
                reply_port: cfg.discovery_port,
            }
            .encode();

            if let Some(target_ip) = manual_target_ip {
                let _ = disc_sock.send_to(
                    &req,
                    SocketAddr::V4(SocketAddrV4::new(target_ip, cfg.discovery_port)),
                );
            } else {
                let ifaces = list_lan_ipv4_interfaces();
                if !ifaces.is_empty() {
                    local_ips = ifaces.iter().map(|i| i.ip).collect();
                }
                for iface in &ifaces {
                    // Bind per-interface socket so VPNs (CloudflareWARP/Tailscale) never hijack Wi-Fi broadcasts
                    if let Ok(tx_sock) = UdpSocket::bind(SocketAddrV4::new(iface.ip, 0)) {
                        let _ = tx_sock.set_broadcast(true);
                        let _ = tx_sock.send_to(
                            &req,
                            SocketAddr::V4(SocketAddrV4::new(iface.broadcast, cfg.discovery_port)),
                        );
                        let _ = tx_sock.send_to(
                            &req,
                            SocketAddr::V4(SocketAddrV4::new(
                                Ipv4Addr::BROADCAST,
                                cfg.discovery_port,
                            )),
                        );
                    }
                }
                if ifaces.is_empty() {
                    let _ = disc_sock.send_to(
                        &req,
                        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, cfg.discovery_port)),
                    );
                }
            }
        }

        while let Ok((n, src)) = disc_sock.recv_from(&mut disc_buf) {
            if n != PACKET_SIZE {
                continue;
            }
            let SocketAddr::V4(src_v4) = src else {
                continue;
            };
            let src_ip = *src_v4.ip();
            if src_ip.is_loopback() || local_ips.contains(&src_ip) {
                continue;
            }
            match Packet::decode(&disc_buf[..n]) {
                Ok(Packet::DiscoverReq { reply_port }) => {
                    if is_searching || peer_addr.is_some() {
                        let resp = Packet::DiscoverResp {
                            data_port: cfg.data_port,
                        }
                        .encode();
                        let reply_addr = SocketAddr::V4(SocketAddrV4::new(
                            src_ip,
                            if reply_port == 0 {
                                src.port()
                            } else {
                                reply_port
                            },
                        ));
                        let _ = disc_sock.send_to(&resp, reply_addr);
                        if peer_addr.is_none() && is_searching {
                            peer_addr = Some(SocketAddr::V4(SocketAddrV4::new(src_ip, cfg.data_port)));
                            connected_at = Some(Instant::now());
                            is_searching = false;
                            searching_deadline = None;
                            last_peer_seen = Instant::now();
                            hooks.set_peer_online(true);
                            if let Ok(mut s) = state.lock() {
                                let my_ip = s
                                    .local_ip
                                    .parse::<Ipv4Addr>()
                                    .unwrap_or(Ipv4Addr::LOCALHOST);
                                s.local_role = Some(if my_ip <= src_ip {
                                    MachineRole::A
                                } else {
                                    MachineRole::B
                                });
                                s.topology.peer_offset =
                                    peer_offset_for_role(s.b_offset_from_a, s.local_role);
                                hooks.update_topology(s.topology.clone());
                                s.status = ConnectionStatus::Connected {
                                    peer_ip: src_ip,
                                    peer_name: src_ip.to_string(),
                                };
                            }
                        }
                    }
                }
                Ok(Packet::DiscoverResp { data_port }) => {
                    if peer_addr.is_none() && is_searching {
                        let port = if data_port == 0 {
                            cfg.data_port
                        } else {
                            data_port
                        };
                        peer_addr = Some(SocketAddr::V4(SocketAddrV4::new(src_ip, port)));
                        connected_at = Some(Instant::now());
                        is_searching = false;
                        searching_deadline = None;
                        last_peer_seen = Instant::now();
                        hooks.set_peer_online(true);
                        if let Ok(mut s) = state.lock() {
                            let my_ip = s
                                .local_ip
                                .parse::<Ipv4Addr>()
                                .unwrap_or(Ipv4Addr::LOCALHOST);
                            s.local_role = Some(if my_ip <= src_ip {
                                MachineRole::A
                            } else {
                                MachineRole::B
                            });
                            s.topology.peer_offset =
                                peer_offset_for_role(s.b_offset_from_a, s.local_role);
                            hooks.update_topology(s.topology.clone());
                            s.status = ConnectionStatus::Connected {
                                peer_ip: src_ip,
                                peer_name: src_ip.to_string(),
                            };
                        }
                    }
                }
                _ => {}
            }
        }

        // 6. Accept or initiate Cold-Path TCP Sync channel when paired
        // Incoming connections are classified via 4-byte stream header (Control vs FileTransfer)
        // so file transfers NEVER interfere with or break the Clipboard/Control TCP session!
        if let Some(ref listener) = tcp_listener {
            while let Ok((mut stream, _addr)) = listener.accept() {
                let state_a = Arc::clone(&state);
                let ctrl_tx_a = accepted_ctrl_tx.clone();
                let _ = std::thread::Builder::new()
                    .name("mkc-tcp-accept".to_string())
                    .spawn(move || {
                        // CRITICAL on Windows: accepted sockets inherit nonblocking=true from TcpListener!
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let stop = AtomicBool::new(false);
                        match read_stream_header(&mut stream, &stop) {
                            Ok(StreamKind::Control) => {
                                let _ = ctrl_tx_a.send(stream);
                            }
                            Ok(StreamKind::FileTransfer) => {
                                handle_incoming_file_stream(stream, state_a);
                            }
                            Err(_) => {}
                        }
                    });
            }
        }

        while let Ok(stream) = accepted_ctrl_rx.try_recv() {
            did_work = true;
            if let Some(old_stop) = sync_stop.take() {
                old_stop.store(true, Ordering::SeqCst);
            }
            sync_tx = None;
            sync_alive = None;
            if let Some((tx, stop, alive)) =
                start_control_session(stream, &state, &clip_guard, inbound_ctrl_tx.clone())
            {
                sync_tx = Some(tx);
                sync_stop = Some(stop);
                sync_alive = Some(alive);
            }
        }

        if let Some(SocketAddr::V4(peer_v4)) = peer_addr {
            if sync_tx.is_none()
                && !tcp_dialing.load(Ordering::Acquire)
                && last_tcp_connect_attempt.elapsed() >= Duration::from_secs(1)
            {
                let my_ip = local_ips.first().copied().unwrap_or(Ipv4Addr::LOCALHOST);
                let allow_fallback = connected_at
                    .map(|t| t.elapsed() >= Duration::from_millis(2500))
                    .unwrap_or(true);
                // Higher IP initiates TCP connect immediately; lower IP acts as fallback after 2.5s.
                // Dial asynchronously on a worker thread so the UDP mouse/keyboard hot loop NEVER stalls!
                if my_ip >= *peer_v4.ip() || allow_fallback {
                    last_tcp_connect_attempt = Instant::now();
                    tcp_dialing.store(true, Ordering::Release);
                    let target = SocketAddr::V4(SocketAddrV4::new(*peer_v4.ip(), cfg.sync_port));
                    let dialing_flag = Arc::clone(&tcp_dialing);
                    let ctrl_tx_d = accepted_ctrl_tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("mkc-tcp-dial".to_string())
                        .spawn(move || {
                            if let Ok(mut stream) =
                                TcpStream::connect_timeout(&target, Duration::from_millis(500))
                            {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_nodelay(true);
                                if write_stream_header(&mut stream, StreamKind::Control).is_ok() {
                                    let _ = ctrl_tx_d.send(stream);
                                }
                            }
                            dialing_flag.store(false, Ordering::Release);
                        });
                }
            }
        }

        // 7. HOT PATH: Outgoing Hook Events -> UDP 24800
        while let Ok(ev) = hook_rx.try_recv() {
            did_work = true;
            let Some(peer) = peer_addr else {
                hooks.set_remote_active(false);
                continue;
            };
            match ev {
                PeerHookEvent::EnterRemote {
                    edge, pos_ratio, ..
                } => {
                    last_exit_edge = edge;
                    let id = reliable.alloc_id();
                    let bytes = Packet::EnterScreen {
                        id,
                        edge,
                        pos_ratio,
                    }
                    .encode();
                    let _ = data_sock.send_to(&bytes, peer);
                    reliable.track(id, bytes);
                }
                PeerHookEvent::EmergencyReturn => {
                    let id = reliable.alloc_id();
                    let bytes = Packet::ReleaseAll { id }.encode();
                    let _ = data_sock.send_to(&bytes, peer);
                    reliable.clear();
                    hooks.set_remote_active(false);
                }
                PeerHookEvent::MouseMove { dx, dy } => {
                    mouse_seq = mouse_seq.wrapping_add(1);
                    let bytes = Packet::MouseMove {
                        seq: mouse_seq,
                        dx,
                        dy,
                    }
                    .encode();
                    let _ = data_sock.send_to(&bytes, peer);
                }
                PeerHookEvent::MouseButton { button, down } => {
                    let id = reliable.alloc_id();
                    let bytes = Packet::MouseButton { id, button, down }.encode();
                    let _ = data_sock.send_to(&bytes, peer);
                    reliable.track(id, bytes);
                }
                PeerHookEvent::MouseWheel { delta, horizontal } => {
                    let id = reliable.alloc_id();
                    let bytes = Packet::MouseWheel {
                        id,
                        delta,
                        horizontal,
                    }
                    .encode();
                    let _ = data_sock.send_to(&bytes, peer);
                    reliable.track(id, bytes);
                }
                PeerHookEvent::KeyEvent { vk, scan, flags } => {
                    let id = reliable.alloc_id();
                    let bytes = Packet::KeyEvent {
                        id,
                        vk,
                        scan,
                        flags,
                    }
                    .encode();
                    let _ = data_sock.send_to(&bytes, peer);
                    reliable.track(id, bytes);
                }
            }
        }

        // 8. HOT PATH: Incoming UDP 24800 Packets
        loop {
            match data_sock.recv_from(&mut udp_buf) {
                Ok((n, src)) => {
                    did_work = true;
                    if n != PACKET_SIZE {
                        continue;
                    }
                    let Ok(pkt) = Packet::decode(&udp_buf[..n]) else {
                        continue;
                    };
                    if let Some(peer) = peer_addr {
                        if src.ip() != peer.ip() {
                            continue;
                        }
                    } else {
                        continue;
                    }
                    last_peer_seen = Instant::now();

                    match pkt {
                        Packet::Ack { id } => {
                            reliable.ack(id);
                        }
                        Packet::Pong { seq, .. } => {
                            if seq == ping_seq {
                                latency.record_us(last_ping_timestamp.elapsed().as_micros() as u64);
                            }
                        }
                        Packet::Ping { seq, timestamp_us } => {
                            let pong = Packet::Pong { seq, timestamp_us }.encode();
                            let _ = data_sock.send_to(&pong, src);
                        }
                        Packet::EnterScreen {
                            id,
                            edge,
                            pos_ratio,
                        } => {
                            let ack = Packet::Ack { id }.encode();
                            let _ = data_sock.send_to(&ack, src);
                            if dedup.check_and_insert(id) {
                                active_remote_in = true;
                                last_remote_input = Instant::now();
                                let entry_edge = edge.opposite();
                                let screen = win32_input::get_virtual_screen();
                                let (x, y) = screen.entry_point(entry_edge, pos_ratio);
                                win32_input::set_cursor_pos(x, y);
                            }
                        }
                        Packet::LeaveScreen { id, pos_ratio } => {
                            let ack = Packet::Ack { id }.encode();
                            let _ = data_sock.send_to(&ack, src);
                            if hooks.is_remote_active() {
                                hooks.set_remote_active(false);
                                reliable.clear();
                                let screen = win32_input::get_virtual_screen();
                                let (x, y) = screen.entry_point(last_exit_edge, pos_ratio);
                                win32_input::set_cursor_pos(x, y);
                            }
                            if active_remote_in {
                                active_remote_in = false;
                                injector.release_all();
                            }
                        }
                        Packet::MouseMove { seq, dx, dy } => {
                            if crate::state::is_newer_seq(seq, last_incoming_mouse_seq) {
                                last_incoming_mouse_seq = seq;
                                last_remote_input = Instant::now();
                                injector.move_mouse_relative(dx, dy);

                                if active_remote_in {
                                    let (cx, cy) = win32_input::get_cursor_pos();
                                    let cross = state
                                        .lock()
                                        .ok()
                                        .and_then(|s| s.topology.check_exit_to_peer(cx, cy));
                                    if let Some(c) = cross {
                                        active_remote_in = false;
                                        injector.release_all();
                                        let leave = Packet::LeaveScreen {
                                            id: reliable.alloc_id(),
                                            pos_ratio: c.pos_ratio,
                                        }
                                        .encode();
                                        let _ = data_sock.send_to(&leave, src);
                                    }
                                }
                            }
                        }
                        Packet::MouseButton { id, button, down } => {
                            let ack = Packet::Ack { id }.encode();
                            let _ = data_sock.send_to(&ack, src);
                            if dedup.check_and_insert(id) {
                                last_remote_input = Instant::now();
                                injector.mouse_button(button, down);
                            }
                        }
                        Packet::MouseWheel {
                            id,
                            delta,
                            horizontal,
                        } => {
                            let ack = Packet::Ack { id }.encode();
                            let _ = data_sock.send_to(&ack, src);
                            if dedup.check_and_insert(id) {
                                last_remote_input = Instant::now();
                                injector.mouse_wheel(delta, horizontal);
                            }
                        }
                        Packet::KeyEvent {
                            id,
                            vk,
                            scan,
                            flags,
                        } => {
                            let ack = Packet::Ack { id }.encode();
                            let _ = data_sock.send_to(&ack, src);
                            if dedup.check_and_insert(id) {
                                last_remote_input = Instant::now();
                                injector.key_event(vk, scan, flags);
                            }
                        }
                        Packet::ReleaseAll { id } => {
                            let ack = Packet::Ack { id }.encode();
                            let _ = data_sock.send_to(&ack, src);
                            injector.release_all();
                            active_remote_in = false;
                        }
                        Packet::DiscoverReq { .. } | Packet::DiscoverResp { .. } => {}
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::ConnectionReset => {
                    // Failsafe Layer 1: Immediate reclaim when peer closes suddenly
                    if hooks.is_remote_active() {
                        hooks.set_remote_active(false);
                        reliable.clear();
                    }
                    break;
                }
                Err(_) => break,
            }
        }

        // 9. Retransmit reliable packets + Deadman Watchdog (1.2s)
        let now = Instant::now();
        if let Some(peer) = peer_addr {
            for pkt in reliable.collect_retransmits(now) {
                let _ = data_sock.send_to(&pkt, peer);
            }

            if last_ping_sent.elapsed() >= PING_INTERVAL {
                ping_seq = ping_seq.wrapping_add(1);
                last_ping_sent = now;
                last_ping_timestamp = now;
                let ping = Packet::Ping {
                    seq: ping_seq,
                    timestamp_us: 0,
                }
                .encode();
                let _ = data_sock.send_to(&ping, peer);
            }

            // Failsafe Layer 2: Deadman watchdog
            if last_peer_seen.elapsed() >= PEER_DEAD_TIMEOUT {
                hooks.set_peer_online(false);
                injector.release_all();
                audio.stop();
                reliable.clear();
                peer_addr = None;
                sync_tx = None;
                if let Some(stop) = sync_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                sync_alive = None;
                connected_at = None;
                if let Ok(mut s) = state.lock() {
                    s.status = ConnectionStatus::Idle;
                    s.local_role = None;
                    s.peer_inventory = None;
                    s.latency = None;
                    s.audio_mode = AudioRouteMode::LocalOnly;
                    s.status_message = "Peer disconnected — local input reclaimed.".to_string();
                }
            }
        }

        if injector.has_held_inputs() && last_remote_input.elapsed() >= IDLE_INPUT_RELEASE_TIMEOUT
        {
            injector.release_all();
        }

        if last_stats_push.elapsed() >= Duration::from_millis(500) {
            last_stats_push = now;
            if let Ok(mut s) = state.lock() {
                s.latency = latency.stats();
            }
        }

        if !did_work {
            // Sleep slightly longer when completely idle (0% CPU), 1ms when paired for <1ms jitter
            if peer_addr.is_some() {
                std::thread::sleep(Duration::from_millis(1));
            } else {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    }
}

/// Handles a dedicated incoming TCP file transfer stream cleanly in isolation from
/// the control/clipboard channel. Uses `read_sync_message_interruptible` so Wi-Fi jitter
/// never desyncs chunks, and sends a 1-byte ACK on `FileComplete` before closing.
fn handle_incoming_file_stream(mut stream: TcpStream, state: Arc<Mutex<SharedRuntimeState>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let stop = AtomicBool::new(false);
    let mut open_files: HashMap<u64, (File, PathBuf, u64, u64)> = HashMap::new();

    loop {
        match read_sync_message_interruptible(&mut stream, &stop) {
            Ok(SyncMessage::FileStart(meta)) => {
                let download_dir = state
                    .lock()
                    .map(|s| s.download_dir.clone())
                    .unwrap_or_else(|_| crate::config::default_download_dir());
                match allocate_receive_path(&download_dir, &meta.filename)
                    .and_then(|path| File::create(&path).map(|f| (f, path)).map_err(Into::into))
                {
                    Ok((file, path)) => {
                        if let Ok(mut s) = state.lock() {
                            s.transfers.insert(
                                0,
                                TransferItem {
                                    id: meta.transfer_id,
                                    filename: meta.filename.clone(),
                                    outgoing: false,
                                    transferred: 0,
                                    total: meta.total_bytes,
                                    completed: false,
                                    saved_path: Some(path.clone()),
                                    error: None,
                                },
                            );
                            s.transfers.truncate(20);
                        }
                        open_files.insert(meta.transfer_id, (file, path, 0, meta.total_bytes));
                    }
                    Err(e) => {
                        if let Ok(mut s) = state.lock() {
                            s.transfers.insert(
                                0,
                                TransferItem {
                                    id: meta.transfer_id,
                                    filename: meta.filename,
                                    outgoing: false,
                                    transferred: 0,
                                    total: meta.total_bytes,
                                    completed: false,
                                    saved_path: None,
                                    error: Some(e.to_string()),
                                },
                            );
                            s.transfers.truncate(20);
                        }
                        break;
                    }
                }
            }
            Ok(SyncMessage::FileChunk { transfer_id, data }) => {
                if let Some((file, _path, written, _total)) = open_files.get_mut(&transfer_id) {
                    if let Err(e) = file.write_all(&data) {
                        if let Ok(mut s) = state.lock() {
                            if let Some(item) = s
                                .transfers
                                .iter_mut()
                                .find(|t| t.id == transfer_id && !t.outgoing)
                            {
                                item.error = Some(e.to_string());
                            }
                        }
                        break;
                    }
                    *written += data.len() as u64;
                    let cur = *written;
                    if let Ok(mut s) = state.lock() {
                        if let Some(item) = s
                            .transfers
                            .iter_mut()
                            .find(|t| t.id == transfer_id && !t.outgoing)
                        {
                            item.transferred = cur;
                        }
                    }
                }
            }
            Ok(SyncMessage::FileComplete { transfer_id }) => {
                if let Some((mut file, _path, written, _total)) = open_files.remove(&transfer_id) {
                    let _ = file.flush();
                    if let Ok(mut s) = state.lock() {
                        if let Some(item) = s
                            .transfers
                            .iter_mut()
                            .find(|t| t.id == transfer_id && !t.outgoing)
                        {
                            item.transferred = written;
                            item.completed = true;
                        }
                    }
                }
                let _ = stream.write_all(&[FILE_ACK_BYTE]);
                let _ = stream.flush();
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_role_assignment_is_symmetric_and_consistent() {
        let ip_a = Ipv4Addr::new(192, 168, 0, 100);
        let ip_b = Ipv4Addr::new(192, 168, 0, 105);

        let role_lap1 = determine_local_role("ALPHA-LAP", ip_a, "BETA-LAP", ip_b);
        let role_lap2 = determine_local_role("BETA-LAP", ip_b, "ALPHA-LAP", ip_a);
        assert_eq!(role_lap1, MachineRole::A);
        assert_eq!(role_lap2, MachineRole::B);
        assert_eq!(role_lap1.peer(), role_lap2);

        // Even if DHCP swaps IPs, hostname ordering keeps A and B identical!
        let role_lap1_new_ip = determine_local_role("ALPHA-LAP", ip_b, "BETA-LAP", ip_a);
        let role_lap2_new_ip = determine_local_role("BETA-LAP", ip_a, "ALPHA-LAP", ip_b);
        assert_eq!(role_lap1_new_ip, MachineRole::A);
        assert_eq!(role_lap2_new_ip, MachineRole::B);

        // Canonical b_offset_from_a = (+1920, 0) means B is right of A -> A|B on both PCs
        assert_eq!(peer_offset_for_role((1920, 0), Some(MachineRole::A)), (1920, 0));
        assert_eq!(peer_offset_for_role((1920, 0), Some(MachineRole::B)), (-1920, 0));
    }

    #[test]
    fn dedicated_tcp_file_transfer_completes_gracefully_with_ack() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        let tmp_dir = std::env::temp_dir().join(format!(
            "mkc_test_xfer_{}",
            now_epoch_ms()
        ));
        let src_dir = tmp_dir.join("src");
        let dst_dir = tmp_dir.join("dst");
        std::fs::create_dir_all(&src_dir).expect("mkdir src");
        std::fs::create_dir_all(&dst_dir).expect("mkdir dst");

        // 256 KB test payload (> 4 chunks of 64 KB)
        let payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
        let src_path = src_dir.join("sample_video.bin");
        std::fs::write(&src_path, &payload).expect("write src");

        let dummy_inv = HostInventory {
            hostname: "TEST-PC".to_string(),
            ip: "127.0.0.1".to_string(),
            monitors: Vec::new(),
            mice: Vec::new(),
            keyboards: Vec::new(),
            speakers: Vec::new(),
        };
        let state = Arc::new(Mutex::new(SharedRuntimeState {
            status: ConnectionStatus::Idle,
            local_role: None,
            local_ip: "127.0.0.1".to_string(),
            local_inventory: dummy_inv,
            peer_inventory: None,
            topology: DesktopTopology::new(Vec::new(), Vec::new(), (1920, 0)),
            b_offset_from_a: (1920, 0),
            layout_updated_at_ms: 0,
            latency: None,
            audio_mode: AudioRouteMode::LocalOnly,
            clipboard_enabled: true,
            last_clipboard_note: String::new(),
            transfers: Vec::new(),
            download_dir: dst_dir.clone(),
            peer_shared_mice: None,
            peer_shared_keyboards: None,
            local_shared_mice: None,
            local_shared_keyboards: None,
            status_message: String::new(),
            minimize_to_tray_requested: false,
        }));

        let state_srv = Arc::clone(&state);
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let stop = AtomicBool::new(false);
            let kind = read_stream_header(&mut stream, &stop).expect("header");
            assert_eq!(kind, StreamKind::FileTransfer);
            handle_incoming_file_stream(stream, state_srv);
        });

        let mut client = TcpStream::connect(addr).expect("connect");
        let sent = send_file_streamed(&mut client, 7, &src_path, |_, _| {}).expect("send");
        assert_eq!(sent, payload.len() as u64);

        server.join().expect("join");
        let saved = dst_dir.join("sample_video.bin");
        let received = std::fs::read(&saved).expect("read saved");
        assert_eq!(received, payload);

        let s = state.lock().expect("lock");
        assert_eq!(s.transfers.len(), 1);
        assert!(s.transfers[0].completed);
        assert!(s.transfers[0].error.is_none());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
