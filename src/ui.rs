use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Sense, Stroke, Vec2};

use crate::audio::AudioRouteMode;
use crate::config::{set_windows_autostart, AppConfig, Language};
use crate::engine::{
    ConnectionStatus, EngineCommand, EngineHandle, MachineRole, SharedRuntimeState,
};
use crate::i18n::Strings;
use crate::peer_hooks::{open_folder_in_explorer, pick_files_dialog};
use crate::protocol::Edge;
use crate::topology::DesktopTopology;
use crate::tray::{SystemTray, TrayCommand};

// Minimalist Warm Monochrome + Spot Pastel Palette
const BG_CANVAS: Color32 = Color32::from_rgb(247, 246, 243); // #F7F6F3
const BG_CARD: Color32 = Color32::from_rgb(255, 255, 255); // #FFFFFF
const BORDER_LIGHT: Color32 = Color32::from_rgb(234, 234, 234); // #EAEAEA
const TEXT_PRIMARY: Color32 = Color32::from_rgb(17, 17, 17); // #111111
const TEXT_SECONDARY: Color32 = Color32::from_rgb(120, 119, 116); // #787774
const BTN_DARK: Color32 = Color32::from_rgb(17, 17, 17); // #111111
const BTN_DARK_HOVER: Color32 = Color32::from_rgb(51, 51, 51); // #333333

const PASTEL_GREEN_BG: Color32 = Color32::from_rgb(237, 243, 236); // #EDF3EC
const PASTEL_GREEN_FG: Color32 = Color32::from_rgb(52, 101, 56); // #346538
const PASTEL_YELLOW_BG: Color32 = Color32::from_rgb(251, 243, 219); // #FBF3DB
const PASTEL_YELLOW_FG: Color32 = Color32::from_rgb(149, 100, 0); // #956400
const PASTEL_RED_BG: Color32 = Color32::from_rgb(253, 235, 236); // #FDEBEC
const PASTEL_RED_FG: Color32 = Color32::from_rgb(159, 47, 45); // #9F2F2D
const PASTEL_BLUE_BG: Color32 = Color32::from_rgb(225, 243, 254); // #E1F3FE
const PASTEL_BLUE_FG: Color32 = Color32::from_rgb(31, 108, 159); // #1F6C9F

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Displays,
    Devices,
    Transfer,
}

