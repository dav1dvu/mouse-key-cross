#[cfg(windows)]
mod imp {
    use std::collections::HashSet;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::mpsc::SyncSender;
    use std::sync::{Mutex, OnceLock};

    use anyhow::{bail, Result};
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThreadId, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
        HIGH_PRIORITY_CLASS,
    };
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
        PostThreadMessageW, SetCursorPos, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
        LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYUP,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYUP, WM_XBUTTONDOWN,
        WM_XBUTTONUP,
    };

    use crate::protocol::{Edge, MouseButton, KEY_FLAG_EXTENDED, KEY_FLAG_UP};
    use crate::state::{RescueHotkeyTracker, ScreenRect};

    /// Raw input event captured by Win32 low-level hooks on Host (Lap A).
    #[derive(Debug, Clone, Copy)]
    pub enum HookEvent {
        EnterRemote { pos_ratio: u16 },
        EmergencyReturn,
        MouseMove { dx: i32, dy: i32 },
        MouseButton { button: MouseButton, down: bool },
        MouseWheel { delta: i32, horizontal: bool },
        KeyEvent { vk: u16, scan: u16, flags: u8 },
    }

    struct HookShared {
        tx: SyncSender<HookEvent>,
        remote_active: AtomicBool,
        peer_online: AtomicBool,
        park_x: AtomicI32,
        park_y: AtomicI32,
        edge: Edge,
        screen: ScreenRect,
        rescue: Mutex<RescueHotkeyTracker>,
    }

    static HOOK_SHARED: OnceLock<HookShared> = OnceLock::new();
    static SHUTDOWN_FLAG: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> BOOL {
        SHUTDOWN_FLAG.store(true, Ordering::SeqCst);
        // Give the main loop up to 250ms to send LeaveScreen & release keys cleanly.
        std::thread::sleep(std::time::Duration::from_millis(120));
        0
    }

    /// Registers a Win32 console close / Ctrl+C handler so closing the CMD window
    /// triggers graceful cleanup (e.g. notifying Lap A to immediately reclaim cursor).
    pub fn install_shutdown_handler() {
        SHUTDOWN_FLAG.store(false, Ordering::SeqCst);
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
        }
    }

    pub fn is_shutting_down() -> bool {
        SHUTDOWN_FLAG.load(Ordering::Acquire)
    }

    /// Configures Per-Monitor DPI v2 and Above-Normal priority WITHOUT calling `timeBeginPeriod(1)`,
    /// so event-driven blocking threads achieve <0.1ms wakeups at ~0% idle CPU.
    pub fn init_low_cpu_dpi_and_priority() {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        }
    }

    /// Guard that restores Windows multimedia timer resolution on Drop.
    pub struct HighPerfGuard;

    impl HighPerfGuard {
        pub fn enable() -> Self {
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
                let _ = timeBeginPeriod(1);
            }
            Self
        }
    }

    impl Drop for HighPerfGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }

    pub fn get_virtual_screen() -> ScreenRect {
        unsafe {
            ScreenRect {
                left: GetSystemMetrics(SM_XVIRTUALSCREEN),
                top: GetSystemMetrics(SM_YVIRTUALSCREEN),
                width: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                height: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
            }
        }
    }

    pub fn get_cursor_pos() -> (i32, i32) {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        (pt.x, pt.y)
    }

    pub fn set_cursor_pos(x: i32, y: i32) {
        unsafe {
            let _ = SetCursorPos(x, y);
        }
    }

    /// Updates whether Lap B is currently reachable (prevents entering Remote mode when Lap B is offline).
    pub fn set_peer_online(online: bool) {
        if let Some(shared) = HOOK_SHARED.get() {
            shared.peer_online.store(online, Ordering::Release);
            if !online && shared.remote_active.swap(false, Ordering::AcqRel) {
                if let Ok(mut guard) = shared.rescue.lock() {
                    guard.reset();
                }
            }
        }
    }

    /// Switches hook swallowing state between Local (Lap A) and Remote (Lap B).
    pub fn set_remote_active(active: bool) {
        if let Some(shared) = HOOK_SHARED.get() {
            if active {
                let (cx, cy) = shared.screen.center();
                shared.park_x.store(cx, Ordering::Release);
                shared.park_y.store(cy, Ordering::Release);
                shared.remote_active.store(true, Ordering::Release);
                set_cursor_pos(cx, cy);
            } else {
                shared.remote_active.store(false, Ordering::Release);
                if let Ok(mut guard) = shared.rescue.lock() {
                    guard.reset();
                }
            }
        }
    }

    pub fn is_remote_active() -> bool {
        HOOK_SHARED
            .get()
            .map(|s| s.remote_active.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    /// Runs the blocking Win32 hook message loop on the current thread.
    pub fn run_host_hooks<F>(edge: Edge, tx: SyncSender<HookEvent>, on_ready: F) -> Result<()>
    where
        F: FnOnce(u32),
    {
        let screen = get_virtual_screen();
        let (cx, cy) = screen.center();
        let _ = HOOK_SHARED.set(HookShared {
            tx,
            remote_active: AtomicBool::new(false),
            peer_online: AtomicBool::new(true),
            park_x: AtomicI32::new(cx),
            park_y: AtomicI32::new(cy),
            edge,
            screen,
            rescue: Mutex::new(RescueHotkeyTracker::new()),
        });

        unsafe {
            let hmod = GetModuleHandleW(std::ptr::null());
            let mouse_hook: HHOOK =
                SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0);
            if mouse_hook.is_null() {
                bail!("SetWindowsHookExW(WH_MOUSE_LL) failed");
            }

            let kb_hook: HHOOK =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hmod, 0);
            if kb_hook.is_null() {
                UnhookWindowsHookEx(mouse_hook);
                bail!("SetWindowsHookExW(WH_KEYBOARD_LL) failed");
            }

            let tid = GetCurrentThreadId();
            on_ready(tid);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            UnhookWindowsHookEx(kb_hook);
            UnhookWindowsHookEx(mouse_hook);
        }

        Ok(())
    }

    pub fn stop_hook_thread(thread_id: u32) {
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_QUIT, 0, 0);
        }
    }

    unsafe extern "system" fn low_level_mouse_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let Some(shared) = HOOK_SHARED.get() else {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        };

        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        if (info.flags & LLMHF_INJECTED) != 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let msg = wparam as u32;
        if !shared.remote_active.load(Ordering::Acquire) {
            if msg == WM_MOUSEMOVE && shared.peer_online.load(Ordering::Acquire) {
                if let Some(pos_ratio) =
                    shared.screen.check_edge_hit(shared.edge, info.pt.x, info.pt.y)
                {
                    let (cx, cy) = shared.screen.center();
                    shared.park_x.store(cx, Ordering::Release);
                    shared.park_y.store(cy, Ordering::Release);
                    shared.remote_active.store(true, Ordering::Release);
                    set_cursor_pos(cx, cy);
                    let _ = shared.tx.try_send(HookEvent::EnterRemote { pos_ratio });
                    return 1;
                }
            }
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        // Remote mode active: swallow mouse input and forward to Lap B.
        match msg {
            WM_MOUSEMOVE => {
                let px = shared.park_x.load(Ordering::Acquire);
                let py = shared.park_y.load(Ordering::Acquire);
                let dx = info.pt.x - px;
                let dy = info.pt.y - py;
                if dx != 0 || dy != 0 {
                    let _ = shared.tx.try_send(HookEvent::MouseMove { dx, dy });
                }
                return 1;
            }
            WM_LBUTTONDOWN => {
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button: MouseButton::Left,
                    down: true,
                });
                return 1;
            }
            WM_LBUTTONUP => {
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button: MouseButton::Left,
                    down: false,
                });
                return 1;
            }
            WM_RBUTTONDOWN => {
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button: MouseButton::Right,
                    down: true,
                });
                return 1;
            }
            WM_RBUTTONUP => {
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button: MouseButton::Right,
                    down: false,
                });
                return 1;
            }
            WM_MBUTTONDOWN => {
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button: MouseButton::Middle,
                    down: true,
                });
                return 1;
            }
            WM_MBUTTONUP => {
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button: MouseButton::Middle,
                    down: false,
                });
                return 1;
            }
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let xbtn = (info.mouseData >> 16) as u16;
                let button = if xbtn == 1 {
                    MouseButton::X1
                } else {
                    MouseButton::X2
                };
                let _ = shared.tx.try_send(HookEvent::MouseButton {
                    button,
                    down: msg == WM_XBUTTONDOWN,
                });
                return 1;
            }
            WM_MOUSEWHEEL => {
                let delta = ((info.mouseData >> 16) as i16) as i32;
                let _ = shared.tx.try_send(HookEvent::MouseWheel {
                    delta,
                    horizontal: false,
                });
                return 1;
            }
            WM_MOUSEHWHEEL => {
                let delta = ((info.mouseData >> 16) as i16) as i32;
                let _ = shared.tx.try_send(HookEvent::MouseWheel {
                    delta,
                    horizontal: true,
                });
                return 1;
            }
            _ => CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam),
        }
    }

    unsafe extern "system" fn low_level_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let Some(shared) = HOOK_SHARED.get() else {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        };

        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        if (info.flags & LLKHF_INJECTED) != 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let msg = wparam as u32;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let vk = info.vkCode as u16;

        // Always update our own modifier tracker (never rely on GetAsyncKeyState while swallowing!).
        let triggered_rescue = shared
            .rescue
            .lock()
            .map(|mut tracker| tracker.on_key(vk, is_up))
            .unwrap_or(false);

        if triggered_rescue && shared.remote_active.swap(false, Ordering::AcqRel) {
            if let Ok(mut tracker) = shared.rescue.lock() {
                tracker.reset();
            }
            let _ = shared.tx.try_send(HookEvent::EmergencyReturn);
            return 1;
        }

        if !shared.remote_active.load(Ordering::Acquire) {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let mut flags = 0u8;
        if is_up {
            flags |= KEY_FLAG_UP;
        }
        if (info.flags & LLKHF_EXTENDED) != 0 {
            flags |= KEY_FLAG_EXTENDED;
        }

        let _ = shared.tx.try_send(HookEvent::KeyEvent {
            vk,
            scan: info.scanCode as u16,
            flags,
        });

        1
    }

    /// Client-side Win32 input injector with held-key/button tracking for stuck-key prevention.
    pub struct InputInjector {
        held_keys: HashSet<(u16, u16, bool)>,
        held_buttons: HashSet<u8>,
    }

    impl InputInjector {
        pub fn new() -> Self {
            Self {
                held_keys: HashSet::new(),
                held_buttons: HashSet::new(),
            }
        }

        pub fn move_mouse_relative(&self, dx: i32, dy: i32) {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe {
                SendInput(1, &input, size_of::<INPUT>() as i32);
            }
        }

        pub fn mouse_button(&mut self, button: MouseButton, down: bool) {
            let (flags, data) = match (button, down) {
                (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (MouseButton::X1, true) => (MOUSEEVENTF_XDOWN, 1),
                (MouseButton::X1, false) => (MOUSEEVENTF_XUP, 1),
                (MouseButton::X2, true) => (MOUSEEVENTF_XDOWN, 2),
                (MouseButton::X2, false) => (MOUSEEVENTF_XUP, 2),
            };

            if down {
                self.held_buttons.insert(button as u8);
            } else {
                self.held_buttons.remove(&(button as u8));
            }

            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: data,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe {
                SendInput(1, &input, size_of::<INPUT>() as i32);
            }
        }

        pub fn mouse_wheel(&self, delta: i32, horizontal: bool) {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: delta as u32,
                        dwFlags: if horizontal {
                            MOUSEEVENTF_HWHEEL
                        } else {
                            MOUSEEVENTF_WHEEL
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe {
                SendInput(1, &input, size_of::<INPUT>() as i32);
            }
        }

        pub fn key_event(&mut self, vk: u16, scan: u16, flags: u8) {
            let is_up = (flags & KEY_FLAG_UP) != 0;
            let is_ext = (flags & KEY_FLAG_EXTENDED) != 0;

            let mut dw_flags = 0u32;
            if is_up {
                dw_flags |= KEYEVENTF_KEYUP;
                self.held_keys.remove(&(vk, scan, is_ext));
            } else {
                self.held_keys.insert((vk, scan, is_ext));
            }
            if is_ext {
                dw_flags |= KEYEVENTF_EXTENDEDKEY;
            }

            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: scan,
                        dwFlags: dw_flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe {
                SendInput(1, &input, size_of::<INPUT>() as i32);
            }
        }

        pub fn has_held_inputs(&self) -> bool {
            !self.held_keys.is_empty() || !self.held_buttons.is_empty()
        }

        /// Releases every currently held key and mouse button (anti-stuck-key failsafe).
        pub fn release_all(&mut self) {
            let keys: Vec<(u16, u16, bool)> = self.held_keys.drain().collect();
            for (vk, scan, is_ext) in keys {
                let mut flags = KEY_FLAG_UP;
                if is_ext {
                    flags |= KEY_FLAG_EXTENDED;
                }
                self.key_event(vk, scan, flags);
            }
            let buttons: Vec<u8> = self.held_buttons.drain().collect();
            for b in buttons {
                if let Ok(btn) = MouseButton::from_u8(b) {
                    self.mouse_button(btn, false);
                }
            }
        }
    }

    impl Default for InputInjector {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(windows)]
pub use imp::*;
