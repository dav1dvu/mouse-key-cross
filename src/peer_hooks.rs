use std::path::{Path, PathBuf};

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::HashSet;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, Ordering};
    use std::sync::mpsc::{SyncSender, TrySendError};
    use std::sync::{Arc, Mutex, OnceLock, RwLock};
    use std::time::Instant;

    use anyhow::{bail, Result};
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
        RIDEV_INPUTSINK, RIDEV_REMOVE, RID_HEADER, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetMessageW, PostMessageW, PostThreadMessageW, RegisterClassW, SetCursorPos,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, HWND_MESSAGE,
        KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
        SW_SHOWNORMAL, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_INPUT, WM_KEYUP, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
        WNDCLASSW,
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
        /// Coalesced notification that lock-free `pending_dx`/`pending_dy` has non-zero mouse delta.
        MouseMovePending,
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

    /// If the engine thread hasn't updated its heartbeat within this window, the hook
    /// automatically disarms `remote_active` so the local laptop can NEVER be locked out.
    const HOOK_ENGINE_WATCHDOG_MS: u64 = 1500;
    const WM_SYNC_RAW_INPUT: u32 = WM_APP + 10;

    struct PeerHookShared {
        tx: SyncSender<PeerHookEvent>,
        remote_active: AtomicBool,
        peer_online: AtomicBool,
        has_mouse_filter: AtomicBool,
        has_keyboard_filter: AtomicBool,
        park_x: AtomicI32,
        park_y: AtomicI32,
        bound_left: AtomicI32,
        bound_top: AtomicI32,
        bound_right: AtomicI32,
        bound_bottom: AtomicI32,
        pending_dx: AtomicI32,
        pending_dy: AtomicI32,
        move_notified: AtomicBool,
        raw_hwnd: AtomicIsize,
        last_mouse_handle: AtomicU64,
        last_keyboard_handle: AtomicU64,
        started_at: Instant,
        engine_heartbeat_ms: AtomicU64,
        topology: RwLock<DesktopTopology>,
        filter: RwLock<DeviceFilter>,
        rescue: Mutex<RescueHotkeyTracker>,
    }

    impl PeerHookShared {
        #[inline]
        fn elapsed_ms(&self) -> u64 {
            self.started_at.elapsed().as_millis() as u64
        }

        #[inline]
        fn is_engine_alive(&self) -> bool {
            let now = self.elapsed_ms();
            let last = self.engine_heartbeat_ms.load(Ordering::Relaxed);
            now.saturating_sub(last) <= HOOK_ENGINE_WATCHDOG_MS
        }

        #[inline]
        fn near_outer_edge(&self, x: i32, y: i32) -> bool {
            const MARGIN: i32 = 4;
            x <= self.bound_left.load(Ordering::Relaxed) + MARGIN
                || x >= self.bound_right.load(Ordering::Relaxed) - MARGIN
                || y <= self.bound_top.load(Ordering::Relaxed) + MARGIN
                || y >= self.bound_bottom.load(Ordering::Relaxed) - MARGIN
        }

        #[inline]
        fn disarm_remote(&self) {
            self.remote_active.store(false, Ordering::Release);
            self.pending_dx.store(0, Ordering::Relaxed);
            self.pending_dy.store(0, Ordering::Relaxed);
            self.move_notified.store(false, Ordering::Release);
            if let Ok(mut r) = self.rescue.lock() {
                r.reset();
            }
        }
    }

    static PEER_HOOK_SHARED: OnceLock<Arc<PeerHookShared>> = OnceLock::new();

    unsafe fn sync_raw_input_registration(hwnd: HWND, need_mouse: bool, need_keyboard: bool) {
        if hwnd.is_null() {
            return;
        }
        let rids = [
            RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02, // Generic Desktop: Mouse
                dwFlags: if need_mouse { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
                hwndTarget: if need_mouse { hwnd } else { null_mut() },
            },
            RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x06, // Generic Desktop: Keyboard
                dwFlags: if need_keyboard { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
                hwndTarget: if need_keyboard { hwnd } else { null_mut() },
            },
        ];
        let _ = RegisterRawInputDevices(
            rids.as_ptr(),
            rids.len() as u32,
            size_of::<RAWINPUTDEVICE>() as u32,
        );
    }

    unsafe extern "system" fn raw_input_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SYNC_RAW_INPUT {
            if let Some(shared) = PEER_HOOK_SHARED.get() {
                let need_mouse = shared.has_mouse_filter.load(Ordering::Acquire);
                let need_kb = shared.has_keyboard_filter.load(Ordering::Acquire);
                sync_raw_input_registration(hwnd, need_mouse, need_kb);
            }
            return 0;
        }
        if msg == WM_INPUT {
            if let Some(shared) = PEER_HOOK_SHARED.get() {
                // Zero-cost fast path: skip GetRawInputData completely when idle or when all devices are shared.
                if !shared.peer_online.load(Ordering::Relaxed)
                    || (!shared.has_mouse_filter.load(Ordering::Relaxed)
                        && !shared.has_keyboard_filter.load(Ordering::Relaxed))
                {
                    return 0;
                }
                let mut header: RAWINPUTHEADER = std::mem::zeroed();
                let mut size = size_of::<RAWINPUTHEADER>() as u32;
                let got = GetRawInputData(
                    lparam as HRAWINPUT,
                    RID_HEADER,
                    &mut header as *mut _ as *mut _,
                    &mut size,
                    size_of::<RAWINPUTHEADER>() as u32,
                );
                if got != u32::MAX {
                    let h = header.hDevice as usize as u64;
                    if h != 0 {
                        if header.dwType == RIM_TYPEMOUSE {
                            shared.last_mouse_handle.store(h, Ordering::Relaxed);
                        } else if header.dwType == RIM_TYPEKEYBOARD {
                            shared.last_keyboard_handle.store(h, Ordering::Relaxed);
                        }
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
                let remote = shared.remote_active.load(Ordering::Acquire);
                let peer_online = shared.peer_online.load(Ordering::Acquire);

                // Ultra-fast idle path: zero locks, zero work when disconnected.
                if !remote && !peer_online {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                let info = &*(l_param as *const MSLLHOOKSTRUCT);
                if (info.flags & LLMHF_INJECTED) != 0 {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                // Engine watchdog: if engine hung or died, NEVER trap the user's mouse!
                if remote && !shared.is_engine_alive() {
                    shared.disarm_remote();
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                // Check per-device filter only when a custom mouse filter is configured.
                if shared.has_mouse_filter.load(Ordering::Relaxed) {
                    let cur_mouse = shared.last_mouse_handle.load(Ordering::Relaxed);
                    let allowed = shared
                        .filter
                        .read()
                        .map(|f| f.mouse_allowed(cur_mouse))
                        .unwrap_or(true);
                    if !allowed {
                        return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                    }
                }

                let msg = w_param as u32;

                if !remote {
                    // Lock-free fast reject: 99.5% of local mouse moves are inside the screen interior
                    // and never touch the topology RwLock!
                    if msg == WM_MOUSEMOVE
                        && peer_online
                        && shared.near_outer_edge(info.pt.x, info.pt.y)
                        && shared.is_engine_alive()
                    {
                        let cross = shared
                            .topology
                            .read()
                            .ok()
                            .and_then(|topo| topo.check_exit_to_peer(info.pt.x, info.pt.y));

                        if let Some(c) = cross {
                            shared.pending_dx.store(0, Ordering::Relaxed);
                            shared.pending_dy.store(0, Ordering::Relaxed);
                            shared.move_notified.store(false, Ordering::Release);
                            let ev = PeerHookEvent::EnterRemote {
                                edge: c.exit_edge,
                                pos_ratio: c.pos_ratio,
                                target_x: c.target_x,
                                target_y: c.target_y,
                            };
                            if shared.tx.try_send(ev).is_ok() {
                                shared.remote_active.store(true, Ordering::Release);
                                if let Ok(mut r) = shared.rescue.lock() {
                                    r.reset();
                                }
                                let (px, py) = (
                                    shared.park_x.load(Ordering::Relaxed),
                                    shared.park_y.load(Ordering::Relaxed),
                                );
                                SetCursorPos(px, py);
                                return 1;
                            }
                        }
                    }
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                let send_or_disarm = |ev: PeerHookEvent| -> LRESULT {
                    match shared.tx.try_send(ev) {
                        Ok(()) | Err(TrySendError::Full(_)) => 1,
                        Err(TrySendError::Disconnected(_)) => {
                            shared.disarm_remote();
                            CallNextHookEx(null_mut(), n_code, w_param, l_param)
                        }
                    }
                };

                match msg {
                    WM_MOUSEMOVE => {
                        let px = shared.park_x.load(Ordering::Relaxed);
                        let py = shared.park_y.load(Ordering::Relaxed);
                        let dx = info.pt.x - px;
                        let dy = info.pt.y - py;
                        if dx != 0 || dy != 0 {
                            // Lock-free coalescing: accumulate deltas atomically and only wake mkc-hook-tx
                            // once per batch instead of 1,000+ kernel wakeups/sec on high-Hz mice!
                            shared.pending_dx.fetch_add(dx, Ordering::Relaxed);
                            shared.pending_dy.fetch_add(dy, Ordering::Relaxed);
                            if !shared.move_notified.swap(true, Ordering::AcqRel) {
                                return send_or_disarm(PeerHookEvent::MouseMovePending);
                            }
                        }
                        return 1;
                    }
                    WM_LBUTTONDOWN => {
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: MouseButton::Left,
                            down: true,
                        });
                    }
                    WM_LBUTTONUP => {
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: MouseButton::Left,
                            down: false,
                        });
                    }
                    WM_RBUTTONDOWN => {
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: MouseButton::Right,
                            down: true,
                        });
                    }
                    WM_RBUTTONUP => {
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: MouseButton::Right,
                            down: false,
                        });
                    }
                    WM_MBUTTONDOWN => {
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: MouseButton::Middle,
                            down: true,
                        });
                    }
                    WM_MBUTTONUP => {
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: MouseButton::Middle,
                            down: false,
                        });
                    }
                    WM_XBUTTONDOWN | WM_XBUTTONUP => {
                        let xbutton = ((info.mouseData >> 16) & 0xFFFF) as u16;
                        let btn = if xbutton == 1 {
                            MouseButton::X1
                        } else {
                            MouseButton::X2
                        };
                        return send_or_disarm(PeerHookEvent::MouseButton {
                            button: btn,
                            down: msg == WM_XBUTTONDOWN,
                        });
                    }
                    WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                        let delta = ((info.mouseData >> 16) as i16) as i32;
                        return send_or_disarm(PeerHookEvent::MouseWheel {
                            delta,
                            horizontal: msg == WM_MOUSEHWHEEL,
                        });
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
                // Ultra-fast path: when not in remote mode, pass keys straight through with zero locks.
                if !shared.remote_active.load(Ordering::Acquire) {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                let info = &*(l_param as *const KBDLLHOOKSTRUCT);
                if (info.flags & LLKHF_INJECTED) != 0 {
                    return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                }

                // Engine watchdog: if engine hung or died, NEVER trap the user's keyboard!
                if !shared.is_engine_alive() {
                    shared.disarm_remote();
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

                if rescue_hit {
                    shared.disarm_remote();
                    let _ = shared.tx.try_send(PeerHookEvent::EmergencyReturn);
                    return 1;
                }

                // Check per-device keyboard filter only when configured.
                if shared.has_keyboard_filter.load(Ordering::Relaxed) {
                    let cur_kb = shared.last_keyboard_handle.load(Ordering::Relaxed);
                    let allowed = shared
                        .filter
                        .read()
                        .map(|f| f.keyboard_allowed(cur_kb))
                        .unwrap_or(true);
                    if !allowed {
                        return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                    }
                }

                let mut flags = 0u8;
                if is_up {
                    flags |= KEY_FLAG_UP;
                }
                if (info.flags & LLKHF_EXTENDED) != 0 {
                    flags |= KEY_FLAG_EXTENDED;
                }

                match shared.tx.try_send(PeerHookEvent::KeyEvent {
                    vk,
                    scan: info.scanCode as u16,
                    flags,
                }) {
                    Ok(()) | Err(TrySendError::Full(_)) => return 1,
                    Err(TrySendError::Disconnected(_)) => {
                        shared.disarm_remote();
                        return CallNextHookEx(null_mut(), n_code, w_param, l_param);
                    }
                }
            }
        }
        CallNextHookEx(null_mut(), n_code, w_param, l_param)
    }

    /// Lightweight cloneable handle to control hook state from multiple threads without mutexes.
    #[derive(Clone)]
    pub struct PeerHookHandle {
        shared: Arc<PeerHookShared>,
    }

    impl PeerHookHandle {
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

        pub fn heartbeat(&self) {
            let now = self.shared.elapsed_ms();
            self.shared
                .engine_heartbeat_ms
                .store(now, Ordering::Relaxed);
        }

        pub fn check_exit_to_peer(&self, x: i32, y: i32) -> Option<crate::topology::CrossingResult> {
            self.shared
                .topology
                .read()
                .ok()
                .and_then(|topo| topo.check_exit_to_peer(x, y))
        }

        /// Atomically drains coalesced `(dx, dy)` accumulated by `peer_mouse_proc` without locks.
        #[inline]
        pub fn take_pending_mouse_move(&self) -> (i32, i32) {
            let dx1 = self.shared.pending_dx.swap(0, Ordering::AcqRel);
            let dy1 = self.shared.pending_dy.swap(0, Ordering::AcqRel);
            self.shared.move_notified.store(false, Ordering::Release);
            let dx2 = self.shared.pending_dx.swap(0, Ordering::AcqRel);
            let dy2 = self.shared.pending_dy.swap(0, Ordering::AcqRel);
            (dx1 + dx2, dy1 + dy2)
        }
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
            let has_mouse_filter = filter.allowed_mice.is_some();
            let has_keyboard_filter = filter.allowed_keyboards.is_some();

            let shared = Arc::new(PeerHookShared {
                tx,
                remote_active: AtomicBool::new(false),
                peer_online: AtomicBool::new(false),
                has_mouse_filter: AtomicBool::new(has_mouse_filter),
                has_keyboard_filter: AtomicBool::new(has_keyboard_filter),
                park_x: AtomicI32::new(park_x),
                park_y: AtomicI32::new(park_y),
                bound_left: AtomicI32::new(lx1),
                bound_top: AtomicI32::new(ly1),
                bound_right: AtomicI32::new(lx2),
                bound_bottom: AtomicI32::new(ly2),
                pending_dx: AtomicI32::new(0),
                pending_dy: AtomicI32::new(0),
                move_notified: AtomicBool::new(false),
                raw_hwnd: AtomicIsize::new(0),
                last_mouse_handle: AtomicU64::new(0),
                last_keyboard_handle: AtomicU64::new(0),
                started_at: Instant::now(),
                engine_heartbeat_ms: AtomicU64::new(0),
                topology: RwLock::new(topology),
                filter: RwLock::new(filter),
                rescue: Mutex::new(RescueHotkeyTracker::new()),
            });

            if PEER_HOOK_SHARED.set(Arc::clone(&shared)).is_err() {
                bail!("peer hooks already initialized in this process");
            }

            let shared_thread = Arc::clone(&shared);
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32>>();
            std::thread::Builder::new()
                .name("mkc-peer-hooks".to_string())
                .spawn(move || unsafe {
                    let tid = GetCurrentThreadId();
                    let hmod = GetModuleHandleW(null());

                    // Hidden message-only window for lazy Raw Input device identification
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
                        shared_thread
                            .raw_hwnd
                            .store(raw_hwnd as isize, Ordering::Release);
                        // Only register RIDEV_INPUTSINK when a per-device filter is actually active!
                        // When sharing all devices (default), Windows sends 0 WM_INPUT messages/sec.
                        let need_mouse = shared_thread.has_mouse_filter.load(Ordering::Acquire);
                        let need_kb = shared_thread.has_keyboard_filter.load(Ordering::Acquire);
                        if need_mouse || need_kb {
                            sync_raw_input_registration(raw_hwnd, need_mouse, need_kb);
                        }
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

        pub fn handle(&self) -> PeerHookHandle {
            PeerHookHandle {
                shared: Arc::clone(&self.shared),
            }
        }

        pub fn heartbeat(&self) {
            let now = self.shared.elapsed_ms();
            self.shared
                .engine_heartbeat_ms
                .store(now, Ordering::Relaxed);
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
            self.shared.bound_left.store(lx1, Ordering::Relaxed);
            self.shared.bound_top.store(ly1, Ordering::Relaxed);
            self.shared.bound_right.store(lx2, Ordering::Relaxed);
            self.shared.bound_bottom.store(ly2, Ordering::Relaxed);
            if let Ok(mut guard) = self.shared.topology.write() {
                *guard = topology;
            }
        }

        pub fn update_device_filter(&self, filter: DeviceFilter) {
            self.shared
                .has_mouse_filter
                .store(filter.allowed_mice.is_some(), Ordering::Release);
            self.shared
                .has_keyboard_filter
                .store(filter.allowed_keyboards.is_some(), Ordering::Release);
            if let Ok(mut guard) = self.shared.filter.write() {
                *guard = filter;
            }
            let hwnd = self.shared.raw_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd as HWND, WM_SYNC_RAW_INPUT, 0, 0);
                }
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
