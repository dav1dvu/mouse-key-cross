use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::protocol::{Packet, PACKET_SIZE};

pub const DEFAULT_DATA_PORT: u16 = 24800;
pub const DEFAULT_DISCOVERY_PORT: u16 = 24801;

const RETRANSMIT_INTERVAL: Duration = Duration::from_millis(12);
const MAX_RETRIES: u8 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanInterface {
    pub ip: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub broadcast: Ipv4Addr,
}

impl LanInterface {
    pub fn from_ip_mask(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Self> {
        let octets = ip.octets();
        let mask_u32 = u32::from(mask);
        // Skip unspecified, loopback (127.x.x.x), APIPA link-local (169.254.x.x),
        // and /32 point-to-point VPN tunnels (e.g. Cloudflare WARP 172.16.0.2/32).
        if ip.is_unspecified()
            || ip.is_loopback()
            || (octets[0] == 169 && octets[1] == 254)
            || mask_u32 == 0
            || mask_u32 == u32::MAX
        {
            return None;
        }
        let ip_u32 = u32::from(ip);
        let bcast_u32 = (ip_u32 & mask_u32) | !mask_u32;
        Some(Self {
            ip,
            mask,
            broadcast: Ipv4Addr::from(bcast_u32),
        })
    }
}

/// Enumerates active LAN IPv4 interfaces on Windows using `GetIpAddrTable`.
/// This avoids the classic Windows multi-adapter bug where `0.0.0.0 -> 255.255.255.255`
/// gets routed out a VPN/WSL/VirtualBox adapter instead of Wi-Fi.
#[cfg(windows)]
pub fn list_lan_ipv4_interfaces() -> Vec<LanInterface> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetIpAddrTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE,
    };

    let mut size: u32 = 0;
    let res = unsafe { GetIpAddrTable(std::ptr::null_mut(), &mut size, 0) };
    if res != ERROR_INSUFFICIENT_BUFFER || size == 0 {
        return Vec::new();
    }

    let mut buf = vec![0u8; size as usize];
    let table_ptr = buf.as_mut_ptr() as *mut MIB_IPADDRTABLE;
    let res = unsafe { GetIpAddrTable(table_ptr, &mut size, 0) };
    if res != 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    unsafe {
        let count = (*table_ptr).dwNumEntries as usize;
        let first_row = (*table_ptr).table.as_ptr() as *const MIB_IPADDRROW_XP;
        for i in 0..count {
            let row = &*first_row.add(i);
            // Windows MIB_IPADDRROW stores IPv4 in network byte order (big-endian bytes in u32).
            let ip = Ipv4Addr::from(row.dwAddr.to_ne_bytes());
            let mask = Ipv4Addr::from(row.dwMask.to_ne_bytes());
            if let Some(iface) = LanInterface::from_ip_mask(ip, mask) {
                out.push(iface);
            }
        }
    }
    out
}

#[cfg(not(windows))]
pub fn list_lan_ipv4_interfaces() -> Vec<LanInterface> {
    Vec::new()
}

#[derive(Debug, Clone)]
struct PendingReliable {
    id: u32,
    bytes: [u8; PACKET_SIZE],
    last_sent: Instant,
    retries: u8,
}

/// Manages lightweight ACK-based retransmission for critical discrete events
/// (keystrokes, mouse clicks, screen transitions) over UDP without blocking MouseMove.
pub struct ReliableQueue {
    pending: VecDeque<PendingReliable>,
    next_id: u32,
}