pub fn run_gui(autostart_mode: bool) -> Result<()> {
    let config = AppConfig::load();
    let engine = EngineHandle::start(&config, autostart_mode)?;

    let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
    let tray = Arc::new(SystemTray::spawn(tray_tx)?);
    let exiting = Arc::new(AtomicBool::new(false));
    let visible = Arc::new(AtomicBool::new(!autostart_mode));
    let main_hwnd = Arc::new(AtomicIsize::new(0));
    let ui_epoch = Instant::now();
    let pending_repaint_deadline_ms = Arc::new(AtomicU64::new(0));
    let manual_ip_shared = Arc::new(Mutex::new(config.manual_peer_ip.clone()));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MouseKeyCross")
            .with_inner_size([840.0, 580.0])
            .with_min_inner_size([720.0, 500.0])
            .with_visible(!autostart_mode),
        ..Default::default()
    };

    eframe::run_native(
        "MouseKeyCross",
        options,
        Box::new(move |cc| {
            apply_minimalist_theme(&cc.egui_ctx);

            // Capture our own Win32 HWND so the tray thread can unhide/focus us even when winit is asleep.
            let hwnd_val = find_own_window_hwnd("MouseKeyCross");
            main_hwnd.store(hwnd_val, Ordering::SeqCst);
            if hwnd_val != 0 {
                win32_allow_uipi_drag_drop(hwnd_val);
            }
            if autostart_mode && hwnd_val != 0 {
                win32_hide_window(hwnd_val);
            }

            // Spawn dedicated 0%-CPU blocking tray command dispatcher thread.
            // This runs even when the eframe window is hidden (Visible(false)), where update() is paused!
            let egui_ctx = cc.egui_ctx.clone();
            let engine_tx = engine.cmd_tx.clone();
            let tray_clone = Arc::clone(&tray);
            let exiting_clone = Arc::clone(&exiting);
            let visible_clone = Arc::clone(&visible);
            let hwnd_clone = Arc::clone(&main_hwnd);
            let manual_ip_clone = Arc::clone(&manual_ip_shared);

            let _ = std::thread::Builder::new()
                .name("mkc-tray-dispatch".to_string())
                .spawn(move || {
                    while let Ok(cmd) = tray_rx.recv() {
                        match cmd {
                            TrayCommand::ShowWindow => {
                                visible_clone.store(true, Ordering::SeqCst);
                                let h = ensure_hwnd(&hwnd_clone);
                                win32_show_and_focus(h);
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                                egui_ctx.request_repaint();
                            }
                            TrayCommand::PairNow => {
                                let manual_ip = manual_ip_clone
                                    .lock()
                                    .ok()
                                    .and_then(|s| s.trim().parse::<Ipv4Addr>().ok());
                                let _ = engine_tx.send(EngineCommand::StartPairing {
                                    timeout_secs: None,
                                    manual_ip,
                                });
                                visible_clone.store(true, Ordering::SeqCst);
                                let h = ensure_hwnd(&hwnd_clone);
                                win32_show_and_focus(h);
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                                egui_ctx.request_repaint();
                            }
                            TrayCommand::Disconnect => {
                                let _ = engine_tx.send(EngineCommand::Disconnect);
                                let h = ensure_hwnd(&hwnd_clone);
                                if visible_clone.load(Ordering::Acquire)
                                    && h != 0
                                    && win32_is_window_visible(h)
                                    && !win32_is_window_minimized(h)
                                {
                                    egui_ctx.request_repaint();
                                }
                            }
                            TrayCommand::Exit => {
                                exiting_clone.store(true, Ordering::SeqCst);
                                let _ = engine_tx.send(EngineCommand::Shutdown);
                                tray_clone.remove_icon();
                                std::thread::sleep(Duration::from_millis(80));
                                let h = ensure_hwnd(&hwnd_clone);
                                win32_close_window(h);
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                egui_ctx.request_repaint();
                                std::thread::sleep(Duration::from_millis(250));
                                std::process::exit(0);
                            }
                        }
                    }
                });

            // Workaround for upstream eframe/winit Windows bug (eframe run.rs `ControlFlow::Poll`):
            // When a scheduled `request_repaint_after` expires while the window is minimized to Taskbar
            // or hidden to Tray, eframe sets `ControlFlow::Poll` and calls `RedrawWindow(RDW_INTERNALPAINT)`,
            // which Windows drops for minimized/hidden windows — leaving Thread #0 spinning at 100% CPU forever.
            // Posting a single `WM_PAINT` lets winit run `update()`, return `EventResult::Wait`, and sleep at 0% CPU.
            let guard_exiting = Arc::clone(&exiting);
            let guard_hwnd = Arc::clone(&main_hwnd);
            let guard_deadline = Arc::clone(&pending_repaint_deadline_ms);
            let _ = std::thread::Builder::new()
                .name("mkc-ui-idle-guard".to_string())
                .spawn(move || {
                    let mut inactive_since: Option<Instant> = None;
                    let mut flushed_short = false;
                    let mut flushed_long = false;
                    while !guard_exiting.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(250));
                        let h = guard_hwnd.load(Ordering::Acquire);
                        if h == 0 {
                            continue;
                        }
                        let inactive =
                            win32_is_window_minimized(h) || !win32_is_window_visible(h);
                        if !inactive {
                            inactive_since = None;
                            flushed_short = false;
                            flushed_long = false;
                            continue;
                        }
                        let started = *inactive_since.get_or_insert_with(Instant::now);
                        let elapsed = started.elapsed();
                        let now_ms = ui_epoch.elapsed().as_millis() as u64;
                        let deadline = guard_deadline.load(Ordering::Acquire);

                        if deadline != 0 && now_ms >= deadline.saturating_add(50) {
                            win32_post_paint(h);
                        } else if !flushed_short && elapsed >= Duration::from_millis(250) {
                            flushed_short = true;
                            win32_post_paint(h);
                        } else if !flushed_long && elapsed >= Duration::from_millis(1200) {
                            flushed_long = true;
                            win32_post_paint(h);
                        }
                    }
                });

            Ok(Box::new(MouseKeyCrossApp::new(
                config,
                engine,
                tray,
                visible,
                exiting,
                main_hwnd,
                ui_epoch,
                pending_repaint_deadline_ms,
                manual_ip_shared,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI error: {e}"))?;

    Ok(())
}

#[cfg(windows)]
fn find_own_window_hwnd(title: &str) -> isize {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
        if hwnd.is_null() {
            return 0;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() {
            hwnd as isize
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
fn find_own_window_hwnd(_title: &str) -> isize {
    0
}

fn ensure_hwnd(slot: &AtomicIsize) -> isize {
    let cur = slot.load(Ordering::Acquire);
    if cur != 0 {
        return cur;
    }
    let found = find_own_window_hwnd("MouseKeyCross");
    if found != 0 {
        slot.store(found, Ordering::Release);
        win32_allow_uipi_drag_drop(found);
    }
    found
}

/// Allows drag-and-drop messages (`WM_DROPFILES`, `WM_COPYDATA`, `WM_COPYGLOBALDATA`) from
/// Medium-integrity Windows Explorer into our Elevated (Admin) window under Windows UIPI.
#[cfg(windows)]
fn win32_allow_uipi_drag_drop(hwnd: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, MSGFLT_ALLOW, WM_COPYDATA, WM_DROPFILES,
    };
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    if hwnd != 0 {
        unsafe {
            let h = hwnd as HWND;
            let _ = ChangeWindowMessageFilterEx(h, WM_DROPFILES, MSGFLT_ALLOW, std::ptr::null_mut());
            let _ = ChangeWindowMessageFilterEx(h, WM_COPYDATA, MSGFLT_ALLOW, std::ptr::null_mut());
            let _ = ChangeWindowMessageFilterEx(
                h,
                WM_COPYGLOBALDATA,
                MSGFLT_ALLOW,
                std::ptr::null_mut(),
            );
        }
    }
}

#[cfg(not(windows))]
fn win32_allow_uipi_drag_drop(_hwnd: isize) {}

#[cfg(windows)]
fn win32_show_and_focus(hwnd: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd as HWND, SW_SHOW);
            ShowWindow(hwnd as HWND, SW_RESTORE);
            SetForegroundWindow(hwnd as HWND);
        }
    }
}

#[cfg(not(windows))]
fn win32_show_and_focus(_hwnd: isize) {}

#[cfg(windows)]
fn win32_hide_window(hwnd: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd as HWND, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn win32_hide_window(_hwnd: isize) {}

#[cfg(windows)]
fn win32_is_window_visible(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    if hwnd != 0 {
        unsafe { IsWindowVisible(hwnd as HWND) != 0 }
    } else {
        false
    }
}

#[cfg(not(windows))]
fn win32_is_window_visible(_hwnd: isize) -> bool {
    true
}

#[cfg(windows)]
fn win32_is_window_minimized(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    if hwnd != 0 {
        unsafe { IsIconic(hwnd as HWND) != 0 }
    } else {
        false
    }
}

#[cfg(not(windows))]
fn win32_is_window_minimized(_hwnd: isize) -> bool {
    false
}

#[cfg(windows)]
fn win32_post_paint(hwnd: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_PAINT};
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_PAINT, 0, 0);
        }
    }
}

#[cfg(not(windows))]
fn win32_post_paint(_hwnd: isize) {}

#[cfg(windows)]
fn win32_close_window(hwnd: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
        }
    }
}

#[cfg(not(windows))]
fn win32_close_window(_hwnd: isize) {}

fn install_vietnamese_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    let proportional_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
    ];
    for path in proportional_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_ui".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "win_ui".to_owned());
            break;
        }
    }

    let mono_candidates = [
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_mono".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, "win_mono".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

fn apply_minimalist_theme(ctx: &egui::Context) {
    install_vietnamese_fonts(ctx);
    let mut visuals = egui::Visuals::light();
    visuals.window_fill = BG_CANVAS;
    visuals.panel_fill = BG_CANVAS;
    visuals.faint_bg_color = BG_CARD;
    visuals.extreme_bg_color = BG_CARD;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_shadow = egui::epaint::Shadow::NONE;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_LIGHT);
    visuals.widgets.noninteractive.rounding = Rounding::same(6.0);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_LIGHT);
    visuals.widgets.inactive.rounding = Rounding::same(5.0);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(242, 241, 238);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(200, 200, 198));
    visuals.widgets.hovered.rounding = Rounding::same(5.0);

    visuals.widgets.active.bg_fill = Color32::from_rgb(235, 234, 230);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.active.rounding = Rounding::same(5.0);

    visuals.selection.bg_fill = PASTEL_BLUE_BG;
    visuals.selection.stroke = Stroke::new(1.0_f32, PASTEL_BLUE_FG);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 7.0);
    ctx.set_style(style);
}

