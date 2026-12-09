use std::net::UdpSocket;
use std::time::{Duration, Instant};

use mouse_key_cross::latency::LatencyTracker;
use mouse_key_cross::protocol::{Edge, MouseButton, Packet, KEY_FLAG_EXTENDED, PACKET_SIZE};
use mouse_key_cross::state::Deduplicator;
use mouse_key_cross::transport::ReliableQueue;

#[test]
fn udp_loopback_protocol_and_latency_measurement() {
    let client_sock = UdpSocket::bind("127.0.0.1:0").expect("bind client");
    let host_sock = UdpSocket::bind("127.0.0.1:0").expect("bind host");
    let client_addr = client_sock.local_addr().unwrap();
    host_sock.connect(client_addr).unwrap();
    client_sock
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    host_sock
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();

    // 1. Test reliable KeyEvent + ACK + Deduplication over real UDP loopback
    let mut reliable = ReliableQueue::new();
    let mut dedup = Deduplicator::new(32);

    let key_id = reliable.alloc_id();
    let key_pkt = Packet::KeyEvent {
        id: key_id,
        vk: 0x41,
        scan: 0x1E,
        flags: KEY_FLAG_EXTENDED,
    };
    let encoded = key_pkt.encode();
    reliable.track(key_id, encoded);
    host_sock.send(&encoded).unwrap();

    let mut buf = [0u8; 64];
    let (n, src) = client_sock.recv_from(&mut buf).unwrap();
    assert_eq!(n, PACKET_SIZE);
    let decoded = Packet::decode(&buf[..n]).unwrap();
    assert_eq!(decoded, key_pkt);
    assert!(dedup.check_and_insert(key_id));
    assert!(!dedup.check_and_insert(key_id));

    let ack = Packet::Ack { id: key_id }.encode();
    client_sock.send_to(&ack, src).unwrap();

    let n = host_sock.recv(&mut buf).unwrap();
    assert_eq!(Packet::decode(&buf[..n]).unwrap(), Packet::Ack { id: key_id });
    assert!(reliable.ack(key_id));
    assert_eq!(reliable.pending_len(), 0);

    // 2. Test Ping/Pong RTT measurement on loopback (verifies sub-millisecond software overhead)
    let start = Instant::now();
    let mut tracker = LatencyTracker::new(32);
    for seq in 1..=20u32 {
        let ts = start.elapsed().as_micros() as u64;
        let ping = Packet::Ping {
            seq,
            timestamp_us: ts,
        }
        .encode();
        host_sock.send(&ping).unwrap();

        let (n, src) = client_sock.recv_from(&mut buf).unwrap();
        if let Packet::Ping { seq, timestamp_us } = Packet::decode(&buf[..n]).unwrap() {
            let pong = Packet::Pong { seq, timestamp_us }.encode();
            client_sock.send_to(&pong, src).unwrap();
        } else {
            panic!("expected Ping");
        }

        let n = host_sock.recv(&mut buf).unwrap();
        if let Packet::Pong { timestamp_us, .. } = Packet::decode(&buf[..n]).unwrap() {
            let now_us = start.elapsed().as_micros() as u64;
            tracker.record_us(now_us.saturating_sub(timestamp_us));
        } else {
            panic!("expected Pong");
        }
    }

    let stats = tracker.stats().expect("stats available");
    assert_eq!(stats.count, 20);
    // Loopback software overhead must be well under 5ms p95
    assert!(
        stats.p95_us < 5_000,
        "loopback p95 latency unexpectedly high: {stats}"
    );

    // 3. Test EnterScreen + MouseButton wire encoding
    let enter = Packet::EnterScreen {
        id: 7,
        edge: Edge::Right,
        pos_ratio: 40000,
    };
    let click = Packet::MouseButton {
        id: 8,
        button: MouseButton::Left,
        down: true,
    };
    assert_eq!(Packet::decode(&enter.encode()).unwrap(), enter);
    assert_eq!(Packet::decode(&click.encode()).unwrap(), click);
}
