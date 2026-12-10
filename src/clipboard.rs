use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use anyhow::{Context, Result};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

/// Maximum raw clipboard DIB image size we auto-sync (32 MB raw -> ~1-3 MB compressed).
const MAX_CLIPBOARD_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CLIPBOARD_TEXT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Text(String),
    /// Zlib-compressed Windows `CF_DIB` bitmap bytes + `(width, height)` for UI display.
    ImageDibZlib {
        compressed: Vec<u8>,
        width: u32,
        height: u32,
    },
}

/// Fast, deterministic 64-bit FNV-1a hash used to prevent clipboard echo loops between peers.
pub fn fnv1a_hash(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn compress_dib(raw_dib: &[u8]) -> Result<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw_dib).context("failed to compress DIB")?;
    enc.finish().context("failed to finish DIB compression")
}

pub fn decompress_dib(compressed: &[u8]) -> Result<Vec<u8>> {
    let mut dec = ZlibDecoder::new(compressed);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .context("failed to decompress DIB")?;
    Ok(out)
}

/// Parses `(width, height)` from a Windows `BITMAPINFOHEADER` at the start of `CF_DIB`.
pub fn dib_dimensions(raw_dib: &[u8]) -> (u32, u32) {
    if raw_dib.len() >= 12 {
        let w = i32::from_le_bytes([raw_dib[4], raw_dib[5], raw_dib[6], raw_dib[7]]).unsigned_abs();
        let h = i32::from_le_bytes([raw_dib[8], raw_dib[9], raw_dib[10], raw_dib[11]]).unsigned_abs();
        (w, h)
    } else {
        (0, 0)
    }
}

/// Shared anti-loop state between the clipboard listener and the network receiver.
pub struct ClipboardGuard {
    pub enabled: AtomicBool,
    pub last_applied_hash: AtomicU64,
}

impl ClipboardGuard {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            last_applied_hash: AtomicU64::new(0),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }
}

#[cfg(windows)]
mod win_clip {
    use super::*;
    use std::ptr::{copy_nonoverlapping, null, null_mut};
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::DataExchange::{
        AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
        IsClipboardFormatAvailable, OpenClipboard, RemoveClipboardFormatListener, SetClipboardData,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG, WM_CLIPBOARDUPDATE, WNDCLASSW,
    };

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;

    struct ClipListenerCtx {
        tx: Sender<ClipboardPayload>,
        guard: Arc<ClipboardGuard>,
    }

    static CLIP_CTX: OnceLock<ClipListenerCtx> = OnceLock::new();