struct MouseKeyCrossApp {
    config: AppConfig,
    engine: EngineHandle,
    tray: Arc<SystemTray>,
    tab: Tab,
    visible: Arc<AtomicBool>,
    exiting: Arc<AtomicBool>,
    main_hwnd: Arc<AtomicIsize>,
    ui_epoch: Instant,
    pending_repaint_deadline_ms: Arc<AtomicU64>,
    manual_ip_shared: Arc<Mutex<String>>,
    drag_peer_raw: Option<(f32, f32)>,
    last_tooltip: String,
    ui_notice: String,
}

impl MouseKeyCrossApp {
    fn new(
        config: AppConfig,
        engine: EngineHandle,
        tray: Arc<SystemTray>,
        visible: Arc<AtomicBool>,
        exiting: Arc<AtomicBool>,
        main_hwnd: Arc<AtomicIsize>,
        ui_epoch: Instant,
        pending_repaint_deadline_ms: Arc<AtomicU64>,
        manual_ip_shared: Arc<Mutex<String>>,
    ) -> Self {
        Self {
            config,
            engine,
            tray,
            tab: Tab::Overview,
            visible,
            exiting,
            main_hwnd,
            ui_epoch,
            pending_repaint_deadline_ms,
            manual_ip_shared,
            drag_peer_raw: None,
            last_tooltip: String::new(),
            ui_notice: String::new(),
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        let h = ensure_hwnd(&self.main_hwnd);
        self.visible.store(false, Ordering::SeqCst);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        win32_hide_window(h);
    }

    fn save_config_silent(&mut self) {
        if let Ok(mut ip) = self.manual_ip_shared.lock() {
            *ip = self.config.manual_peer_ip.clone();
        }
        if let Ok(s) = self.engine.state.lock() {
            self.config.b_offset_from_a = Some(s.b_offset_from_a);
            self.config.peer_offset = s.topology.peer_offset;
            self.config.layout_updated_at_ms = s.layout_updated_at_ms;
        }
        let _ = self.config.save();
    }

    fn sync_tray_tooltip(&mut self, snap: &SharedRuntimeState) {
        let tip = match &snap.status {
            ConnectionStatus::Connected { peer_name, .. } => {
                if let Some(lat) = snap.latency {
                    format!(
                        "MouseKeyCross — Connected to {} ({:.1} ms)",
                        peer_name,
                        lat.p50_ms()
                    )
                } else {
                    format!("MouseKeyCross — Connected to {peer_name}")
                }
            }
            ConnectionStatus::Searching { .. } => "MouseKeyCross — Searching on Wi-Fi...".to_string(),
            ConnectionStatus::Idle => "MouseKeyCross — Standby (click to open/pair)".to_string(),
        };
        if tip != self.last_tooltip {
            self.last_tooltip = tip.clone();
            self.tray.set_tooltip(tip);
        }
    }
}

impl eframe::App for MouseKeyCrossApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let hwnd = ensure_hwnd(&self.main_hwnd);

        // Intercept window X button -> minimize to system tray instead of killing app
        if ctx.input(|i| i.viewport().close_requested()) && !self.exiting.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }

        // Snapshot runtime state
        let (mut snap, should_minimize) = self
            .engine
            .state
            .lock()
            .map(|mut s| {
                let min = s.minimize_to_tray_requested;
                s.minimize_to_tray_requested = false;
                (s.clone(), min)
            })
            .expect("runtime state lock");
        if should_minimize {
            self.hide_to_tray(ctx);
        }

        self.sync_tray_tooltip(&snap);

        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false))
            || (hwnd != 0 && win32_is_window_minimized(hwnd));
        if !self.visible.load(Ordering::Acquire) || is_minimized {
            self.pending_repaint_deadline_ms.store(0, Ordering::Release);
            ctx.clear_animations();
            // Ensure Windows actually hides the viewport (prevents a stray black OpenGL window on --autostart)
            if !self.visible.load(Ordering::Acquire) && hwnd != 0 && win32_is_window_visible(hwnd) {
                win32_hide_window(hwnd);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            // Zero-CPU idle when hidden or minimized: do NOT schedule repaint timers!
            if !is_minimized {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(BG_CANVAS))
                    .show(ctx, |_| {});
            }
            return;
        }

        let fast_refresh = matches!(snap.status, ConnectionStatus::Searching { .. })
            || snap.transfers.iter().any(|t| !t.completed && t.error.is_none());
        let refresh_ms: u64 = if fast_refresh { 150 } else { 1000 };
        let deadline_ms = (self.ui_epoch.elapsed().as_millis() as u64).saturating_add(refresh_ms);
        self.pending_repaint_deadline_ms
            .store(deadline_ms, Ordering::Release);
        // Repaint at 1 Hz when visible & idle (egui still repaints instantly on user mouse/keyboard interaction).
        ctx.request_repaint_after(Duration::from_millis(refresh_ms));

        // Global keyboard navigation (when not typing in a text input)
        if !ctx.wants_keyboard_input() {
            ctx.input(|i| {
                if i.key_pressed(egui::Key::Num1) {
                    self.tab = Tab::Overview;
                } else if i.key_pressed(egui::Key::Num2) {
                    self.tab = Tab::Displays;
                } else if i.key_pressed(egui::Key::Num3) {
                    self.tab = Tab::Devices;
                } else if i.key_pressed(egui::Key::Num4) {
                    self.tab = Tab::Transfer;
                } else if i.key_pressed(egui::Key::Escape) {
                    // Defer hide outside closure
                }
            });
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.hide_to_tray(ctx);
                return;
            }
        }

        // Handle drag-and-drop files anywhere on the window
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            let _ = self.engine.cmd_tx.send(EngineCommand::SendFiles(dropped));
            self.tab = Tab::Transfer;
        }

        let tr = Strings::new(self.config.language);

        // Top Header Bar
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::none()
                    .fill(BG_CARD)
                    .inner_margin(egui::Margin::symmetric(24.0, 14.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_LIGHT)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("MouseKeyCross")
                                .font(FontId::proportional(19.0))
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            egui::RichText::new(tr.app_subtitle())
                                .font(FontId::proportional(12.0))
                                .color(TEXT_SECONDARY),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Language toggle VI / EN
                        let lang_label = match self.config.language {
                            Language::Vi => "VI / EN",
                            Language::En => "EN / VI",
                        };
                        if ui.button(lang_label).clicked() {
                            self.config.language = match self.config.language {
                                Language::Vi => Language::En,
                                Language::En => Language::Vi,
                            };
                            self.save_config_silent();
                        }

                        ui.add_space(6.0);
                        status_badge(ui, &snap.status, &tr);
                    });
                });

                ui.add_space(10.0);
                // Minimalist horizontal tab bar
                ui.horizontal(|ui| {
                    tab_button(ui, &mut self.tab, Tab::Overview, tr.tab_overview());
                    tab_button(ui, &mut self.tab, Tab::Displays, tr.tab_displays());
                    tab_button(ui, &mut self.tab, Tab::Devices, tr.tab_devices());
                    tab_button(ui, &mut self.tab, Tab::Transfer, tr.tab_transfer());
                });
            });

        // Bottom keyboard shortcut bar
        egui::TopBottomPanel::bottom("footer")
            .frame(
                egui::Frame::none()
                    .fill(BG_CARD)
                    .inner_margin(egui::Margin::symmetric(24.0, 8.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_LIGHT)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr.nav_hint())
                            .font(FontId::monospace(11.0))
                            .color(TEXT_SECONDARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr.btn_minimize_tray()).clicked() {
                            self.hide_to_tray(ctx);
                        }
                    });
                });
            });

        // Main Content Canvas
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(egui::Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    Tab::Overview => self.render_overview(ui, &snap, &tr),
                    Tab::Displays => self.render_displays(ui, ctx, &mut snap, &tr),
                    Tab::Devices => self.render_devices(ui, &snap, &tr),
                    Tab::Transfer => self.render_transfer(ui, &snap, &tr),
                });
            });
    }
}

