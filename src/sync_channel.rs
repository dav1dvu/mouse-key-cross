use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::audio::AudioRouteMode;
use crate::devices::HostInventory;

pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
pub const FILE_CHUNK_SIZE: usize = 64 * 1024;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameTag {
    Inventory = 1,
    LayoutUpdate = 2,
    DeviceRouting = 3,
    ClipboardText = 4,
    ClipboardImage = 5,
    FileStart = 6,
    FileChunk = 7,
    FileComplete = 8,
}

impl FrameTag {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Self::Inventory),
            2 => Ok(Self::LayoutUpdate),
            3 => Ok(Self::DeviceRouting),
            4 => Ok(Self::ClipboardText),
            5 => Ok(Self::ClipboardImage),
            6 => Ok(Self::FileStart),
            7 => Ok(Self::FileChunk),
            8 => Ok(Self::FileComplete),
            other => bail!("unknown sync frame tag: {other}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutSyncMsg {
    pub peer_offset: (i32, i32),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRoutingMsg {
    /// Device IDs enabled for sharing on the recipient PC (None = keep unchanged).
    pub target_shared_mice: Option<Vec<String>>,
    pub target_shared_keyboards: Option<Vec<String>>,
    /// Audio streaming command for the recipient PC.
    pub audio_mode: Option<AudioRouteMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileStartMsg {
    pub transfer_id: u64,
    pub filename: String,
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
pub enum SyncMessage {
    Inventory(HostInventory),
    LayoutUpdate(LayoutSyncMsg),
    DeviceRouting(DeviceRoutingMsg),
    ClipboardText(String),
    ClipboardImage {
        width: u32,
        height: u32,
        compressed_dib: Vec<u8>,
    },
    FileStart(FileStartMsg),
    FileChunk {
        transfer_id: u64,
        data: Vec<u8>,
    },
    FileComplete {
        transfer_id: u64,
    },
}

pub fn write_sync_message<W: Write>(writer: &mut W, msg: &SyncMessage) -> Result<()> {
    let (tag, payload): (FrameTag, Vec<u8>) = match msg {
        SyncMessage::Inventory(inv) => (FrameTag::Inventory, serde_json::to_vec(inv)?),
        SyncMessage::LayoutUpdate(l) => (FrameTag::LayoutUpdate, serde_json::to_vec(l)?),
        SyncMessage::DeviceRouting(r) => (FrameTag::DeviceRouting, serde_json::to_vec(r)?),
        SyncMessage::ClipboardText(t) => (FrameTag::ClipboardText, t.as_bytes().to_vec()),
        SyncMessage::ClipboardImage {
            width,
            height,
            compressed_dib,
        } => {
            let mut buf = Vec::with_capacity(8 + compressed_dib.len());
            buf.extend_from_slice(&width.to_le_bytes());
            buf.extend_from_slice(&height.to_le_bytes());
            buf.extend_from_slice(compressed_dib);
            (FrameTag::ClipboardImage, buf)
        }
        SyncMessage::FileStart(meta) => (FrameTag::FileStart, serde_json::to_vec(meta)?),
        SyncMessage::FileChunk { transfer_id, data } => {
            let mut buf = Vec::with_capacity(8 + data.len());
            buf.extend_from_slice(&transfer_id.to_le_bytes());
            buf.extend_from_slice(data);
            (FrameTag::FileChunk, buf)
        }
        SyncMessage::FileComplete { transfer_id } => {
            (FrameTag::FileComplete, transfer_id.to_le_bytes().to_vec())
        }
    };

    if payload.len() > MAX_FRAME_BYTES {
        bail!("sync frame too large: {} bytes", payload.len());
    }

    let mut header = [0u8; 5];
    header[0] = tag as u8;
    header[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    writer.write_all(&header)?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

pub fn read_sync_message<R: Read>(reader: &mut R) -> Result<SyncMessage> {
    let mut header = [0u8; 5];
    reader.read_exact(&mut header)?;
    let tag = FrameTag::from_u8(header[0])?;
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME_BYTES {
        bail!("incoming sync frame exceeds max size ({len} bytes)");
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;

    match tag {
        FrameTag::Inventory => Ok(SyncMessage::Inventory(serde_json::from_slice(&payload)?)),
        FrameTag::LayoutUpdate => Ok(SyncMessage::LayoutUpdate(serde_json::from_slice(&payload)?)),
        FrameTag::DeviceRouting => Ok(SyncMessage::DeviceRouting(serde_json::from_slice(&payload)?)),
        FrameTag::ClipboardText => Ok(SyncMessage::ClipboardText(
            String::from_utf8(payload).context("invalid UTF-8 in clipboard text")?,
        )),
        FrameTag::ClipboardImage => {
            if payload.len() < 8 {
                bail!("truncated clipboard image frame");
            }
            let width = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let height = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
            Ok(SyncMessage::ClipboardImage {
                width,
                height,
                compressed_dib: payload[8..].to_vec(),
            })
        }
        FrameTag::FileStart => Ok(SyncMessage::FileStart(serde_json::from_slice(&payload)?)),
        FrameTag::FileChunk => {
            if payload.len() < 8 {
                bail!("truncated file chunk frame");
            }
            let transfer_id = u64::from_le_bytes([
                payload[0], payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
                payload[7],
            ]);
            Ok(SyncMessage::FileChunk {
                transfer_id,
                data: payload[8..].to_vec(),
            })
        }
        FrameTag::FileComplete => {
            if payload.len() != 8 {
                bail!("invalid file complete frame");
            }
            let transfer_id = u64::from_le_bytes([
                payload[0], payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
                payload[7],
            ]);
            Ok(SyncMessage::FileComplete { transfer_id })
        }
    }
}

/// Streams a local file in 64KB chunks over the TCP sync channel without loading it into RAM.
pub fn send_file_streamed<F>(
    stream: &mut TcpStream,
    transfer_id: u64,
    path: &Path,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, u64),
{
    let filename = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file.bin".to_string());
    let mut file =
        File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let total_bytes = file.metadata()?.len();

    write_sync_message(
        stream,
        &SyncMessage::FileStart(FileStartMsg {
            transfer_id,
            filename,
            total_bytes,
        }),
    )?;

    let mut sent: u64 = 0;
    let mut buf = vec![0u8; FILE_CHUNK_SIZE];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        write_sync_message(
            stream,
            &SyncMessage::FileChunk {
                transfer_id,
                data: buf[..n].to_vec(),
            },
        )?;
        sent += n as u64;
        on_progress(sent, total_bytes);
    }

    write_sync_message(stream, &SyncMessage::FileComplete { transfer_id })?;
    Ok(sent)
}

/// Sanitizes an incoming filename and resolves collisions (e.g. `photo (1).png`) inside `download_dir`.
pub fn allocate_receive_path(download_dir: &Path, raw_filename: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(download_dir).with_context(|| {
        format!(
            "failed to create download directory {}",
            download_dir.display()
        )
    })?;

    let safe_name = Path::new(raw_filename)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "received_file".to_string());
    let safe_name = safe_name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");

    let candidate = download_dir.join(&safe_name);
    if !candidate.exists() {
        return Ok(candidate);
    }

    let stem = Path::new(&safe_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let ext = Path::new(&safe_name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();

    for i in 1..=9999 {
        let alt = download_dir.join(format!("{stem} ({i}){ext}"));
        if !alt.exists() {
            return Ok(alt);
        }
    }
    Ok(download_dir.join(format!("{stem}_new{ext}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn sync_message_framing_roundtrip() {
        let mut buf = Vec::new();
        write_sync_message(&mut buf, &SyncMessage::ClipboardText("Xin chao Viet Nam!".into()))
            .expect("write text");
        write_sync_message(
            &mut buf,
            &SyncMessage::LayoutUpdate(LayoutSyncMsg {
                peer_offset: (1920, -120),
            }),
        )
        .expect("write layout");
        write_sync_message(
            &mut buf,
            &SyncMessage::ClipboardImage {
                width: 800,
                height: 600,
                compressed_dib: vec![1, 2, 3, 4],
            },
        )
        .expect("write img");

        let mut cursor = Cursor::new(buf);
        match read_sync_message(&mut cursor).expect("read 1") {
            SyncMessage::ClipboardText(s) => assert_eq!(s, "Xin chao Viet Nam!"),
            other => panic!("unexpected {other:?}"),
        }
        match read_sync_message(&mut cursor).expect("read 2") {
            SyncMessage::LayoutUpdate(l) => assert_eq!(l.peer_offset, (1920, -120)),
            other => panic!("unexpected {other:?}"),
        }
        match read_sync_message(&mut cursor).expect("read 3") {
            SyncMessage::ClipboardImage {
                width,
                height,
                compressed_dib,
            } => {
                assert_eq!((width, height), (800, 600));
                assert_eq!(compressed_dib, vec![1, 2, 3, 4]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
