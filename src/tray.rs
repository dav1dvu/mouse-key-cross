use std::sync::mpsc::Sender;

/// Events sent from the native Windows System Tray icon to the UI / runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    PairNow,
    Disconnect,
    Exit,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use anyhow::{Context, Result};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        PostMessageW, RegisterClassW, SetForegroundWindow, TrackPopupMenu, TranslateMessage,
        HICON, ICONINFO, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
        WM_NULL, WM_RBUTTONUP, WNDCLASSW,
    };

    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
    const CMD_OPEN: usize = 1001;
    const CMD_PAIR: usize = 1002;
    const CMD_DISCONNECT: usize = 1003;
    const CMD_EXIT: usize = 1004;

    static TRAY_TX: OnceLock<Sender<TrayCommand>> = OnceLock::new();
    static TRAY_HWND: OnceLock<isize> = OnceLock::new();

    /// Creates a crisp 16x16 Minimalist monochrome tray icon (two side-by-side displays)
    /// directly in memory — zero external `.ico` files required.
    unsafe fn create_minimalist_icon() -> HICON {
        const W: i32 = 16;
        const H: i32 = 16;
        let mut pixels = vec![0u32; (W * H) as usize];

        for y in 0..H {
            for x in 0..W {
                let bg = 0xFF111111u32; // Solid charcoal square
                let white = 0xFFF7F6F3u32; // Warm bone white
                let accent = 0xFF93C5FDu32; // Subtle slate-blue for peer screen

                let in_left_screen = (2..=6).contains(&x) && (4..=11).contains(&y);
                let in_right_screen = (9..=13).contains(&x) && (4..=11).contains(&y);
                let in_bridge = (6..=9).contains(&x) && (7..=8).contains(&y);

                let color = if in_bridge {
                    white
                } else if in_left_screen {
                    white
                } else if in_right_screen {
                    accent
                } else {
                    bg
                };
                pixels[(y * W + x) as usize] = color;
            }
        }

        let color_bmp: HBITMAP = CreateBitmap(W, H, 1, 32, pixels.as_ptr() as *const _);
        let mask_bits = vec![0u8; ((W * H) / 8) as usize];
        let mask_bmp: HBITMAP = CreateBitmap(W, H, 1, 1, mask_bits.as_ptr() as *const _);

        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color_bmp);
        DeleteObject(mask_bmp);
        icon
    }

    fn write_tip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (i, u) in text.encode_utf16().take(127).enumerate() {
            dst[i] = u;
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_CALLBACK => {
                let mouse_msg = (lparam & 0xFFFF) as u32;
                match mouse_msg {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        if let Some(tx) = TRAY_TX.get() {
                            let _ = tx.send(TrayCommand::ShowWindow);
                        }
                    }
                    WM_RBUTTONUP => {
                        let menu = CreatePopupMenu();
                        if !menu.is_null() {
                            let open_w: Vec<u16> = "Open MouseKeyCross / Mở giao diện\0"
                                .encode_utf16()
                                .collect();
                            let pair_w: Vec<u16> =
                                "Search & Pair / Tìm kiếm ghép cặp\0".encode_utf16().collect();
                            let disc_w: Vec<u16> =
                                "Disconnect / Ngắt kết nối\0".encode_utf16().collect();
                            let exit_w: Vec<u16> = "Exit / Thoát\0".encode_utf16().collect();

                            AppendMenuW(menu, MF_STRING, CMD_OPEN, open_w.as_ptr());
                            AppendMenuW(menu, MF_STRING, CMD_PAIR, pair_w.as_ptr());
                            AppendMenuW(menu, MF_STRING, CMD_DISCONNECT, disc_w.as_ptr());
                            AppendMenuW(menu, MF_SEPARATOR, 0, null());
                            AppendMenuW(menu, MF_STRING, CMD_EXIT, exit_w.as_ptr());

                            let mut pt = POINT { x: 0, y: 0 };
                            GetCursorPos(&mut pt);
                            SetForegroundWindow(hwnd);
                            let selected = TrackPopupMenu(
                                menu,
                                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
                                pt.x,
                                pt.y,
                                0,
                                hwnd,
                                null(),
                            ) as usize;
                            PostMessageW(hwnd, WM_NULL, 0, 0);
                            DestroyMenu(menu);

                            if let Some(tx) = TRAY_TX.get() {
                                match selected {
                                    CMD_OPEN => {
                                        let _ = tx.send(TrayCommand::ShowWindow);
                                    }
                                    CMD_PAIR => {
                                        let _ = tx.send(TrayCommand::PairNow);
                                    }
                                    CMD_DISCONNECT => {
                                        let _ = tx.send(TrayCommand::Disconnect);
                                    }
                                    CMD_EXIT => {
                                        let _ = tx.send(TrayCommand::Exit);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
                return 0;
            }
            WM_TRAY_UPDATE_TIP => {
                if lparam != 0 {
                    let tip_box = Box::from_raw(lparam as *mut String);
                    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                    nid.hWnd = hwnd;
                    nid.uID = 1;
                    nid.uFlags = NIF_TIP;
                    write_tip(&mut nid.szTip, &tip_box);
                    Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub struct SystemTray {
        hwnd: isize,
    }

    impl SystemTray {
        pub fn spawn(tx: Sender<TrayCommand>) -> Result<Self> {
            let _ = TRAY_TX.set(tx);
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<isize>>();

            std::thread::Builder::new()
                .name("mkc-tray".to_string())
                .spawn(move || unsafe {
                    let hmod = GetModuleHandleW(null());
                    let class_name: Vec<u16> = "MouseKeyCrossTrayClass\0".encode_utf16().collect();
                    let wc = WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(tray_wnd_proc),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: hmod,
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
                        null_mut(),
                        null_mut(),
                        hmod,
                        null(),
                    );
                    if hwnd.is_null() {
                        let _ = ready_tx.send(Err(anyhow::anyhow!("failed to create tray window")));
                        return;
                    }

                    let icon = create_minimalist_icon();
                    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                    nid.hWnd = hwnd;
                    nid.uID = 1;
                    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                    nid.uCallbackMessage = WM_TRAY_CALLBACK;
                    nid.hIcon = icon;
                    write_tip(&mut nid.szTip, "MouseKeyCross — Standby");
                    Shell_NotifyIconW(NIM_ADD, &nid);

                    let hwnd_val = hwnd as isize;
                    let _ = TRAY_HWND.set(hwnd_val);
                    let _ = ready_tx.send(Ok(hwnd_val));

                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    Shell_NotifyIconW(NIM_DELETE, &nid);
                    if !icon.is_null() {
                        DestroyIcon(icon);
                    }
                    DestroyWindow(hwnd);
                })
                .context("failed to spawn system tray thread")?;

            let hwnd = ready_rx.recv()??;
            Ok(Self { hwnd })
        }

        pub fn set_tooltip(&self, tip: String) {
            let ptr = Box::into_raw(Box::new(tip)) as LPARAM;
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_TRAY_UPDATE_TIP, 0, ptr);
            }
        }

        pub fn remove_icon(&self) {
            unsafe {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd as HWND;
                nid.uID = 1;
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }

    impl Drop for SystemTray {
        fn drop(&mut self) {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::SystemTray;

#[cfg(not(windows))]
pub struct SystemTray;

#[cfg(not(windows))]
impl SystemTray {
    pub fn spawn(_tx: Sender<TrayCommand>) -> anyhow::Result<Self> {
        Ok(Self)
    }
    pub fn set_tooltip(&self, _tip: String) {}
    pub fn remove_icon(&self) {}
}
