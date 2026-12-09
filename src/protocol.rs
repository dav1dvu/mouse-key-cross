use thiserror::Error;

pub const PACKET_SIZE: usize = 16;
pub const MAGIC: [u8; 2] = [0x4D, 0x4B]; // "MK"
pub const VERSION: u8 = 0x01;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("invalid packet length: expected {PACKET_SIZE}, got {0}")]
    InvalidLength(usize),
    #[error("invalid magic header")]
    InvalidMagic,
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u8),
    #[error("unknown packet type: 0x{0:02x}")]
    UnknownType(u8),
    #[error("invalid enum value for {field}: {value}")]
    InvalidValue { field: &'static str, value: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Edge {
    Right = 0,
    Left = 1,
    Top = 2,
    Bottom = 3,
}

impl Edge {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::Right),
            1 => Ok(Self::Left),
            2 => Ok(Self::Top),
            3 => Ok(Self::Bottom),
            other => Err(ProtocolError::InvalidValue {
                field: "edge",
                value: other,
            }),
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Right => Self::Left,
            Self::Left => Self::Right,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "right" | "r" => Some(Self::Right),
            "left" | "l" => Some(Self::Left),
            "top" | "t" | "up" => Some(Self::Top),
            "bottom" | "b" | "down" => Some(Self::Bottom),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MouseButton {
    Left = 0,
    Right = 1,
    Middle = 2,
    X1 = 3,
    X2 = 4,
}

impl MouseButton {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::Left),
            1 => Ok(Self::Right),
            2 => Ok(Self::Middle),
            3 => Ok(Self::X1),
            4 => Ok(Self::X2),
            other => Err(ProtocolError::InvalidValue {
                field: "mouse_button",
                value: other,
            }),
        }
    }
}

/// Key event flags bitmask.
pub const KEY_FLAG_UP: u8 = 0x01;
pub const KEY_FLAG_EXTENDED: u8 = 0x02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packet {
    MouseMove {
        seq: u32,
        dx: i32,
        dy: i32,
    },
    MouseButton {
        id: u32,
        button: MouseButton,
        down: bool,
    },
    MouseWheel {
        id: u32,
        delta: i32,
        horizontal: bool,
    },
    KeyEvent {
        id: u32,
        vk: u16,
        scan: u16,
        flags: u8,
    },
    EnterScreen {
        id: u32,
        edge: Edge,
        pos_ratio: u16,
    },
    LeaveScreen {
        id: u32,
        pos_ratio: u16,
    },
    ReleaseAll {
        id: u32,
    },
    Ack {
        id: u32,
    },
    Ping {
        seq: u32,
        timestamp_us: u64,
    },
    Pong {
        seq: u32,
        timestamp_us: u64,
    },
    DiscoverReq {
        reply_port: u16,
    },
    DiscoverResp {
        data_port: u16,
    },
}

impl Packet {
    /// Returns the reliable event ID if this packet requires an ACK.
    pub fn reliable_id(&self) -> Option<u32> {
        match *self {
            Self::MouseButton { id, .. }
            | Self::MouseWheel { id, .. }
            | Self::KeyEvent { id, .. }
            | Self::EnterScreen { id, .. }
            | Self::LeaveScreen { id, .. }
            | Self::ReleaseAll { id } => Some(id),
            Self::MouseMove { .. }
            | Self::Ack { .. }
            | Self::Ping { .. }
            | Self::Pong { .. }
            | Self::DiscoverReq { .. }
            | Self::DiscoverResp { .. } => None,
        }
    }

