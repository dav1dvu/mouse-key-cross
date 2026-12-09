#[cfg(windows)]
use std::net::{SocketAddr, UdpSocket};
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
use anyhow::{Context, Result};

#[cfg(windows)]
use crate::protocol::{Edge, Packet, PACKET_SIZE};
#[cfg(windows)]
use crate::state::{is_newer_seq, Deduplicator};
#[cfg(windows)]
use crate::transport::{list_lan_ipv4_interfaces, ReliableQueue};
#[cfg(windows)]
use crate::win32_input::{
    get_cursor_pos, get_virtual_screen, install_shutdown_handler, is_shutting_down, set_cursor_pos,
    HighPerfGuard, InputInjector,
};

#[cfg(windows)]
pub struct ClientConfig {
    pub port: u16,
    pub discovery_port: u16,
}

#[cfg(windows)]
pub fn run_client(config: ClientConfig) -> Result<()> {
    let _perf = HighPerfGuard::enable();
    install_shutdown_handler();

    let bind_addr = format!("0.0.0.0:{}", config.port);
    let sock = UdpSocket::bind(&bind_addr)
        .with_context(|| format!("failed to bind client UDP socket on {bind_addr}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(5)))
        .context("failed to set client read timeout")?;

    // Spawn LAN auto-discovery responder so Lap A finds Lap B automatically.
    let data_port = config.port;
    let discovery_port = config.discovery_port;
    std::thread::Builder::new()
        .name("client-discovery".into())
        .spawn(move || discovery_responder_loop(data_port, discovery_port))
        .context("failed to spawn discovery responder thread")?;

    let screen = get_virtual_screen();
    let ifaces = list_lan_ipv4_interfaces();
    println!(
        "[CLIENT - Lap B] Dang lang nghe tren UDP port {} (auto-discovery port {})",
        config.port, config.discovery_port
    );
    if !ifaces.is_empty() {
        for iface in &ifaces {
            println!(
                "[CLIENT - Lap B] IP Wi-Fi/LAN cua may nay: {} (broadcast {})",
                iface.ip, iface.broadcast
            );
        }
        println!(
            "[CLIENT - Lap B] Neu Lap A khong tu tim thay, chay tren Lap A: mouse-key-cross.exe host --peer {}",
            ifaces[0].ip
        );
    }
    println!(
        "[CLIENT - Lap B] Man hinh: {}x{} | San sang nhan chuot & ban phim tu Lap A!",
        screen.width, screen.height
    );
    println!("[CLIENT - Lap B] Luu y: Neu Wi-Fi la mang Public, can mo Windows Firewall (chay allow-firewall.bat bang quyen Admin).");

    let mut injector = InputInjector::new();
    let mut dedup = Deduplicator::new(128);
    let mut reliable_out = ReliableQueue::new();

    let mut host_addr: Option<SocketAddr> = None;
    let mut last_move_seq: u32 = 0;
    let mut active_control = false;
    let mut return_edge = Edge::Left;
    let mut entered_at = Instant::now();
    let mut last_packet_at = Instant::now();
    let mut buf = [0u8; 64];

    loop {
        if is_shutting_down() {
            injector.release_all();
            if let Some(dst) = host_addr {
                // Burst LeaveScreen 3 times so Lap A reclaims control immediately before we exit.
                let id = reliable_out.alloc_id();
                let leave = Packet::LeaveScreen {
                    id,
                    pos_ratio: 32768,
                }
                .encode();
                for _ in 0..3 {
                    let _ = sock.send_to(&leave, dst);
                }
            }
            println!("[CLIENT - Lap B] Dang tat an toan va tra chuot ve Lap A...");
            break Ok(());
        }

        match sock.recv_from(&mut buf) {
            Ok((n, src)) if n == PACKET_SIZE => {
                if let Ok(pkt) = Packet::decode(&buf[..n]) {
                    if host_addr != Some(src) {
                        println!("[CLIENT - Lap B] Da ket noi voi Lap A: {src}");
                        host_addr = Some(src);
                    }
                    last_packet_at = Instant::now();

                    // Send ACK immediately for any reliable event.
                    if let Some(id) = pkt.reliable_id() {
                        let ack = Packet::Ack { id }.encode();
                        let _ = sock.send_to(&ack, src);
                        if !dedup.check_and_insert(id) {
                            continue;
                        }
                    }

                    match pkt {
                        Packet::EnterScreen {
                            edge, pos_ratio, ..
                        } => {
                            let screen = get_virtual_screen();
                            return_edge = edge.opposite();
                            let (x, y) = screen.entry_point(return_edge, pos_ratio);
                            set_cursor_pos(x, y);
                            active_control = true;
                            entered_at = Instant::now();
                            last_move_seq = 0;
                            println!("[CLIENT] <- Nhan dieu khien tu Lap A (tai {x}, {y})");
                        }
                        Packet::MouseMove { seq, dx, dy } => {
                            if last_move_seq != 0 && !is_newer_seq(seq, last_move_seq) {
                                continue;
                            }
                            last_move_seq = seq;

                            injector.move_mouse_relative(dx, dy);

                            // Check if user pushed back across the return edge to Lap A.
                            if active_control
                                && entered_at.elapsed() >= Duration::from_millis(120)
                            {
                                let pushing_out = match return_edge {
                                    Edge::Left => dx < 0,
                                    Edge::Right => dx > 0,
                                    Edge::Top => dy < 0,
                                    Edge::Bottom => dy > 0,
                                };
                                if pushing_out {
                                    let screen = get_virtual_screen();
                                    let (cx, cy) = get_cursor_pos();
                                    if let Some(pos_ratio) =
                                        screen.check_edge_hit(return_edge, cx, cy)
                                    {
                                        active_control = false;
                                        injector.release_all();
                                        let id = reliable_out.alloc_id();
                                        let leave = Packet::LeaveScreen { id, pos_ratio }.encode();
                                        let _ = sock.send_to(&leave, src);
                                        reliable_out.track(id, leave);
                                        println!("[CLIENT] -> Tra chuot ve Lap A");
                                    }
                                }
                            }
                        }
                        Packet::MouseButton { button, down, .. } => {
                            injector.mouse_button(button, down);
                        }
                        Packet::MouseWheel {
                            delta, horizontal, ..
                        } => {
                            injector.mouse_wheel(delta, horizontal);
                        }
                        Packet::KeyEvent {
                            vk, scan, flags, ..
                        } => {
                            injector.key_event(vk, scan, flags);
                        }
                        Packet::ReleaseAll { .. } => {
                            active_control = false;
                            injector.release_all();
                            println!("[CLIENT] -> Da nha toan bo phim/chuot (ReleaseAll)");
                        }
                        Packet::Ack { id } => {
                            reliable_out.ack(id);
                        }
                        Packet::Ping { seq, timestamp_us } => {
                            let pong = Packet::Pong { seq, timestamp_us }.encode();
                            let _ = sock.send_to(&pong, src);
                        }
                        _ => {}
                    }
                }
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => {}
        }

        // Retransmit pending LeaveScreen if unacked.
        if let Some(dst) = host_addr {
            let now = Instant::now();
            for bytes in reliable_out.collect_retransmits(now) {
                let _ = sock.send_to(&bytes, dst);
            }
        }

        // Deadman failsafe: release held keys if Lap A goes silent for > 2s.
        if injector.has_held_inputs() && last_packet_at.elapsed() >= Duration::from_secs(2) {
            injector.release_all();
            active_control = false;
            println!("[CLIENT] Mat tin hieu Lap A > 2s -> tu dong nha phim tranh ket phim");
        }
    }
}

#[cfg(windows)]
fn discovery_responder_loop(data_port: u16, discovery_port: u16) {
    let bind_addr = format!("0.0.0.0:{discovery_port}");
    let Ok(sock) = UdpSocket::bind(&bind_addr) else {
        eprintln!("[DISCOVERY] Khong the mo port {discovery_port} (co the dang bi chiem). Van ket noi duoc bang IP truc tiep.");
        return;
    };
    let mut buf = [0u8; 64];
    let resp = Packet::DiscoverResp { data_port }.encode();

    loop {
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if n == PACKET_SIZE {
                if let Ok(Packet::DiscoverReq { reply_port }) = Packet::decode(&buf[..n]) {
                    let target = if reply_port != 0 {
                        SocketAddr::new(src.ip(), reply_port)
                    } else {
                        src
                    };
                    println!("[DISCOVERY] Nhan yeu cau tim kiem tu {src} -> phan hoi ve {target}");
                    let _ = sock.send_to(&resp, target);
                }
            }
        }
    }
}