    unsafe extern "system" fn clip_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CLIPBOARDUPDATE {
            if let Some(ctx) = CLIP_CTX.get() {
                if ctx.guard.is_enabled() {
                    if let Some((payload, hash)) = read_local_clipboard() {
                        if hash != 0 && hash != ctx.guard.last_applied_hash.load(Ordering::Acquire)
                        {
                            let _ = ctx.tx.send(payload);
                        }
                    }
                }
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// Spawns a zero-CPU event-driven Win32 clipboard listener thread (`AddClipboardFormatListener`).
    pub fn spawn_clipboard_listener(
        tx: Sender<ClipboardPayload>,
        guard: Arc<ClipboardGuard>,
    ) -> Result<()> {
        let _ = CLIP_CTX.set(ClipListenerCtx { tx, guard });
        std::thread::Builder::new()
            .name("mkc-clipboard".to_string())
            .spawn(|| unsafe {
                let hinstance = GetModuleHandleW(null());
                let class_name: Vec<u16> = "MouseKeyCrossClipClass\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(clip_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinstance,
                    hIcon: null_mut(),
                    hCursor: null_mut(),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    hinstance,
                    null(),
                );
                if hwnd.is_null() {
                    return;
                }
                AddClipboardFormatListener(hwnd);

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                RemoveClipboardFormatListener(hwnd);
                DestroyWindow(hwnd);
            })
            .context("failed to spawn clipboard listener thread")?;
        Ok(())
    }

    fn read_local_clipboard() -> Option<(ClipboardPayload, u64)> {
        unsafe {
            // Brief retry loop because another app may still hold the clipboard open for a few ms
            let mut opened = false;
            for _ in 0..4 {
                if OpenClipboard(null_mut()) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if !opened {
                return None;
            }

            let result = if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
                let handle = GetClipboardData(CF_UNICODETEXT);
                if !handle.is_null() {
                    let size = GlobalSize(handle);
                    let ptr = GlobalLock(handle) as *const u16;
                    let text_opt = if !ptr.is_null() && size >= 2 && size <= MAX_CLIPBOARD_TEXT_BYTES
                    {
                        let slice = std::slice::from_raw_parts(ptr, size / 2);
                        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                        let s = String::from_utf16_lossy(&slice[..end]);
                        if s.is_empty() {
                            None
                        } else {
                            let h = fnv1a_hash(s.as_bytes());
                            Some((ClipboardPayload::Text(s), h))
                        }
                    } else {
                        None
                    };
                    GlobalUnlock(handle);
                    text_opt
                } else {
                    None
                }
            } else if IsClipboardFormatAvailable(CF_DIB) != 0 {
                let handle = GetClipboardData(CF_DIB);
                if !handle.is_null() {
                    let size = GlobalSize(handle);
                    let ptr = GlobalLock(handle) as *const u8;
                    let img_opt =
                        if !ptr.is_null() && size >= 40 && size <= MAX_CLIPBOARD_IMAGE_BYTES {
                            let raw = std::slice::from_raw_parts(ptr, size);
                            let hash = fnv1a_hash(raw);
                            let (width, height) = dib_dimensions(raw);
                            compress_dib(raw).ok().map(|compressed| {
                                (
                                    ClipboardPayload::ImageDibZlib {
                                        compressed,
                                        width,
                                        height,
                                    },
                                    hash,
                                )
                            })
                        } else {
                            None
                        };
                    GlobalUnlock(handle);
                    img_opt
                } else {
                    None
                }
            } else {
                None
            };

            CloseClipboard();
            result
        }
    }

    /// Writes received remote text or DIB image into the local Windows clipboard.
    pub fn apply_remote_clipboard(payload: &ClipboardPayload, guard: &ClipboardGuard) -> Result<()> {
        if !guard.is_enabled() {
            return Ok(());
        }

        match payload {
            ClipboardPayload::Text(text) => {
                let hash = fnv1a_hash(text.as_bytes());
                guard.last_applied_hash.store(hash, Ordering::Release);
                let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                let byte_len = utf16.len() * 2;
                set_clipboard_bytes(CF_UNICODETEXT, unsafe {
                    std::slice::from_raw_parts(utf16.as_ptr() as *const u8, byte_len)
                })
            }
            ClipboardPayload::ImageDibZlib { compressed, .. } => {
                let raw = decompress_dib(compressed)?;
                if raw.len() > MAX_CLIPBOARD_IMAGE_BYTES {
                    anyhow::bail!("remote clipboard image exceeds safety limit");
                }
                let hash = fnv1a_hash(&raw);
                guard.last_applied_hash.store(hash, Ordering::Release);
                set_clipboard_bytes(CF_DIB, &raw)
            }
        }
    }

    fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<()> {
        unsafe {
            let mut opened = false;
            for _ in 0..5 {
                if OpenClipboard(null_mut()) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            if !opened {
                anyhow::bail!("failed to open Windows clipboard");
            }
            EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if hmem.is_null() {
                CloseClipboard();
                anyhow::bail!("GlobalAlloc failed for clipboard");
            }
            let dst = GlobalLock(hmem) as *mut u8;
            if dst.is_null() {
                CloseClipboard();
                anyhow::bail!("GlobalLock failed for clipboard");
            }
            copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            GlobalUnlock(hmem);
            SetClipboardData(format, hmem);
            CloseClipboard();
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win_clip::{apply_remote_clipboard, spawn_clipboard_listener};

#[cfg(not(windows))]
pub fn spawn_clipboard_listener(
    _tx: Sender<ClipboardPayload>,
    _guard: Arc<ClipboardGuard>,
) -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_remote_clipboard(_payload: &ClipboardPayload, _guard: &ClipboardGuard) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_compression_and_hash_roundtrip() {
        let mut fake_dib = vec![0u8; 4096];
        // BITMAPINFOHEADER width=1920, height=1080
        fake_dib[4..8].copy_from_slice(&1920i32.to_le_bytes());
        fake_dib[8..12].copy_from_slice(&1080i32.to_le_bytes());
        assert_eq!(dib_dimensions(&fake_dib), (1920, 1080));

        let compressed = compress_dib(&fake_dib).expect("compress");
        assert!(compressed.len() < fake_dib.len());
        let restored = decompress_dib(&compressed).expect("decompress");
        assert_eq!(restored, fake_dib);
        assert_eq!(fnv1a_hash(&fake_dib), fnv1a_hash(&restored));
    }
}
