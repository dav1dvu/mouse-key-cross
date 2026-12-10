use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    allocate_receive_path, read_sync_message, send_file_streamed, write_sync_message,
    DeviceRoutingMsg, LayoutSyncMsg, SyncMessage,
};
use crate::topology::DesktopTopology;
use crate::transport::{list_lan_ipv4_interfaces, ReliableQueue};
use crate::win32_input::{self, HighPerfGuard, InputInjector};

const PING_INTERVAL: Duration = Duration::from_millis(250);
const PEER_DEAD_TIMEOUT: Duration = Duration::from_millis(1200);
const IDLE_INPUT_RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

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
    pub local_ip: String,
    pub local_inventory: HostInventory,
    pub peer_inventory: Option<HostInventory>,
    pub topology: DesktopTopology,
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
        peer_offset: (i32, i32),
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
        let topology = DesktopTopology::new(
            local_inventory.monitors.clone(),
            default_peer_monitors,
            cfg.peer_offset,
        );

        let initial_state = SharedRuntimeState {
            status: ConnectionStatus::Idle,
            local_ip: primary_ip,
            local_inventory,
            peer_inventory: None,
            topology,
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

    // Active TCP sync session channels
    let mut sync_tx: Option<Sender<SyncMessage>> = None;
    let mut sync_stop: Option<Arc<AtomicBool>> = None;
    let mut last_tcp_connect_attempt = Instant::now() - Duration::from_secs(10);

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

    let start_sync_session = |stream: TcpStream,
                              state: &Arc<Mutex<SharedRuntimeState>>,
                              clip_guard: &Arc<ClipboardGuard>,
                              hooks_topology_tx: Sender<SyncMessage>|
     -> Option<(Sender<SyncMessage>, Arc<AtomicBool>)> {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let reader_stream = stream.try_clone().ok()?;
        let mut writer_stream = stream;
        let stop = Arc::new(AtomicBool::new(false));

        let (out_tx, out_rx) = mpsc::channel::<SyncMessage>();

        // Writer thread
        let stop_w = Arc::clone(&stop);
        let state_w = Arc::clone(state);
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
                let _ = state_w;
            })
            .ok()?;

        // Reader thread
        let stop_r = Arc::clone(&stop);
        let state_r = Arc::clone(state);
        let clip_r = Arc::clone(clip_guard);
        std::thread::Builder::new()
            .name("mkc-sync-rx".to_string())
            .spawn(move || {
                let mut stream = reader_stream;
                let mut open_files: HashMap<u64, (File, PathBuf, u64, u64)> = HashMap::new();
                while !stop_r.load(Ordering::Acquire) {
                    match read_sync_message(&mut stream) {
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
                            SyncMessage::FileStart(meta) => {
                                let download_dir = state_r
                                    .lock()
                                    .map(|s| s.download_dir.clone())
                                    .unwrap_or_else(|_| crate::config::default_download_dir());
                                if let Ok(path) =
                                    allocate_receive_path(&download_dir, &meta.filename)
                                {
                                    if let Ok(file) = File::create(&path) {
                                        if let Ok(mut s) = state_r.lock() {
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
                                        open_files.insert(
                                            meta.transfer_id,
                                            (file, path, 0, meta.total_bytes),
                                        );
                                    }
                                }
                            }
                            SyncMessage::FileChunk { transfer_id, data } => {
                                if let Some((file, _path, written, _total)) =
                                    open_files.get_mut(&transfer_id)
                                {
                                    if file.write_all(&data).is_ok() {
                                        *written += data.len() as u64;
                                        let cur = *written;
                                        if let Ok(mut s) = state_r.lock() {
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
                            }
                            SyncMessage::FileComplete { transfer_id } => {
                                if let Some((mut file, _path, written, _total)) =
                                    open_files.remove(&transfer_id)
                                {
                                    let _ = file.flush();
                                    if let Ok(mut s) = state_r.lock() {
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
                            }
                        },
                        Err(err) => {
                            if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
                                if io_err.kind() == ErrorKind::WouldBlock
                                    || io_err.kind() == ErrorKind::TimedOut
                                {
                                    continue;
                                }
                            }
                            break;
                        }
                    }
                }
            })
            .ok()?;

        // Immediately send local inventory upon TCP connect
        if let Ok(s) = state.lock() {
            let _ = out_tx.send(SyncMessage::Inventory(s.local_inventory.clone()));
            let _ = out_tx.send(SyncMessage::LayoutUpdate(LayoutSyncMsg {
                peer_offset: s.topology.peer_offset,
            }));
        }

        Some((out_tx, stop))
    };

    let (inbound_ctrl_tx, inbound_ctrl_rx) = mpsc::channel::<SyncMessage>();

    loop {
        let mut did_work = false;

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
                    if peer_addr.is_none() {
                        if let Ok(mut s) = state.lock() {
                            s.status = ConnectionStatus::Idle;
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
                    is_searching = false;
                    searching_deadline = None;
                    if let Ok(mut s) = state.lock() {
                        s.status = ConnectionStatus::Idle;
                        s.peer_inventory = None;
                        s.latency = None;
                        s.audio_mode = AudioRouteMode::LocalOnly;
                    }
                }
                EngineCommand::UpdateTopology { peer_offset } => {
                    if let Ok(mut s) = state.lock() {
                        s.topology.peer_offset = peer_offset;
                        hooks.update_topology(s.topology.clone());
                    }
                    if let Some(ref tx) = sync_tx {
                        // Peer sees the inverted offset!
                        let _ = tx.send(SyncMessage::LayoutUpdate(LayoutSyncMsg {
                            peer_offset: (-peer_offset.0, -peer_offset.1),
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
                        if let ConnectionStatus::Connected { ref mut peer_name, .. } = s.status {
                            *peer_name = inv.hostname.clone();
                        }
                        s.peer_inventory = Some(inv);
                        hooks.update_topology(s.topology.clone());
                    }
                }
                SyncMessage::LayoutUpdate(l) => {
                    if let Ok(mut s) = state.lock() {
                        s.topology.peer_offset = l.peer_offset;
                        hooks.update_topology(s.topology.clone());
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
            if let Some(ref tx) = sync_tx {
                match payload {
                    ClipboardPayload::Text(t) => {
                        let snippet: String = t.chars().take(60).collect();
                        let _ = tx.send(SyncMessage::ClipboardText(t));
                        if let Ok(mut s) = state.lock() {
                            s.last_clipboard_note = format!("Sent text: {snippet}");
                        }
                    }
                    ClipboardPayload::ImageDibZlib {
                        compressed,
                        width,
                        height,
                    } => {
                        let _ = tx.send(SyncMessage::ClipboardImage {
                            width,
                            height,
                            compressed_dib: compressed,
                        });
                        if let Ok(mut s) = state.lock() {
                            s.last_clipboard_note = format!("Sent image: {width}x{height} px");
                        }
                    }
                }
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
                for iface in &ifaces {
                    let _ = disc_sock.send_to(
                        &req,
                        SocketAddr::V4(SocketAddrV4::new(iface.broadcast, cfg.discovery_port)),
                    );
                }
                let _ = disc_sock.send_to(
                    &req,
                    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, cfg.discovery_port)),
                );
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
                            is_searching = false;
                            searching_deadline = None;
                            last_peer_seen = Instant::now();
                            hooks.set_peer_online(true);
                            if let Ok(mut s) = state.lock() {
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
                        is_searching = false;
                        searching_deadline = None;
                        last_peer_seen = Instant::now();
                        hooks.set_peer_online(true);
                        if let Ok(mut s) = state.lock() {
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
        if let Some(ref listener) = tcp_listener {
            while let Ok((stream, _addr)) = listener.accept() {
                if sync_tx.is_none() {
                    if let Some((tx, stop)) =
                        start_sync_session(stream, &state, &clip_guard, inbound_ctrl_tx.clone())
                    {
                        sync_tx = Some(tx);
                        sync_stop = Some(stop);
                    }
                } else {
                    // Dedicated incoming file transfer connection!
                    let state_f = Arc::clone(&state);
                    let clip_f = Arc::clone(&clip_guard);
                    let ctrl_f = inbound_ctrl_tx.clone();
                    let _ = start_sync_session(stream, &state_f, &clip_f, ctrl_f);
                }
            }
        }

        if let Some(SocketAddr::V4(peer_v4)) = peer_addr {
            if sync_tx.is_none() && last_tcp_connect_attempt.elapsed() >= Duration::from_secs(1) {
                last_tcp_connect_attempt = Instant::now();
                let my_ip = local_ips.first().copied().unwrap_or(Ipv4Addr::LOCALHOST);
                // Higher IP initiates TCP connect first (deterministic tie-break)
                if my_ip >= *peer_v4.ip() {
                    let target = SocketAddr::V4(SocketAddrV4::new(*peer_v4.ip(), cfg.sync_port));
                    if let Ok(stream) = TcpStream::connect_timeout(&target, Duration::from_millis(250)) {
                        if let Some((tx, stop)) = start_sync_session(
                            stream,
                            &state,
                            &clip_guard,
                            inbound_ctrl_tx.clone(),
                        ) {
                            sync_tx = Some(tx);
                            sync_stop = Some(stop);
                        }
                    }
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
                if let Ok(mut s) = state.lock() {
                    s.status = ConnectionStatus::Idle;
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