impl MouseKeyCrossApp {
    fn render_overview(&mut self, ui: &mut egui::Ui, snap: &SharedRuntimeState, tr: &Strings) {
        // Card 1: Connection & Pairing
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(tr.section_connection())
                    .font(FontId::proportional(15.0))
                    .strong(),
            );
            ui.add_space(8.0);

            egui::Grid::new("overview_grid")
                .num_columns(2)
                .spacing([18.0, 8.0])
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(tr.label_this_pc()).color(TEXT_SECONDARY));
                    ui.horizontal(|ui| {
                        if let Some(role) = snap.local_role {
                            role_pill(ui, role, tr);
                        }
                        ui.label(
                            egui::RichText::new(format!(
                                "{}  ({})",
                                snap.local_inventory.hostname, snap.local_ip
                            ))
                            .font(FontId::monospace(13.0)),
                        );
                    });
                    ui.end_row();

                    ui.label(egui::RichText::new(tr.label_peer_pc()).color(TEXT_SECONDARY));
                    match &snap.status {
                        ConnectionStatus::Connected { peer_ip, peer_name } => {
                            ui.horizontal(|ui| {
                                if let Some(role) = snap.local_role {
                                    role_pill(ui, role.peer(), tr);
                                }
                                ui.label(
                                    egui::RichText::new(format!("{peer_name}  ({peer_ip})"))
                                        .font(FontId::monospace(13.0))
                                        .color(PASTEL_GREEN_FG),
                                );
                            });
                        }
                        ConnectionStatus::Searching {
                            started_at,
                            timeout_secs,
                        } => {
                            let elapsed = started_at.elapsed().as_secs();
                            let text = if let Some(limit) = timeout_secs {
                                format!("Scanning Wi-Fi... ({elapsed}s / {limit}s)")
                            } else {
                                format!("Scanning Wi-Fi... ({elapsed}s)")
                            };
                            ui.label(egui::RichText::new(text).color(PASTEL_YELLOW_FG));
                        }
                        ConnectionStatus::Idle => {
                            ui.label(egui::RichText::new("--").color(TEXT_SECONDARY));
                        }
                    }
                    ui.end_row();

                    ui.label(egui::RichText::new(tr.label_latency()).color(TEXT_SECONDARY));
                    if let Some(lat) = snap.latency {
                        ui.label(
                            egui::RichText::new(format!(
                                "p50 {:.2} ms  |  p95 {:.2} ms  |  p99 {:.2} ms",
                                lat.p50_ms(),
                                lat.p95_ms(),
                                lat.p99_ms()
                            ))
                            .font(FontId::monospace(12.5)),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new("-- ms")
                                .font(FontId::monospace(12.5))
                                .color(TEXT_SECONDARY),
                        );
                    }
                    ui.end_row();
                });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tr.label_manual_ip()).color(TEXT_SECONDARY));
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.config.manual_peer_ip)
                        .hint_text("192.168.0.105")
                        .desired_width(170.0),
                );
                if resp.changed() {
                    self.save_config_silent();
                }

                ui.add_space(10.0);
                match &snap.status {
                    ConnectionStatus::Connected { .. } => {
                        if primary_button(ui, tr.btn_disconnect()).clicked() {
                            let _ = self.engine.cmd_tx.send(EngineCommand::Disconnect);
                        }
                    }
                    ConnectionStatus::Searching { .. } => {
                        if ui.button(tr.btn_stop_search()).clicked() {
                            let _ = self.engine.cmd_tx.send(EngineCommand::StopPairing);
                            if let Ok(mut s) = self.engine.state.lock() {
                                if matches!(s.status, ConnectionStatus::Searching { .. }) {
                                    s.status = ConnectionStatus::Idle;
                                }
                            }
                            ui.ctx().request_repaint();
                        }
                    }
                    ConnectionStatus::Idle => {
                        if primary_button(ui, tr.btn_pair_now()).clicked() {
                            let manual_ip =
                                self.config.manual_peer_ip.trim().parse::<Ipv4Addr>().ok();
                            let _ = self.engine.cmd_tx.send(EngineCommand::StartPairing {
                                timeout_secs: None,
                                manual_ip,
                            });
                        }
                    }
                }
            });

            if !snap.status_message.is_empty() {
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(&snap.status_message)
                        .font(FontId::proportional(12.0))
                        .color(TEXT_SECONDARY),
                );
            }
        });

        ui.add_space(14.0);

        // Card 2: Startup & Safety
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(tr.section_startup())
                    .font(FontId::proportional(15.0))
                    .strong(),
            );
            ui.add_space(8.0);

            let mut autostart = self.config.autostart_with_windows;
            if ui.checkbox(&mut autostart, tr.toggle_autostart()).changed() {
                match set_windows_autostart(autostart) {
                    Ok(()) => {
                        self.config.autostart_with_windows = autostart;
                        self.save_config_silent();
                        self.ui_notice.clear();
                    }
                    Err(e) => {
                        self.ui_notice = format!("Autostart error: {e}");
                    }
                }
            }
            ui.label(
                egui::RichText::new(tr.autostart_hint())
                    .font(FontId::proportional(12.0))
                    .color(TEXT_SECONDARY),
            );

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(tr.rescue_hint())
                    .font(FontId::monospace(12.0))
                    .color(TEXT_PRIMARY),
            );

            if !self.ui_notice.is_empty() {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(&self.ui_notice).color(PASTEL_RED_FG));
            }
        });
    }

    fn render_displays(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &mut SharedRuntimeState,
        tr: &Strings,
    ) {
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(tr.displays_title())
                    .font(FontId::proportional(15.0))
                    .strong(),
            );
            ui.label(
                egui::RichText::new(tr.displays_hint())
                    .font(FontId::proportional(12.0))
                    .color(TEXT_SECONDARY),
            );
            ui.add_space(10.0);

            // Build canonical A / B topology so BOTH laptops render the exact same left-to-right map!
            let (a_monitors, b_monitors, a_name, b_name, local_is_b) =
                match snap.local_role {
                    Some(MachineRole::B) => {
                        let peer_name = snap
                            .peer_inventory
                            .as_ref()
                            .map(|p| p.hostname.as_str())
                            .unwrap_or("PC A");
                        (
                            snap.topology.peer_monitors.clone(),
                            snap.topology.local_monitors.clone(),
                            peer_name.to_string(),
                            format!("{} ({})", snap.local_inventory.hostname, tr.label_this_pc()),
                            true,
                        )
                    }
                    _ => {
                        let peer_name = snap
                            .peer_inventory
                            .as_ref()
                            .map(|p| p.hostname.as_str())
                            .unwrap_or("PC B");
                        (
                            snap.topology.local_monitors.clone(),
                            snap.topology.peer_monitors.clone(),
                            format!("{} ({})", snap.local_inventory.hostname, tr.label_this_pc()),
                            peer_name.to_string(),
                            false,
                        )
                    }
                };
            let _ = local_is_b;
            let canonical_topo =
                DesktopTopology::new(a_monitors.clone(), b_monitors.clone(), snap.b_offset_from_a);

            // Legend showing which laptop is A and which is B
            ui.horizontal(|ui| {
                role_pill(ui, MachineRole::A, tr);
                ui.label(
                    egui::RichText::new(&a_name)
                        .font(FontId::monospace(11.5))
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(12.0);
                role_pill(ui, MachineRole::B, tr);
                ui.label(
                    egui::RichText::new(&b_name)
                        .font(FontId::monospace(11.5))
                        .color(PASTEL_BLUE_FG),
                );
            });
            ui.add_space(8.0);

            // Quick presets + keyboard arrow nudge support (all in canonical B-relative-to-A space)
            let mut new_b_offset: Option<(i32, i32)> = None;
            ui.horizontal(|ui| {
                if ui.button(tr.preset_right()).clicked() {
                    new_b_offset = Some(canonical_topo.preset_offset(Edge::Right));
                }
                if ui.button(tr.preset_left()).clicked() {
                    new_b_offset = Some(canonical_topo.preset_offset(Edge::Left));
                }
                if ui.button(tr.preset_top()).clicked() {
                    new_b_offset = Some(canonical_topo.preset_offset(Edge::Top));
                }
                if ui.button(tr.preset_bottom()).clicked() {
                    new_b_offset = Some(canonical_topo.preset_offset(Edge::Bottom));
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "B offset: ({}, {}) px",
                            snap.b_offset_from_a.0, snap.b_offset_from_a.1
                        ))
                        .font(FontId::monospace(12.0))
                        .color(TEXT_SECONDARY),
                    );
                });
            });

            // Keyboard arrow nudging when on Displays tab
            if !ctx.wants_keyboard_input() {
                let step = if ctx.input(|i| i.modifiers.shift) {
                    20
                } else {
                    80
                };
                let (mut ox, mut oy) = snap.b_offset_from_a;
                let mut nudged = false;
                ctx.input(|i| {
                    if i.key_pressed(egui::Key::ArrowRight) {
                        ox += step;
                        nudged = true;
                    }
                    if i.key_pressed(egui::Key::ArrowLeft) {
                        ox -= step;
                        nudged = true;
                    }
                    if i.key_pressed(egui::Key::ArrowUp) {
                        oy -= step;
                        nudged = true;
                    }
                    if i.key_pressed(egui::Key::ArrowDown) {
                        oy += step;
                        nudged = true;
                    }
                });
                if nudged {
                    new_b_offset = Some(canonical_topo.snap_peer_offset(ox, oy));
                }
            }

            ui.add_space(10.0);

            // Interactive 2D Multi-Monitor Canvas (Canonical A & B)
            let canvas_size = Vec2::new(ui.available_width(), 300.0);
            let (rect, response) = ui.allocate_exact_size(canvas_size, Sense::click_and_drag());
            let painter = ui.painter_at(rect);

            // Subtle canvas background
            painter.rect_filled(rect, Rounding::same(8.0), BG_CANVAS);
            painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0_f32, BORDER_LIGHT));

            // Compute scale to fit both monitor clusters comfortably
            let (ax1, ay1, ax2, ay2) = DesktopTopology::bounding_box(&a_monitors);
            let (bx1, by1, bx2, by2) = DesktopTopology::bounding_box(&b_monitors);
            let (ox, oy) = snap.b_offset_from_a;

            let min_x = ax1.min(bx1 + ox) as f32;
            let min_y = ay1.min(by1 + oy) as f32;
            let max_x = ax2.max(bx2 + ox) as f32;
            let max_y = ay2.max(by2 + oy) as f32;

            let world_w = (max_x - min_x).max(2400.0) + 1200.0;
            let world_h = (max_y - min_y).max(1400.0) + 900.0;
            let scale = ((rect.width() - 40.0) / world_w)
                .min((rect.height() - 40.0) / world_h)
                .clamp(0.035, 0.14);

            let world_cx = (min_x + max_x) * 0.5;
            let world_cy = (min_y + max_y) * 0.5;
            let to_screen = |wx: i32, wy: i32| -> Pos2 {
                Pos2::new(
                    rect.center().x + (wx as f32 - world_cx) * scale,
                    rect.center().y + (wy as f32 - world_cy) * scale,
                )
            };

            // Draw Machine A monitors (Charcoal border, pure white fill)
            for m in &a_monitors {
                let r = Rect::from_min_max(
                    to_screen(m.left, m.top),
                    to_screen(m.right(), m.bottom()),
                );
                painter.rect_filled(r, Rounding::same(6.0), BG_CARD);
                painter.rect_stroke(r, Rounding::same(6.0), Stroke::new(1.5_f32, TEXT_PRIMARY));
                painter.text(
                    r.center() - Vec2::new(0.0, 8.0),
                    egui::Align2::CENTER_CENTER,
                    format!("A  {}", m.id),
                    FontId::proportional(12.5),
                    TEXT_PRIMARY,
                );
                painter.text(
                    r.center() + Vec2::new(0.0, 8.0),
                    egui::Align2::CENTER_CENTER,
                    format!("{}x{}", m.width, m.height),
                    FontId::monospace(10.5),
                    TEXT_SECONDARY,
                );
            }

            // Draw Machine B monitors (Pale Blue fill, crisp blue border — draggable!)
            let mut b_union: Option<Rect> = None;
            for m in &b_monitors {
                let p = m.translated(ox, oy);
                let r = Rect::from_min_max(
                    to_screen(p.left, p.top),
                    to_screen(p.right(), p.bottom()),
                );
                b_union = Some(match b_union {
                    Some(u) => u.union(r),
                    None => r,
                });
                painter.rect_filled(r, Rounding::same(6.0), PASTEL_BLUE_BG);
                painter.rect_stroke(r, Rounding::same(6.0), Stroke::new(1.5_f32, PASTEL_BLUE_FG));
                painter.text(
                    r.center() - Vec2::new(0.0, 8.0),
                    egui::Align2::CENTER_CENTER,
                    format!("B  {}", m.id),
                    FontId::proportional(12.5),
                    PASTEL_BLUE_FG,
                );
                painter.text(
                    r.center() + Vec2::new(0.0, 8.0),
                    egui::Align2::CENTER_CENTER,
                    format!("{}x{}", m.width, m.height),
                    FontId::monospace(10.5),
                    PASTEL_BLUE_FG,
                );
            }

            // Handle dragging Machine B cluster
            if response.drag_started() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if b_union.map_or(true, |u| u.expand(16.0).contains(pos)) {
                        self.drag_peer_raw = Some((ox as f32, oy as f32));
                    }
                }
            }
            if response.dragged() {
                if let Some((ref mut rx, ref mut ry)) = self.drag_peer_raw {
                    let delta = response.drag_delta();
                    *rx += delta.x / scale;
                    *ry += delta.y / scale;
                    new_b_offset = Some(canonical_topo.snap_peer_offset(*rx as i32, *ry as i32));
                }
            }
            if response.drag_stopped() {
                self.drag_peer_raw = None;
            }

            if let Some(b_offset) = new_b_offset {
                if b_offset != snap.b_offset_from_a {
                    snap.b_offset_from_a = b_offset;
                    self.config.b_offset_from_a = Some(b_offset);
                    let _ = self
                        .engine
                        .cmd_tx
                        .send(EngineCommand::UpdateTopology {
                            b_offset_from_a: b_offset,
                        });
                }
            }
        });
    }

    fn render_devices(&mut self, ui: &mut egui::Ui, snap: &SharedRuntimeState, tr: &Strings) {
        if snap.peer_inventory.is_none() {
            card(ui, |ui| {
                ui.label(
                    egui::RichText::new(tr.devices_need_pair())
                        .font(FontId::proportional(12.5))
                        .color(PASTEL_YELLOW_FG),
                );
            });
            ui.add_space(10.0);
        }

        ui.horizontal(|ui| {
            if ui.button(tr.btn_refresh_devices()).clicked() {
                let _ = self.engine.cmd_tx.send(EngineCommand::RefreshLocalDevices);
            }
        });
        ui.add_space(10.0);

        // Mice & Keyboards Card (Side-by-side: This PC & Paired PC)
        ui.columns(2, |cols| {
            // Left Column: Local PC Mice & Keyboards
            card(&mut cols[0], |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} — {}",
                        tr.label_this_pc(),
                        snap.local_inventory.hostname
                    ))
                    .font(FontId::proportional(14.5))
                    .strong(),
                );
                ui.add_space(8.0);

                ui.label(
                    egui::RichText::new(tr.section_mice())
                        .font(FontId::proportional(12.0))
                        .color(TEXT_SECONDARY),
                );
                let mut local_mice_changed = false;
                let mut selected_mice: Vec<String> = match &self.config.shared_mouse_ids {
                    None => snap.local_inventory.mice.iter().map(|m| m.id.clone()).collect(),
                    Some(v) => v.clone(),
                };
                for m in &snap.local_inventory.mice {
                    let mut checked = selected_mice.iter().any(|id| id == &m.id);
                    if ui.checkbox(&mut checked, &m.name).changed() {
                        local_mice_changed = true;
                        if checked {
                            if !selected_mice.iter().any(|id| id == &m.id) {
                                selected_mice.push(m.id.clone());
                            }
                        } else {
                            selected_mice.retain(|id| id != &m.id);
                        }
                    }
                }

                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(tr.section_keyboards())
                        .font(FontId::proportional(12.0))
                        .color(TEXT_SECONDARY),
                );
                let mut local_kb_changed = false;
                let mut selected_kbs: Vec<String> = match &self.config.shared_keyboard_ids {
                    None => snap
                        .local_inventory
                        .keyboards
                        .iter()
                        .map(|k| k.id.clone())
                        .collect(),
                    Some(v) => v.clone(),
                };
                for k in &snap.local_inventory.keyboards {
                    let mut checked = selected_kbs.iter().any(|id| id == &k.id);
                    if ui.checkbox(&mut checked, &k.name).changed() {
                        local_kb_changed = true;
                        if checked {
                            if !selected_kbs.iter().any(|id| id == &k.id) {
                                selected_kbs.push(k.id.clone());
                            }
                        } else {
                            selected_kbs.retain(|id| id != &k.id);
                        }
                    }
                }

                if local_mice_changed || local_kb_changed {
                    self.config.shared_mouse_ids = Some(selected_mice.clone());
                    self.config.shared_keyboard_ids = Some(selected_kbs.clone());
                    self.save_config_silent();
                    let _ = self
                        .engine
                        .cmd_tx
                        .send(EngineCommand::UpdateLocalDeviceFilter {
                            shared_mice: Some(selected_mice),
                            shared_keyboards: Some(selected_kbs),
                        });
                }
            });

            // Right Column: Peer PC Mice & Keyboards
            card(&mut cols[1], |ui| {
                if let Some(ref peer) = snap.peer_inventory {
                    ui.label(
                        egui::RichText::new(format!("{} — {}", tr.label_peer_pc(), peer.hostname))
                            .font(FontId::proportional(14.5))
                            .strong()
                            .color(PASTEL_BLUE_FG),
                    );
                    ui.add_space(8.0);

                    ui.label(
                        egui::RichText::new(tr.section_mice())
                            .font(FontId::proportional(12.0))
                            .color(TEXT_SECONDARY),
                    );
                    let mut peer_mice_changed = false;
                    let mut peer_mice: Vec<String> = match &snap.peer_shared_mice {
                        None => peer.mice.iter().map(|m| m.id.clone()).collect(),
                        Some(v) => v.clone(),
                    };
                    for m in &peer.mice {
                        let mut checked = peer_mice.iter().any(|id| id == &m.id);
                        if ui.checkbox(&mut checked, &m.name).changed() {
                            peer_mice_changed = true;
                            if checked {
                                if !peer_mice.iter().any(|id| id == &m.id) {
                                    peer_mice.push(m.id.clone());
                                }
                            } else {
                                peer_mice.retain(|id| id != &m.id);
                            }
                        }
                    }

                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(tr.section_keyboards())
                            .font(FontId::proportional(12.0))
                            .color(TEXT_SECONDARY),
                    );
                    let mut peer_kb_changed = false;
                    let mut peer_kbs: Vec<String> = match &snap.peer_shared_keyboards {
                        None => peer.keyboards.iter().map(|k| k.id.clone()).collect(),
                        Some(v) => v.clone(),
                    };
                    for k in &peer.keyboards {
                        let mut checked = peer_kbs.iter().any(|id| id == &k.id);
                        if ui.checkbox(&mut checked, &k.name).changed() {
                            peer_kb_changed = true;
                            if checked {
                                if !peer_kbs.iter().any(|id| id == &k.id) {
                                    peer_kbs.push(k.id.clone());
                                }
                            } else {
                                peer_kbs.retain(|id| id != &k.id);
                            }
                        }
                    }

                    if peer_mice_changed || peer_kb_changed {
                        let _ = self
                            .engine
                            .cmd_tx
                            .send(EngineCommand::UpdatePeerDeviceFilter {
                                shared_mice: Some(peer_mice),
                                shared_keyboards: Some(peer_kbs),
                            });
                    }
                } else {
                    ui.label(
                        egui::RichText::new(tr.label_peer_pc())
                            .font(FontId::proportional(14.5))
                            .strong()
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("--").color(TEXT_SECONDARY));
                }
            });
        });

        ui.add_space(14.0);

        // Audio Speakers Card (Both laptops' speakers + Wi-Fi WASAPI routing)
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(tr.section_speakers())
                    .font(FontId::proportional(15.0))
                    .strong(),
            );
            ui.add_space(8.0);

            let is_local_only = snap.audio_mode == AudioRouteMode::LocalOnly;
            if ui.radio(is_local_only, tr.audio_local_only()).clicked() {
                let _ = self
                    .engine
                    .cmd_tx
                    .send(EngineCommand::SetAudioRoute(AudioRouteMode::LocalOnly));
            }

            ui.add_space(8.0);
            ui.columns(2, |cols| {
                cols[0].label(
                    egui::RichText::new(format!("{} (Stream Peer -> Local)", snap.local_inventory.hostname))
                        .font(FontId::proportional(12.0))
                        .color(TEXT_SECONDARY),
                );
                for spk in &snap.local_inventory.speakers {
                    let selected = snap.audio_mode
                        == AudioRouteMode::ReceiveFromPeer {
                            local_speaker: spk.name.clone(),
                        };
                    let label = if spk.is_default {
                        format!("{} [Default]", spk.name)
                    } else {
                        spk.name.clone()
                    };
                    if cols[0]
                        .add_enabled(
                            snap.peer_inventory.is_some(),
                            egui::RadioButton::new(selected, label),
                        )
                        .clicked()
                    {
                        let _ = self.engine.cmd_tx.send(EngineCommand::SetAudioRoute(
                            AudioRouteMode::ReceiveFromPeer {
                                local_speaker: spk.name.clone(),
                            },
                        ));
                    }
                }

                if let Some(ref peer) = snap.peer_inventory {
                    cols[1].label(
                        egui::RichText::new(format!("{} (Stream Local -> Peer)", peer.hostname))
                            .font(FontId::proportional(12.0))
                            .color(PASTEL_BLUE_FG),
                    );
                    for spk in &peer.speakers {
                        let selected = snap.audio_mode
                            == AudioRouteMode::SendToPeer {
                                target_speaker: spk.name.clone(),
                            };
                        let label = if spk.is_default {
                            format!("{} [Default]", spk.name)
                        } else {
                            spk.name.clone()
                        };
                        if cols[1].radio(selected, label).clicked() {
                            let _ = self.engine.cmd_tx.send(EngineCommand::SetAudioRoute(
                                AudioRouteMode::SendToPeer {
                                    target_speaker: spk.name.clone(),
                                },
                            ));
                        }
                    }
                }
            });
        });
    }

    fn render_transfer(&mut self, ui: &mut egui::Ui, snap: &SharedRuntimeState, tr: &Strings) {
        // Card 1: Clipboard Sync
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(tr.section_clipboard())
                    .font(FontId::proportional(15.0))
                    .strong(),
            );
            ui.add_space(6.0);

            let mut clip_on = self.config.clipboard_sync_enabled;
            if ui.checkbox(&mut clip_on, tr.toggle_clipboard()).changed() {
                self.config.clipboard_sync_enabled = clip_on;
                self.save_config_silent();
                let _ = self
                    .engine
                    .cmd_tx
                    .send(EngineCommand::SetClipboardSync(clip_on));
            }
            if !snap.last_clipboard_note.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&snap.last_clipboard_note)
                        .font(FontId::monospace(12.0))
                        .color(TEXT_SECONDARY),
                );
            }
        });

        ui.add_space(14.0);

        // Card 2: Quick File Transfer
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(tr.section_file_transfer())
                    .font(FontId::proportional(15.0))
                    .strong(),
            );
            ui.add_space(8.0);

            let connected = matches!(snap.status, ConnectionStatus::Connected { .. });
            ui.horizontal(|ui| {
                ui.add_enabled_ui(connected, |ui| {
                    if primary_button(ui, tr.btn_send_files()).clicked() {
                        let files = pick_files_dialog();
                        if !files.is_empty() {
                            let _ = self.engine.cmd_tx.send(EngineCommand::SendFiles(files));
                        }
                    }
                });
                if ui.button(tr.btn_open_downloads()).clicked() {
                    open_folder_in_explorer(&snap.download_dir);
                }
            });

            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(tr.drop_zone_hint())
                    .font(FontId::proportional(12.0))
                    .color(TEXT_SECONDARY),
            );

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tr.label_save_folder()).color(TEXT_SECONDARY));
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.config.download_dir)
                        .desired_width(360.0),
                );
                if resp.changed() {
                    self.save_config_silent();
                    let _ = self.engine.cmd_tx.send(EngineCommand::SetDownloadDir(
                        PathBuf::from(&self.config.download_dir),
                    ));
                }
            });

            if !snap.transfers.is_empty() {
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                for item in &snap.transfers {
                    ui.horizontal(|ui| {
                        let dir_tag = if item.outgoing { "OUT" } else { "IN" };
                        let (bg, fg) = if item.error.is_some() {
                            (PASTEL_RED_BG, PASTEL_RED_FG)
                        } else if item.completed {
                            (PASTEL_GREEN_BG, PASTEL_GREEN_FG)
                        } else {
                            (PASTEL_BLUE_BG, PASTEL_BLUE_FG)
                        };
                        pill_tag(ui, dir_tag, bg, fg);
                        ui.label(
                            egui::RichText::new(&item.filename)
                                .font(FontId::monospace(12.5))
                                .strong(),
                        );

                        let pct = if item.total > 0 {
                            (item.transferred as f32 / item.total as f32).clamp(0.0, 1.0)
                        } else if item.completed {
                            1.0
                        } else {
                            0.0
                        };
                        ui.add(egui::ProgressBar::new(pct).desired_width(130.0));
                        ui.label(
                            egui::RichText::new(format!(
                                "{:.1} / {:.1} MB",
                                item.transferred as f64 / 1_048_576.0,
                                item.total as f64 / 1_048_576.0
                            ))
                            .font(FontId::monospace(11.0))
                            .color(TEXT_SECONDARY),
                        );
                    });
                    if let Some(ref err) = item.error {
                        ui.label(
                            egui::RichText::new(err)
                                .font(FontId::proportional(11.5))
                                .color(PASTEL_RED_FG),
                        );
                    }
                }
            }
        });
    }
}

fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_LIGHT))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).color(Color32::WHITE))
        .fill(BTN_DARK)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(5.0));
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let _ = BTN_DARK_HOVER;
    }
    resp
}

fn tab_button(ui: &mut egui::Ui, current: &mut Tab, target: Tab, label: &str) {
    let active = *current == target;
    let fill = if active { BTN_DARK } else { BG_CANVAS };
    let text_color = if active { Color32::WHITE } else { TEXT_PRIMARY };
    let btn = egui::Button::new(egui::RichText::new(label).color(text_color).size(12.5))
        .fill(fill)
        .stroke(Stroke::new(
            1.0_f32,
            if active { BTN_DARK } else { BORDER_LIGHT },
        ))
        .rounding(Rounding::same(5.0));
    if ui.add(btn).clicked() {
        *current = target;
    }
}

fn pill_tag(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::none()
        .fill(bg)
        .rounding(Rounding::same(99.0))
        .inner_margin(egui::Margin::symmetric(10.0, 3.0))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .font(FontId::monospace(10.5))
                    .strong()
                    .color(fg),
            );
        });
}

fn role_pill(ui: &mut egui::Ui, role: MachineRole, tr: &Strings) {
    match role {
        MachineRole::A => pill_tag(
            ui,
            tr.role_badge_a(),
            Color32::from_rgb(235, 234, 230),
            TEXT_PRIMARY,
        ),
        MachineRole::B => pill_tag(ui, tr.role_badge_b(), PASTEL_BLUE_BG, PASTEL_BLUE_FG),
    }
}

fn status_badge(ui: &mut egui::Ui, status: &ConnectionStatus, tr: &Strings) {
    match status {
        ConnectionStatus::Connected { .. } => {
            pill_tag(ui, tr.status_connected(), PASTEL_GREEN_BG, PASTEL_GREEN_FG);
        }
        ConnectionStatus::Searching { .. } => {
            pill_tag(ui, tr.status_searching(), PASTEL_YELLOW_BG, PASTEL_YELLOW_FG);
        }
        ConnectionStatus::Idle => {
            pill_tag(ui, tr.status_idle(), PASTEL_RED_BG, PASTEL_RED_FG);
        }
    }
}