impl ReliableQueue {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::with_capacity(64),
            next_id: 1,
        }
    }

    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    pub fn track(&mut self, id: u32, bytes: [u8; PACKET_SIZE]) {
        if self.pending.len() >= 128 {
            self.pending.pop_front();
        }
        self.pending.push_back(PendingReliable {
            id,
            bytes,
            last_sent: Instant::now(),
            retries: 0,
        });
    }

    pub fn ack(&mut self, id: u32) -> bool {
        if let Some(pos) = self.pending.iter().position(|p| p.id == id) {
            self.pending.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn collect_retransmits(&mut self, now: Instant) -> Vec<[u8; PACKET_SIZE]> {
        let mut to_resend = Vec::new();
        self.pending.retain_mut(|item| {
            if now.duration_since(item.last_sent) >= RETRANSMIT_INTERVAL {
                if item.retries >= MAX_RETRIES {
                    return false;
                }
                item.retries += 1;
                item.last_sent = now;
                to_resend.push(item.bytes);
            }
            true
        });
        to_resend
    }
}

impl Default for ReliableQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Sends LAN UDP discovery probes across ALL active local IPv4 interfaces
/// (both directed subnet broadcast e.g. 192.168.0.255 and global 255.255.255.255).
pub fn discover_client(
    data_port: u16,
    discovery_port: u16,
    timeout: Duration,
) -> Result<Option<SocketAddr>> {
    let interfaces = list_lan_ipv4_interfaces();
    let mut sockets: Vec<(UdpSocket, Option<Ipv4Addr>)> = Vec::new();

    for iface in &interfaces {
        if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(iface.ip, 0)) {
            let _ = sock.set_broadcast(true);
            let _ = sock.set_nonblocking(true);
            sockets.push((sock, Some(iface.broadcast)));
        }
    }

    // Fallback socket on 0.0.0.0:0 in case interface enumeration returned empty.
    if sockets.is_empty() {
        let sock = UdpSocket::bind("0.0.0.0:0").context("failed to bind discovery socket")?;
        sock.set_broadcast(true)
            .context("failed to enable UDP broadcast")?;
        sock.set_nonblocking(true)
            .context("failed to set discovery nonblocking")?;
        sockets.push((sock, None));
    }

    let deadline = Instant::now() + timeout;
    let mut last_send = Instant::now() - Duration::from_secs(1);
    let mut buf = [0u8; 64];

    while Instant::now() < deadline {
        if last_send.elapsed() >= Duration::from_millis(300) {
            last_send = Instant::now();
            for (sock, directed_bcast) in &sockets {
                if let Ok(local_addr) = sock.local_addr() {
                    let req = Packet::DiscoverReq {
                        reply_port: local_addr.port(),
                    }
                    .encode();
                    if let Some(bcast_ip) = directed_bcast {
                        let _ = sock.send_to(
                            &req,
                            SocketAddr::V4(SocketAddrV4::new(*bcast_ip, discovery_port)),
                        );
                    }
                    let _ = sock.send_to(
                        &req,
                        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, discovery_port)),
                    );
                }
            }
        }

        for (sock, _) in &sockets {
            match sock.recv_from(&mut buf) {
                Ok((n, src)) if n == PACKET_SIZE => {
                    if let Ok(Packet::DiscoverResp {
                        data_port: peer_port,
                    }) = Packet::decode(&buf[..n])
                    {
                        let port = if peer_port == 0 { data_port } else { peer_port };
                        return Ok(Some(SocketAddr::new(src.ip(), port)));
                    }
                }
                _ => {}
            }
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_interface_computes_directed_broadcast_and_filters_vpn_apipa() {
        // Normal Wi-Fi /24
        let wifi = LanInterface::from_ip_mask(
            Ipv4Addr::new(192, 168, 0, 100),
            Ipv4Addr::new(255, 255, 255, 0),
        )
        .expect("valid Wi-Fi interface");
        assert_eq!(wifi.broadcast, Ipv4Addr::new(192, 168, 0, 255));

        // Cloudflare WARP /32 VPN must be skipped
        assert!(LanInterface::from_ip_mask(
            Ipv4Addr::new(172, 16, 0, 2),
            Ipv4Addr::new(255, 255, 255, 255),
        )
        .is_none());

        // APIPA 169.254.x.x must be skipped
        assert!(LanInterface::from_ip_mask(
            Ipv4Addr::new(169, 254, 83, 107),
            Ipv4Addr::new(255, 255, 0, 0),
        )
        .is_none());

        // Loopback must be skipped
        assert!(LanInterface::from_ip_mask(
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(255, 0, 0, 0),
        )
        .is_none());
    }

    #[test]
    fn reliable_queue_tracks_acks_and_retransmits() {
        let mut q = ReliableQueue::new();
        let id = q.alloc_id();
        let pkt = Packet::ReleaseAll { id }.encode();
        q.track(id, pkt);
        assert_eq!(q.pending_len(), 1);

        let now = Instant::now();
        assert!(q.collect_retransmits(now).is_empty());

        let later = now + RETRANSMIT_INTERVAL + Duration::from_millis(1);
        let resends = q.collect_retransmits(later);
        assert_eq!(resends.len(), 1);
        assert_eq!(resends[0], pkt);

        assert!(q.ack(id));
        assert_eq!(q.pending_len(), 0);
    }
}
