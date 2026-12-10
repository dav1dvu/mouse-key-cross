use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::audio::AudioRouteMode;
use crate::devices::HostInventory;

pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
pub const FILE_CHUNK_SIZE: usize = 64 * 1024;

pub const STREAM_MAGIC: [u8; 3] = *b"MKC";
pub const STREAM_KIND_CONTROL: u8 = 1;
pub const STREAM_KIND_FILE: u8 = 2;
pub const FILE_ACK_BYTE: u8 = 0x06;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Control,
    FileTransfer,
}

pub fn write_stream_header<W: Write>(writer: &mut W, kind: StreamKind) -> Result<()> {
    let tag = match kind {
        StreamKind::Control => STREAM_KIND_CONTROL,
        StreamKind::FileTransfer => STREAM_KIND_FILE,
    };
    writer.write_all(&[STREAM_MAGIC[0], STREAM_MAGIC[1], STREAM_MAGIC[2], tag])?;
    writer.flush()?;
    Ok(())
}

pub fn read_stream_header<R: Read>(reader: &mut R, stop: &AtomicBool) -> Result<StreamKind> {
    let mut hdr = [0u8; 4];
    read_exact_interruptible(reader, &mut hdr, stop)?;
    if hdr[0..3] != STREAM_MAGIC {
        bail!("invalid sync stream magic: {:?}", &hdr[0..3]);
    }
    match hdr[3] {
        STREAM_KIND_CONTROL => Ok(StreamKind::Control),
        STREAM_KIND_FILE => Ok(StreamKind::FileTransfer),
        other => bail!("unknown sync stream kind: {other}"),
    }
}

/// Reads `buf.len()` bytes without ever losing partial progress on `WouldBlock`/`TimedOut`.
/// Checks `stop` between read timeouts so background threads exit promptly on shutdown.
pub fn read_exact_interruptible<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        if stop.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                ErrorKind::Interrupted,
                "sync reader stopped",
            ));
        }
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "peer closed TCP connection",
                ));
            }
            Ok(n) => {
                filled += n;
            }
            Err(e)
                if e.kind() == ErrorKind::WouldBlock
                    || e.kind() == ErrorKind::TimedOut
                    || e.kind() == ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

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

/// Canonical display layout shared by both laptops:
/// `b_offset_from_a` is always the position of Machine B's monitor cluster relative to Machine A.
/// `updated_at_ms` lets both laptops converge on the most recently saved arrangement upon reconnect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutSyncMsg {
    pub b_offset_from_a: (i32, i32),
    #[serde(default)]
    pub updated_at_ms: u64,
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
    let never_stop = AtomicBool::new(false);
    read_sync_message_interruptible(reader, &never_stop)
}

pub fn read_sync_message_interruptible<R: Read>(
    reader: &mut R,
    stop: &AtomicBool,
) -> Result<SyncMessage> {
    let mut header = [0u8; 5];
    read_exact_interruptible(reader, &mut header, stop)?;
    let tag = FrameTag::from_u8(header[0])?;
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME_BYTES {
        bail!("incoming sync frame exceeds max size ({len} bytes)");
    }
    let mut payload = vec![0u8; len];
    read_exact_interruptible(reader, &mut payload, stop)?;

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

/// Streams a local file in 64KB chunks over a dedicated TCP file-transfer stream
/// without interfering with the control/clipboard session, then waits for a 1-byte ACK.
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

    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));

    write_stream_header(stream, StreamKind::FileTransfer)?;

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

    // Wait for receiver's 1-byte ACK after flushing to disk so the TCP close is graceful.
    let mut ack = [0u8; 1];
    let _ = stream.read_exact(&mut ack);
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

    struct FlakyChunkReader {
        data: Vec<u8>,
        pos: usize,
        step: usize,
    }

    impl Read for FlakyChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.step += 1;
            // Every second read simulates a 200ms socket read timeout mid-frame!
            if self.step % 2 == 1 {
                return Err(std::io::Error::new(ErrorKind::TimedOut, "simulated timeout"));
            }
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let take = buf.len().min(7).min(self.data.len() - self.pos);
            buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    #[test]
    fn sync_message_framing_roundtrip() {
        let mut buf = Vec::new();
        write_sync_message(&mut buf, &SyncMessage::ClipboardText("Xin chào Việt Nam!".into()))
            .expect("write text");
        write_sync_message(
            &mut buf,
            &SyncMessage::LayoutUpdate(LayoutSyncMsg {
                b_offset_from_a: (1920, -120),
                updated_at_ms: 1700000000000,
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
            SyncMessage::ClipboardText(s) => assert_eq!(s, "Xin chào Việt Nam!"),
            other => panic!("unexpected {other:?}"),
        }
        match read_sync_message(&mut cursor).expect("read 2") {
            SyncMessage::LayoutUpdate(l) => {
                assert_eq!(l.b_offset_from_a, (1920, -120));
                assert_eq!(l.updated_at_ms, 1700000000000);
            }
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

    #[test]
    fn interruptible_reader_survives_mid_frame_timeouts_without_desync() {
        let mut wire = Vec::new();
        write_stream_header(&mut wire, StreamKind::FileTransfer).expect("hdr");
        let payload = vec![0xABu8; 4096];
        write_sync_message(
            &mut wire,
            &SyncMessage::FileChunk {
                transfer_id: 42,
                data: payload.clone(),
            },
        )
        .expect("chunk");
        write_sync_message(&mut wire, &SyncMessage::FileComplete { transfer_id: 42 })
            .expect("complete");

        let stop = AtomicBool::new(false);
        let mut flaky = FlakyChunkReader {
            data: wire,
            pos: 0,
            step: 0,
        };
        assert_eq!(
            read_stream_header(&mut flaky, &stop).expect("read hdr"),
            StreamKind::FileTransfer
        );
        match read_sync_message_interruptible(&mut flaky, &stop).expect("read chunk") {
            SyncMessage::FileChunk { transfer_id, data } => {
                assert_eq!(transfer_id, 42);
                assert_eq!(data, payload);
            }
            other => panic!("unexpected {other:?}"),
        }
        match read_sync_message_interruptible(&mut flaky, &stop).expect("read complete") {
            SyncMessage::FileComplete { transfer_id } => assert_eq!(transfer_id, 42),
            other => panic!("unexpected {other:?}"),
        }
    }
}
