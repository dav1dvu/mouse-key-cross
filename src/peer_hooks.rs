use std::path::{Path, PathBuf};

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::HashSet;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
    use std::sync::mpsc::SyncSender;
    use std::sync::{Arc, Mutex, OnceLock, RwLock};

    use anyhow::{bail, Result};
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetMessageW, PostThreadMessageW, RegisterClassW, SetCursorPos, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT,
        LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, SW_SHOWNORMAL,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_INPUT, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
        WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW,
    };

    use crate::protocol::{Edge, MouseButton, KEY_FLAG_EXTENDED, KEY_FLAG_UP};
    use crate::state::RescueHotkeyTracker;
    use crate::topology::DesktopTopology;

    #[derive(Debug, Clone, Copy)]
    pub enum PeerHookEvent {
        EnterRemote {
            edge: Edge,
            pos_ratio: u16,
            target_x: i32,
            target_y: i32,
        },
        EmergencyReturn,
        MouseMove {
            dx: i32,
            dy: i32,
        },
        MouseButton {
            button: MouseButton,
            down: bool,
        },
        MouseWheel {
            delta: i32,
            horizontal: bool,
        },
        KeyEvent {
            vk: u16,
            scan: u16,
            flags: u8,
        },
    }

    #[derive(Debug, Clone, Default)]
    pub struct DeviceFilter {
        /// `None` = allow all mice; `Some(set)` = only allow mice whose raw HANDLE is in `set`.
        pub allowed_mice: Option<HashSet<u64>>,
        /// `None` = allow all keyboards; `Some(set)` = only allow keyboards whose raw HANDLE is in `set`.
        pub allowed_keyboards: Option<HashSet<u64>>,
    }

    impl DeviceFilter {
        fn mouse_allowed(&self, handle: u64) -> bool {
            match &self.allowed_mice {
                None => true,
                Some(set) => {
                    if set.is_empty() {
                        false
                    } else if handle == 0 {
                        // Raw Input hasn't delivered a handle yet; allow if at least one mouse is shared.
                        true
                    } else {
                        set.contains(&handle)
                    }
                }
            }
        }

        fn keyboard_allowed(&self, handle: u64) -> bool {
            match &self.allowed_keyboards {
                None => true,
                Some(set) => {
                    if set.is_empty() {
                        false
                    } else if handle == 0 {
                        true
                    } else {
                        set.contains(&handle)
                    }
                }
            }
        }
    }

    struct PeerHookShared {
        tx: SyncSender<PeerHookEvent>,
        remote_active: AtomicBool,
        peer_online: AtomicBool,
        park_x: AtomicI32,
        park_y: AtomicI32,
        last_mouse_handle: AtomicU64,
        last_keyboard_handle: AtomicU64,
        topology: RwLock<DesktopTopology>,
        filter: RwLock<DeviceFilter>,
        rescue: Mutex<RescueHotkeyTracker>,
    }

    static PEER_HOOK_SHARED: OnceLock<Arc<PeerHookShared>> = OnceLock::new();

    unsafe extern "system" fn raw_input_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_INPUT {
            if let Some(shared) = PEER_HOOK_SHARED.get() {
                let mut header: RAWINPUTHEADER = std::mem::zeroed();
                let mut size = size_of::<RAWINPUTHEADER>() as u32;
                let got = GetRawInputData(
                    lparam as HRAWINPUT,
                    RID_INPUT,
                    &mut header as *mut _ as *mut _,
                    &mut size,
                    size_of::<RAWINPUTHEADER>() as u32,
                );
                // Fallback if full RAWINPUT struct is needed
                if got == u32::MAX {
                    let mut raw: RAWINPUT = std::mem::zeroed();
                    let mut raw_size = size_of::<RAWINPUT>() as u32;
                    if GetRawInputData(
                        lparam as HRAWINPUT,
                        RID_INPUT,
                        &mut raw as *mut _ as *mut _,
                        &mut raw_size,
                        size_of::<RAWINPUTHEADER>() as u32,
                    ) != u32::MAX
                    {
                        header = raw.header;
                    }
                }
                let h = header.hDevice as usize as u64;
                if h != 0 {
                    if header.dwType == RIM_TYPEMOUSE {
                        shared.last_mouse_handle.store(h, Ordering::Relaxed);
                    } else if header.dwType == RIM_TYPEKEYBOARD {
                        shared.last_keyboard_handle.store(h, Ordering::Relaxed);
                    }
                }
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe extern "system" fn peer_mouse_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code >= 0 {
            if let Some(shared) = PEER_HOOK_SHARED.get() {
                let info = &*(l_param as *const MSLLHOOKSTRUCT);
                if (info.flags & LLMHF_INJECTED) != 0 {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                // Check per-device filter: if this physical mouse is NOT shared, let Windows handle it locally!
                let cur_mouse = shared.last_mouse_handle.load(Ordering::Relaxed);
                let allowed = shared
                    .filter
                    .read()
                    .map(|f| f.mouse_allowed(cur_mouse))
                    .unwrap_or(true);
                if !allowed {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                let msg = w_param as u32;
                let remote = shared.remote_active.load(Ordering::Acquire);

                if !remote {
                    if msg == WM_MOUSEMOVE && shared.peer_online.load(Ordering::Acquire) {
                        let cross = shared
                            .topology
                            .read()
                            .ok()
                            .and_then(|topo| topo.check_exit_to_peer(info.pt.x, info.pt.y));

                        if let Some(c) = cross {
                            shared.remote_active.store(true, Ordering::Release);
                            if let Ok(mut r) = shared.rescue.lock() {
                                r.reset();
                            }
                            let (px, py) = (
                                shared.park_x.load(Ordering::Relaxed),
                                shared.park_y.load(Ordering::Relaxed),
                            );
                            SetCursorPos(px, py);
                            let _ = shared.tx.try_send(PeerHookEvent::EnterRemote {
                                edge: c.exit_edge,
                                pos_ratio: c.pos_ratio,
                                target_x: c.target_x,
                                target_y: c.target_y,
                            });
                            return 1;
                        }
                    }
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                match msg {
                    WM_MOUSEMOVE => {
                        let px = shared.park_x.load(Ordering::Relaxed);
                        let py = shared.park_y.load(Ordering::Relaxed);
                        let dx = info.pt.x - px;
                        let dy = info.pt.y - py;
                        if dx != 0 || dy != 0 {
                            let _ = shared.tx.try_send(PeerHookEvent::MouseMove { dx, dy });
                        }
                        return 1;
                    }
                    WM_LBUTTONDOWN => {
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: MouseButton::Left,
                            down: true,
                        });
                        return 1;
                    }
                    WM_LBUTTONUP => {
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: MouseButton::Left,
                            down: false,
                        });
                        return 1;
                    }
                    WM_RBUTTONDOWN => {
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: MouseButton::Right,
                            down: true,
                        });
                        return 1;
                    }
                    WM_RBUTTONUP => {
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: MouseButton::Right,
                            down: false,
                        });
                        return 1;
                    }
                    WM_MBUTTONDOWN => {
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: MouseButton::Middle,
                            down: true,
                        });
                        return 1;
                    }
                    WM_MBUTTONUP => {
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: MouseButton::Middle,
                            down: false,
                        });
                        return 1;
                    }
                    WM_XBUTTONDOWN | WM_XBUTTONUP => {
                        let xbutton = ((info.mouseData >> 16) & 0xFFFF) as u16;
                        let btn = if xbutton == 1 {
                            MouseButton::X1
                        } else {
                            MouseButton::X2
                        };
                        let _ = shared.tx.try_send(PeerHookEvent::MouseButton {
                            button: btn,
                            down: msg == WM_XBUTTONDOWN,
                        });
                        return 1;
                    }
                    WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                        let delta = ((info.mouseData >> 16) as i16) as i32;
                        let _ = shared.tx.try_send(PeerHookEvent::MouseWheel {
                            delta,
                            horizontal: msg == WM_MOUSEHWHEEL,
                        });
                        return 1;
                    }
                    _ => {}
                }
            }
        }
        CallNextHookEx(null_mut(), n_code, w_param, l_param)
    }

    unsafe extern "system" fn peer_keyboard_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code >= 0 {
            if let Some(shared) = PEER_HOOK_SHARED.get() {
                let info = &*(l_param as *const KBDLLHOOKSTRUCT);
                if (info.flags & LLKHF_INJECTED) != 0 {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                let msg = w_param as u32;
                let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
                let vk = info.vkCode as u16;

                let rescue_hit = shared
                    .rescue
                    .lock()
                    .map(|mut r| r.on_key(vk, is_up))
                    .unwrap_or(false);

                if !shared.remote_active.load(Ordering::Acquire) {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                if rescue_hit {
                    shared.remote_active.store(false, Ordering::Release);
                    if let Ok(mut r) = shared.rescue.lock() {
                        r.reset();
                    }
                    let _ = shared.tx.try_send(PeerHookEvent::EmergencyReturn);
                    return 1;
                }

                // Check per-device keyboard filter
                let cur_kb = shared.last_keyboard_handle.load(Ordering::Relaxed);
                let allowed = shared
                    .filter
                    .read()
                    .map(|f| f.keyboard_allowed(cur_kb))
                    .unwrap_or(true);
                if !allowed {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                let mut flags = 0u8;
                if is_up {
                    flags |= KEY_FLAG_UP;
                }
                if (info.flags & LLKHF_EXTENDED) != 0 {
                    flags |= KEY_FLAG_EXTENDED;
                }

                let _ = shared.tx.try_send(PeerHookEvent::KeyEvent {
                    vk,
                    scan: info.scanCode as u16,
                    flags,
                });
                return 1;
            }
        }
        CallNextHookEx(null_mut(), n_code, w_param, l_param)
    }

    pub struct PeerHookController {
        thread_id: u32,
        shared: Arc<PeerHookShared>,
    }

    impl PeerHookController {
        pub fn start(
            tx: SyncSender<PeerHookEvent>,
            topology: DesktopTopology,
            filter: DeviceFilter,
        ) -> Result<Self> {
            let (lx1, ly1, lx2, ly2) = DesktopTopology::bounding_box(&topology.local_monitors);
            let park_x = (lx1 + lx2) / 2;
            let park_y = (ly1 + ly2) / 2;

            let shared = Arc::new(PeerHookShared {
                tx,
                remote_active: AtomicBool::new(false),
                peer_online: AtomicBool::new(false),
                park_x: AtomicI32::new(park_x),
                park_y: AtomicI32::new(park_y),
                last_mouse_handle: AtomicU64::new(0),
                last_keyboard_handle: AtomicU64::new(0),
                topology: RwLock::new(topology),
                filter: RwLock::new(filter),
                rescue: Mutex::new(RescueHotkeyTracker::new()),
            });

            if PEER_HOOK_SHARED.set(Arc::clone(&shared)).is_err() {
                bail!("peer hooks already initialized in this process");
            }

            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32>>();
            std::thread::Builder::new()
                .name("mkc-peer-hooks".to_string())
                .spawn(move || unsafe {
                    let tid = GetCurrentThreadId();
                    let hmod = GetModuleHandleW(null());

                    // Hidden message-only window for Raw Input device identification
                    let class_name: Vec<u16> = "MouseKeyCrossRawInput\0".encode_utf16().collect();
                    let wc = WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(raw_input_wnd_proc),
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
                    let raw_hwnd = CreateWindowExW(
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
                        hmod,
                        null(),
                    );
                    if !raw_hwnd.is_null() {
                        let rids = [
                            RAWINPUTDEVICE {
                                usUsagePage: 0x01,
                                usUsage: 0x02, // Generic Desktop: Mouse
                                dwFlags: RIDEV_INPUTSINK,
                                hwndTarget: raw_hwnd,
                            },
                            RAWINPUTDEVICE {
                                usUsagePage: 0x01,
                                usUsage: 0x06, // Generic Desktop: Keyboard
                                dwFlags: RIDEV_INPUTSINK,
                                hwndTarget: raw_hwnd,
                            },
                        ];
                        let _ = RegisterRawInputDevices(
                            rids.as_ptr(),
                            rids.len() as u32,
                            size_of::<RAWINPUTDEVICE>() as u32,
                        );
                    }

                    let mouse_hook: HHOOK =
                        SetWindowsHookExW(WH_MOUSE_LL, Some(peer_mouse_proc), hmod, 0);
                    let kb_hook: HHOOK =
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(peer_keyboard_proc), hmod, 0);
                    if mouse_hook.is_null() || kb_hook.is_null() {
                        if !mouse_hook.is_null() {
                            UnhookWindowsHookEx(mouse_hook);
                        }
                        if !kb_hook.is_null() {
                            UnhookWindowsHookEx(kb_hook);
                        }
                        if !raw_hwnd.is_null() {
                            DestroyWindow(raw_hwnd);
                        }
                        let _ = ready_tx.send(Err(anyhow::anyhow!(
                            "failed to install Win32 low-level input hooks"
                        )));
                        return;
                    }

                    let _ = ready_tx.send(Ok(tid));
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    UnhookWindowsHookEx(mouse_hook);
                    UnhookWindowsHookEx(kb_hook);
                    if !raw_hwnd.is_null() {
                        DestroyWindow(raw_hwnd);
                    }
                })?;

            let thread_id = ready_rx.recv()??;
            Ok(Self { thread_id, shared })
        }

        pub fn set_peer_online(&self, online: bool) {
            self.shared.peer_online.store(online, Ordering::Release);
            if !online {
                self.set_remote_active(false);
            }
        }

        pub fn set_remote_active(&self, active: bool) {
            self.shared.remote_active.store(active, Ordering::Release);
            if !active {
                if let Ok(mut r) = self.shared.rescue.lock() {
                    r.reset();
                }
            }
        }

        pub fn is_remote_active(&self) -> bool {
            self.shared.remote_active.load(Ordering::Acquire)
        }

        pub fn update_topology(&self, topology: DesktopTopology) {
            let (lx1, ly1, lx2, ly2) = DesktopTopology::bounding_box(&topology.local_monitors);
            self.shared.park_x.store((lx1 + lx2) / 2, Ordering::Relaxed);
            self.shared.park_y.store((ly1 + ly2) / 2, Ordering::Relaxed);
            if let Ok(mut guard) = self.shared.topology.write() {
                *guard = topology;
            }
        }

        pub fn update_device_filter(&self, filter: DeviceFilter) {
            if let Ok(mut guard) = self.shared.filter.write() {
                *guard = filter;
            }
        }
    }

    impl Drop for PeerHookController {
        fn drop(&mut self) {
            self.shared.remote_active.store(false, Ordering::SeqCst);
            self.shared.peer_online.store(false, Ordering::SeqCst);
            unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
        }
    }

    /// Opens the native Windows multi-file picker dialog (`GetOpenFileNameW`).
    pub fn pick_files_dialog() -> Vec<PathBuf> {
        let mut buf = vec![0u16; 32768];
        let filter: Vec<u16> = "All Files (*.*)\0*.*\0\0".encode_utf16().collect();
        let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.Flags = OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;

        let ok: BOOL = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok == 0 {
            return Vec::new();
        }

        // Parse double-null-terminated multi-select result
        let mut parts: Vec<String> = Vec::new();
        let mut start = 0;
        for (i, &c) in buf.iter().enumerate() {
            if c == 0 {
                if i == start {
                    break;
                }
                parts.push(String::from_utf16_lossy(&buf[start..i]));
                start = i + 1;
            }
        }

        match parts.len() {
            0 => Vec::new(),
            1 => vec![PathBuf::from(&parts[0])],
            _ => {
                let dir = PathBuf::from(&parts[0]);
                parts[1..].iter().map(|name| dir.join(name)).collect()
            }
        }
    }

    /// Opens a directory in Windows Explorer (`ShellExecuteW`).
    pub fn open_folder_in_explorer(dir: &Path) {
        let _ = std::fs::create_dir_all(dir);
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let path_w: Vec<u16> = dir
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
pub fn pick_files_dialog() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn open_folder_in_explorer(_dir: &Path) {}