    /// Encodes into a fixed 16-byte stack buffer with zero heap allocation.
    pub fn encode(&self) -> [u8; PACKET_SIZE] {
        let mut buf = [0u8; PACKET_SIZE];
        buf[0] = MAGIC[0];
        buf[1] = MAGIC[1];
        buf[2] = VERSION;

        match *self {
            Self::MouseMove { seq, dx, dy } => {
                buf[3] = 0x01;
                buf[4..8].copy_from_slice(&seq.to_le_bytes());
                buf[8..12].copy_from_slice(&dx.to_le_bytes());
                buf[12..16].copy_from_slice(&dy.to_le_bytes());
            }
            Self::MouseButton { id, button, down } => {
                buf[3] = 0x02;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
                buf[8] = button as u8;
                buf[9] = u8::from(down);
            }
            Self::MouseWheel {
                id,
                delta,
                horizontal,
            } => {
                buf[3] = 0x03;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
                buf[8..12].copy_from_slice(&delta.to_le_bytes());
                buf[12] = u8::from(horizontal);
            }
            Self::KeyEvent {
                id,
                vk,
                scan,
                flags,
            } => {
                buf[3] = 0x04;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
                buf[8..10].copy_from_slice(&vk.to_le_bytes());
                buf[10..12].copy_from_slice(&scan.to_le_bytes());
                buf[12] = flags;
            }
            Self::EnterScreen {
                id,
                edge,
                pos_ratio,
            } => {
                buf[3] = 0x05;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
                buf[8] = edge as u8;
                buf[9..11].copy_from_slice(&pos_ratio.to_le_bytes());
            }
            Self::LeaveScreen { id, pos_ratio } => {
                buf[3] = 0x06;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
                buf[8..10].copy_from_slice(&pos_ratio.to_le_bytes());
            }
            Self::ReleaseAll { id } => {
                buf[3] = 0x07;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
            }
            Self::Ack { id } => {
                buf[3] = 0x08;
                buf[4..8].copy_from_slice(&id.to_le_bytes());
            }
            Self::Ping { seq, timestamp_us } => {
                buf[3] = 0x09;
                buf[4..8].copy_from_slice(&seq.to_le_bytes());
                buf[8..16].copy_from_slice(&timestamp_us.to_le_bytes());
            }
            Self::Pong { seq, timestamp_us } => {
                buf[3] = 0x0A;
                buf[4..8].copy_from_slice(&seq.to_le_bytes());
                buf[8..16].copy_from_slice(&timestamp_us.to_le_bytes());
            }
            Self::DiscoverReq { reply_port } => {
                buf[3] = 0x0B;
                buf[4..6].copy_from_slice(&reply_port.to_le_bytes());
            }
            Self::DiscoverResp { data_port } => {
                buf[3] = 0x0C;
                buf[4..6].copy_from_slice(&data_port.to_le_bytes());
            }
        }

        buf
    }

