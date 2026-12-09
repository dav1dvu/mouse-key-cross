#[cfg(windows)]
use std::net::{SocketAddr, UdpSocket};
#[cfg(windows)]
use std::sync::mpsc;
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
use anyhow::{bail, Context, Result};

#[cfg(windows)]
use crate::latency::LatencyTracker;
#[cfg(windows)]
use crate::protocol::{Edge, Packet, PACKET_SIZE};
#[cfg(windows)]
use crate::state::{is_newer_seq, Deduplicator};
#[cfg(windows)]
use crate::transport::{discover_client, list_lan_ipv4_interfaces, ReliableQueue};
#[cfg(windows)]
use crate::win32_input::{
    get_virtual_screen, is_remote_active, run_host_hooks, set_cursor_pos, set_peer_online,
    set_remote_active, HighPerfGuard, HookEvent,
};

#[cfg(windows)]
const PING_INTERVAL_REMOTE: Duration = Duration::from_millis(250);
#[cfg(windows)]
const PING_INTERVAL_LOCAL: Duration = Duration::from_millis(500);
#[cfg(windows)]
const PEER_DEADMAN_TIMEOUT: Duration = Duration::from_millis(1200);

#[cfg(windows)]
pub struct HostConfig {
    pub peer: Option<SocketAddr>,
    pub port: u16,
    pub discovery_port: u16,
    pub edge: Edge,
}

#[cfg(windows)]
pub fn run_host(config: HostConfig) -> Result<()> {
    let _perf = HighPerfGuard::enable();

    let peer_addr = match config.peer {
        Some(addr) => {
            println!("[HOST - Lap A] Ket noi truc tiep den Lap B: {addr}");
            addr
        }
        None => {
            let ifaces = list_lan_ipv4_interfaces();
            if ifaces.is_empty() {
                println!(
                    "[HOST - Lap A] Dang tu dong tim Lap B tren cung mang Wi-Fi (port {})...",
                    config.discovery_port
                );
            } else {
                for iface in &ifaces {
                    println!(
                        "[HOST - Lap A] Phat hien mang LAN/Wi-Fi: {} -> broadcast {}",
                        iface.ip, iface.broadcast
                    );
                }
                println!(
                    "[HOST - Lap A] Dang quet tim Lap B tren UDP port {}...",
                    config.discovery_port
                );
            }
            let mut attempts: u32 = 0;
            loop {
                if let Some(found) =
                    discover_client(config.port, config.discovery_port, Duration::from_secs(3))?
                {
                    println!("[HOST - Lap A] Da tim thay Lap B tai: {found}");
                    break found;
                }
                attempts += 1;
                println!("[HOST - Lap A] Chua thay Lap B (lan thu {attempts}).");
                if attempts == 2 {
                    println!("[GOI Y] Neu Lap B da chay client nhung van khong thay:");
                    println!("  1) Wi-Fi dang o che do Public -> Windows Firewall chan UDP 24800-24801.");
                    println!("     Hay chay `allow-firewall.bat` (Run as Administrator) tren CA 2 MAY.");
                    println!("  2) Hoac ket noi thang bang IP hien tren man hinh Lap B:");
                    println!("     mouse-key-cross.exe host --peer <IP_LAP_B>");
                }
            }
        }
    };

    let sock = UdpSocket::bind("0.0.0.0:0").context("failed to bind host UDP socket")?;
    sock.connect(peer_addr)
        .with_context(|| format!("failed to connect UDP socket to {peer_addr}"))?;
    sock.set_nonblocking(true)
        .context("failed to set host UDP socket nonblocking")?;

    let screen = get_virtual_screen();
    println!(
        "[HOST - Lap A] San sang! Man hinh: {}x{} | Mep chuyen sang Lap B: {:?}",
        screen.width, screen.height, config.edge
    );
    println!("[HOST - Lap A] Phim tat thu hoi chuot ve Lap A: Ctrl+Alt+F12 | Ctrl+Alt+Backspace | Pause");
    println!("[HOST - Lap A] Tu dong thu hoi ve Lap A sau 1.2s neu Lap B tat/mat ket noi.");
    println!("[HOST - Lap A] Nhan Ctrl + C trong cua so nay de thoat.");

    let (tx, rx) = mpsc::sync_channel::<HookEvent>(4096);
    let edge = config.edge;

    let net_handle = std::thread::Builder::new()
        .name("host-net".into())
        .spawn(move || host_network_loop(sock, rx, edge))
        .context("failed to spawn host network thread")?;

    let hook_res = run_host_hooks(edge, tx, |_tid| {});

    if let Err(e) = hook_res {
        bail!("Win32 hook loop failed: {e}");
    }
    let _ = net_handle.join();
    Ok(())
}

