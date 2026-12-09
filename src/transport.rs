use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::protocol::{Packet, PACKET_SIZE};

pub const DEFAULT_DATA_PORT: u16 = 24800;
pub const DEFAULT_DISCOVERY_PORT: u16 = 24801;

const RETRANSMIT_INTERVAL: Duration = Duration::from_millis(12);
const MAX_RETRIES: u8 = 15;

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
        // Bound queue depth to avoid unbounded growth if peer is offline.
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

    /// Collects packets that need retransmission and drops packets exceeding `MAX_RETRIES`.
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

/// Sends a LAN UDP broadcast to discover a listening Client (Lap B) automatically.
pub fn discover_client(data_port: u16, discovery_port: u16, timeout: Duration) -> Result<Option<SocketAddr>> {
    let sock = UdpSocket::bind("0.0.0.0:0").context("failed to bind discovery socket")?;
    sock.set_broadcast(true)
        .context("failed to enable UDP broadcast")?;
    sock.set_read_timeout(Some(Duration::from_millis(250)))
        .context("failed to set discovery read timeout")?;

    let local_port = sock.local_addr()?.port();
    let req = Packet::DiscoverReq {
        reply_port: local_port,
    }
    .encode();

    let broadcast_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, discovery_port));
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 64];

    while Instant::now() < deadline {
        let _ = sock.send_to(&req, broadcast_addr);
        match sock.recv_from(&mut buf) {
            Ok((n, src)) if n == PACKET_SIZE => {
                if let Ok(Packet::DiscoverResp { data_port: peer_port }) = Packet::decode(&buf[..n]) {
                    let port = if peer_port == 0 { data_port } else { peer_port };
                    return Ok(Some(SocketAddr::new(src.ip(), port)));
                }
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => {}
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reliable_queue_tracks_acks_and_retransmits() {
        let mut q = ReliableQueue::new();
        let id = q.alloc_id();
        let pkt = Packet::ReleaseAll { id }.encode();
        q.track(id, pkt);
        assert_eq!(q.pending_len(), 1);

        // Immediately: nothing to retransmit
        let now = Instant::now();
        assert!(q.collect_retransmits(now).is_empty());

        // After interval: retransmits
        let later = now + RETRANSMIT_INTERVAL + Duration::from_millis(1);
        let resends = q.collect_retransmits(later);
        assert_eq!(resends.len(), 1);
        assert_eq!(resends[0], pkt);

        // After ACK: removed
        assert!(q.ack(id));
        assert_eq!(q.pending_len(), 0);
    }
}