    pub fn decode(data: &[u8]) -> Result<Self, ProtocolError> {
        if data.len() != PACKET_SIZE {
            return Err(ProtocolError::InvalidLength(data.len()));
        }
        if data[0] != MAGIC[0] || data[1] != MAGIC[1] {
            return Err(ProtocolError::InvalidMagic);
        }
        if data[2] != VERSION {
            return Err(ProtocolError::UnsupportedVersion(data[2]));
        }

        let u32_at = |start: usize| -> u32 {
            u32::from_le_bytes([data[start], data[start + 1], data[start + 2], data[start + 3]])
        };
        let i32_at = |start: usize| -> i32 {
            i32::from_le_bytes([data[start], data[start + 1], data[start + 2], data[start + 3]])
        };
        let u16_at = |start: usize| -> u16 { u16::from_le_bytes([data[start], data[start + 1]]) };
        let u64_at = |start: usize| -> u64 {
            u64::from_le_bytes([
                data[start],
                data[start + 1],
                data[start + 2],
                data[start + 3],
                data[start + 4],
                data[start + 5],
                data[start + 6],
                data[start + 7],
            ])
        };

        match data[3] {
            0x01 => Ok(Self::MouseMove {
                seq: u32_at(4),
                dx: i32_at(8),
                dy: i32_at(12),
            }),
            0x02 => Ok(Self::MouseButton {
                id: u32_at(4),
                button: MouseButton::from_u8(data[8])?,
                down: data[9] != 0,
            }),
            0x03 => Ok(Self::MouseWheel {
                id: u32_at(4),
                delta: i32_at(8),
                horizontal: data[12] != 0,
            }),
            0x04 => Ok(Self::KeyEvent {
                id: u32_at(4),
                vk: u16_at(8),
                scan: u16_at(10),
                flags: data[12],
            }),
            0x05 => Ok(Self::EnterScreen {
                id: u32_at(4),
                edge: Edge::from_u8(data[8])?,
                pos_ratio: u16_at(9),
            }),
            0x06 => Ok(Self::LeaveScreen {
                id: u32_at(4),
                pos_ratio: u16_at(8),
            }),
            0x07 => Ok(Self::ReleaseAll { id: u32_at(4) }),
            0x08 => Ok(Self::Ack { id: u32_at(4) }),
            0x09 => Ok(Self::Ping {
                seq: u32_at(4),
                timestamp_us: u64_at(8),
            }),
            0x0A => Ok(Self::Pong {
                seq: u32_at(4),
                timestamp_us: u64_at(8),
            }),
            0x0B => Ok(Self::DiscoverReq {
                reply_port: u16_at(4),
            }),
            0x0C => Ok(Self::DiscoverResp {
                data_port: u16_at(4),
            }),
            other => Err(ProtocolError::UnknownType(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_packets() {
        let packets = [
            Packet::MouseMove {
                seq: 42,
                dx: -15,
                dy: 27,
            },
            Packet::MouseButton {
                id: 1,
                button: MouseButton::Right,
                down: true,
            },
            Packet::MouseWheel {
                id: 2,
                delta: -120,
                horizontal: false,
            },
            Packet::KeyEvent {
                id: 3,
                vk: 0x41,
                scan: 0x1E,
                flags: KEY_FLAG_UP | KEY_FLAG_EXTENDED,
            },
            Packet::EnterScreen {
                id: 4,
                edge: Edge::Right,
                pos_ratio: 32768,
            },
            Packet::LeaveScreen {
                id: 5,
                pos_ratio: 12345,
            },
            Packet::ReleaseAll { id: 6 },
            Packet::Ack { id: 6 },
            Packet::Ping {
                seq: 99,
                timestamp_us: 1_234_567_890,
            },
            Packet::Pong {
                seq: 99,
                timestamp_us: 1_234_567_890,
            },
            Packet::DiscoverReq { reply_port: 24800 },
            Packet::DiscoverResp { data_port: 24800 },
        ];

        for pkt in packets {
            let encoded = pkt.encode();
            assert_eq!(encoded.len(), PACKET_SIZE);
            let decoded = Packet::decode(&encoded).expect("valid packet must decode");
            assert_eq!(decoded, pkt);
        }
    }

    #[test]
    fn rejects_invalid_header_and_length() {
        assert_eq!(
            Packet::decode(&[0u8; 8]),
            Err(ProtocolError::InvalidLength(8))
        );

        let mut bad_magic = Packet::Ack { id: 1 }.encode();
        bad_magic[0] = 0x00;
        assert_eq!(Packet::decode(&bad_magic), Err(ProtocolError::InvalidMagic));

        let mut bad_ver = Packet::Ack { id: 1 }.encode();
        bad_ver[2] = 0x99;
        assert_eq!(
            Packet::decode(&bad_ver),
            Err(ProtocolError::UnsupportedVersion(0x99))
        );

        let mut bad_type = Packet::Ack { id: 1 }.encode();
        bad_type[3] = 0xFF;
        assert_eq!(
            Packet::decode(&bad_type),
            Err(ProtocolError::UnknownType(0xFF))
        );
    }

    #[test]
    fn edge_opposite_is_symmetric() {
        for edge in [Edge::Right, Edge::Left, Edge::Top, Edge::Bottom] {
            assert_eq!(edge.opposite().opposite(), edge);
        }
    }
}