#[cfg(windows)]
fn host_network_loop(sock: UdpSocket, rx: mpsc::Receiver<HookEvent>, edge: Edge) {
    let start = Instant::now();
    let mut reliable = ReliableQueue::new();
    let mut dedup = Deduplicator::new(64);
    let mut latency = LatencyTracker::new(64);
    let mut move_seq: u32 = 1;
    let mut ping_seq: u32 = 1;
    let mut last_ping = Instant::now() - Duration::from_secs(1);
    let mut last_peer_rx = Instant::now();
    let mut peer_is_online = true;
    let mut last_stats_print = Instant::now();
    let mut printed_initial_stats = false;
    let mut recv_buf = [0u8; 64];

    let mut send_reliable = |pkt: Packet, reliable: &mut ReliableQueue| {
        let bytes = pkt.encode();
        let _ = sock.send(&bytes);
        if let Some(id) = pkt.reliable_id() {
            reliable.track(id, bytes);
        }
    };

    let force_reclaim_local = |reason: &str, reliable: &mut ReliableQueue| {
        let was_remote = is_remote_active();
        set_remote_active(false);
        set_peer_online(false);
        reliable.clear();
        if was_remote {
            let screen = get_virtual_screen();
            let (cx, cy) = screen.center();
            set_cursor_pos(cx, cy);
        }
        println!("[FAILSAFE] {reason} -> Da tu dong tra chuot & ban phim ve Lap A!");
    };

    loop {
        // 1. Wait up to 3ms for hook events (instant wakeup on mouse/key event).
        match rx.recv_timeout(Duration::from_millis(3)) {
            Ok(first_ev) => {
                process_hook_event(
                    first_ev,
                    &sock,
                    edge,
                    &mut move_seq,
                    &mut reliable,
                    &mut send_reliable,
                );
                while let Ok(ev) = rx.try_recv() {
                    process_hook_event(
                        ev,
                        &sock,
                        edge,
                        &mut move_seq,
                        &mut reliable,
                        &mut send_reliable,
                    );
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // 2. Drain incoming UDP packets from Lap B (Ack, LeaveScreen, Pong).
        let mut peer_reset_detected = false;
        loop {
            match sock.recv(&mut recv_buf) {
                Ok(n) if n == PACKET_SIZE => {
                    if let Ok(pkt) = Packet::decode(&recv_buf[..n]) {
                        last_peer_rx = Instant::now();
                        if !peer_is_online {
                            peer_is_online = true;
                            set_peer_online(true);
                            println!("[HOST] Lap B da ket noi tro lai! Co the keo chuot sang Lap B.");
                        }

                        match pkt {
                            Packet::Ack { id } => {
                                reliable.ack(id);
                            }
                            Packet::LeaveScreen { id, pos_ratio } => {
                                let ack = Packet::Ack { id }.encode();
                                let _ = sock.send(&ack);
                                if dedup.check_and_insert(id) {
                                    set_remote_active(false);
                                    let screen = get_virtual_screen();
                                    let (x, y) = screen.entry_point(edge, pos_ratio);
                                    set_cursor_pos(x, y);
                                    println!("[HOST] -> Quay lai Lap A ({x}, {y})");
                                }
                            }
                            Packet::Pong {
                                seq,
                                timestamp_us,
                            } => {
                                if is_newer_seq(seq, 0) {
                                    let now_us = start.elapsed().as_micros() as u64;
                                    if now_us >= timestamp_us {
                                        latency.record_us(now_us - timestamp_us);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                    // Windows raises WSAECONNRESET immediately when Lap B closes its UDP port!
                    peer_reset_detected = true;
                    break;
                }
                Err(_) => break,
            }
        }

        // Layer 1 Failsafe: Instant recovery on ICMP Port Unreachable (Lap B closed CMD).
        if peer_reset_detected && (peer_is_online || is_remote_active()) {
            peer_is_online = false;
            force_reclaim_local("Lap B vua tat dot ngot (ConnectionReset)", &mut reliable);
        }

        // Layer 2 Failsafe: Deadman heartbeat watchdog (1.2s without Pong/Ack from Lap B).
        let now = Instant::now();
        if (is_remote_active() || peer_is_online)
            && now.duration_since(last_peer_rx) >= PEER_DEADMAN_TIMEOUT
        {
            peer_is_online = false;
            force_reclaim_local("Mat tin hieu Lap B qua 1.2 giay", &mut reliable);
        }

        // 3. Retransmit any unacknowledged reliable events only while peer is online.
        if peer_is_online {
            for bytes in reliable.collect_retransmits(now) {
                let _ = sock.send(&bytes);
            }
        }

        // 4. Periodic RTT heartbeat probe (faster while in Remote mode for rapid failover).
        let ping_interval = if is_remote_active() {
            PING_INTERVAL_REMOTE
        } else {
            PING_INTERVAL_LOCAL
        };
        if now.duration_since(last_ping) >= ping_interval {
            last_ping = now;
            let ping = Packet::Ping {
                seq: ping_seq,
                timestamp_us: start.elapsed().as_micros() as u64,
            }
            .encode();
            ping_seq = ping_seq.wrapping_add(1).max(1);
            let _ = sock.send(&ping);
        }

        // 5. Print measured Wi-Fi latency stats cleanly when online.
        if peer_is_online {
            if let Some(stats) = latency.stats() {
                if (!printed_initial_stats && stats.count >= 4)
                    || now.duration_since(last_stats_print) >= Duration::from_secs(15)
                {
                    printed_initial_stats = true;
                    last_stats_print = now;
                    println!("[LATENCY] {stats}");
                }
            }
        }
    }
}

#[cfg(windows)]
fn process_hook_event<F>(
    ev: HookEvent,
    sock: &UdpSocket,
    edge: Edge,
    move_seq: &mut u32,
    reliable: &mut ReliableQueue,
    send_reliable: &mut F,
) where
    F: FnMut(Packet, &mut ReliableQueue),
{
    match ev {
        HookEvent::EnterRemote { pos_ratio } => {
            let id = reliable.alloc_id();
            send_reliable(
                Packet::EnterScreen {
                    id,
                    edge,
                    pos_ratio,
                },
                reliable,
            );
            println!("[HOST] -> Chuyen dieu khien sang Lap B");
        }
        HookEvent::EmergencyReturn => {
            let id = reliable.alloc_id();
            send_reliable(Packet::ReleaseAll { id }, reliable);
            println!("[HOST] -> Thu hoi khan cap ve Lap A (phim tat giai cuu)");
        }
        HookEvent::MouseMove { dx, dy } => {
            let seq = *move_seq;
            *move_seq = move_seq.wrapping_add(1).max(1);
            let bytes = Packet::MouseMove { seq, dx, dy }.encode();
            let _ = sock.send(&bytes);
        }
        HookEvent::MouseButton { button, down } => {
            let id = reliable.alloc_id();
            send_reliable(Packet::MouseButton { id, button, down }, reliable);
        }
        HookEvent::MouseWheel { delta, horizontal } => {
            let id = reliable.alloc_id();
            send_reliable(
                Packet::MouseWheel {
                    id,
                    delta,
                    horizontal,
                },
                reliable,
            );
        }
        HookEvent::KeyEvent { vk, scan, flags } => {
            let id = reliable.alloc_id();
            send_reliable(
                Packet::KeyEvent {
                    id,
                    vk,
                    scan,
                    flags,
                },
                reliable,
            );
        }
    }
}
