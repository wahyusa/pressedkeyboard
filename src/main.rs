#![windows_subsystem = "windows"]

// pressedkeyboard: a small Win32 keystroke overlay. One exe, no installer.
//
// - input.rs: WH_KEYBOARD_LL hook listener.
// - render.rs: Direct2D + DirectWrite drawing into a layered window.
// - This file: overlay window, animation state, tray icon and menu.
//
// The overlay is click-through, always on top, hidden from Alt+Tab and the
// taskbar, and never steals focus. Quit from the tray menu.
// Win+Shift+K pauses/resumes by default (customizable in the tray menu).
// Settings persist in HKCU\Software\pressedkeyboard. 64-bit only.

mod input;
mod render;
mod settings;

use input::{
    CaptureMode, DisplayKey, InputEvent, KeyEvent, SharedConfig, ToggleShortcut, WM_APP_INPUT,
};
use render::{Frame, Renderer, LOGICAL_HEIGHT, LOGICAL_WIDTH};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM,
        },
        Graphics::Gdi::{
            CreateBitmap, DeleteObject, GetMonitorInfoW, MonitorFromWindow, HGDIOBJ, MONITORINFO,
            MONITOR_DEFAULTTOPRIMARY,
        },
        System::{
            Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED},
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION},
            Threading::CreateMutexW,
        },
        UI::{
            HiDpi::{
                GetDpiForWindow, SetProcessDpiAwarenessContext,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            Shell::{
                IShellLinkW, Shell_NotifyIconW, ShellLink, NIF_ICON, NIF_MESSAGE, NIF_TIP,
                NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
                DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, KillTimer,
                LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
                SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu,
                TranslateMessage, HICON, HWND_TOPMOST, ICONINFO, IDI_APPLICATION, MF_CHECKED,
                MF_SEPARATOR, MF_STRING, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOW,
                TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE,
                WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
                WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
                WS_VISIBLE,
            },
        },
    },
};

const WM_APP_TRAY: u32 = WM_APP + 2;
/// Sent on session lock/unlock/switch (winuser.h).
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const TIMER_ID: usize = 1;
const TRAY_ID: u32 = 1;

const HOLD_DURATION: Duration = Duration::from_millis(1250);
const REPEAT_WINDOW: Duration = Duration::from_millis(1100);
const TOAST_DURATION: Duration = Duration::from_millis(1600);

const MENU_TOGGLE: usize = 1;
const MENU_MODE_SHORTCUTS: usize = 2;
const MENU_MODE_ALL: usize = 3;
const MENU_ANCHOR_CENTER: usize = 4;
const MENU_ANCHOR_LEFT: usize = 5;
const MENU_ANCHOR_RIGHT: usize = 6;
const MENU_QUIT: usize = 7;
const MENU_CHANGE_SHORTCUT: usize = 8;
const MENU_RESET_SHORTCUT: usize = 9;
const MENU_AUTOSTART: usize = 10;
const MENU_START_MENU_SHORTCUT: usize = 11;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Anchor {
    BottomCenter,
    BottomLeft,
    BottomRight,
}

impl Anchor {
    fn from_setting(value: u32) -> Self {
        match value {
            1 => Anchor::BottomLeft,
            2 => Anchor::BottomRight,
            _ => Anchor::BottomCenter,
        }
    }

    fn to_setting(self) -> u32 {
        match self {
            Anchor::BottomCenter => 0,
            Anchor::BottomLeft => 1,
            Anchor::BottomRight => 2,
        }
    }
}

struct App {
    config: Arc<SharedConfig>,
    receiver: Receiver<InputEvent>,
    renderer: Option<Renderer>,
    anchor: Anchor,
    window_x: i32,
    window_y: i32,

    keys: Vec<DisplayKey>,
    pressed: HashSet<u16>,
    pressed_amount: HashMap<u16, f32>,
    opacity: f32,
    target_opacity: f32,
    hide_at: Option<Instant>,
    last_signature: String,
    last_down_at: Option<Instant>,
    repeat_count: u32,
    pop_started: Option<Instant>,
    pulse_started: Option<Instant>,
    toast: Option<(String, Instant)>,
    last_frame: Instant,
    timer_running: bool,
    /// Quantized key of the last presented frame; identical frames are
    /// skipped so a settled overlay does not redraw (flicker) every tick.
    last_drawn: Option<String>,
    force_draw: bool,
    last_topmost: Option<Instant>,
    taskbar_created_message: u32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn main() {
    unsafe {
        // Single-instance guard: a named mutex that only the first copy can
        // create. A second launch sees ERROR_ALREADY_EXISTS and exits at
        // once, so two overlays/tray icons can never run at the same time.
        // The handle is kept alive until main returns (process lifetime).
        let _instance_mutex = match CreateMutexW(None, false, w!("Local\\pressedkeyboard")) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    return;
                }
                handle
            }
            Err(_) => return,
        };

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Self-repair after the exe moves or a package manager updates it
        // into a new folder: repoint launch-at-startup and the Start Menu
        // shortcut at the current exe, but only if the user enabled them.
        // Both are off/absent by default.
        settings::repair_autostart_path();
        if start_menu_shortcut_path().is_some_and(|path| path.exists()) {
            let _ = create_start_menu_shortcut();
        }

        let instance = GetModuleHandleW(None).expect("GetModuleHandleW failed");
        let class_name: PCWSTR = w!("pressedkeyboardWindow");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hIcon: app_icon(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&window_class);

        let ex_style: WINDOW_EX_STYLE =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let style: WINDOW_STYLE = WS_POPUP | WS_VISIBLE;
        let window = CreateWindowExW(
            ex_style,
            class_name,
            w!("pressedkeyboard"),
            style,
            0,
            0,
            LOGICAL_WIDTH as i32,
            LOGICAL_HEIGHT as i32,
            None,
            None,
            instance,
            None,
        )
        .expect("CreateWindowExW failed");

        let saved = settings::load();
        let config = Arc::new(SharedConfig::new(saved.enabled, saved.mode, saved.toggle));
        let (sender, receiver) = channel::<InputEvent>();

        APP.with(|app| {
            *app.borrow_mut() = Some(App {
                config: Arc::clone(&config),
                receiver,
                renderer: None,
                anchor: Anchor::from_setting(saved.anchor),
                window_x: 0,
                window_y: 0,
                keys: Vec::new(),
                pressed: HashSet::new(),
                pressed_amount: HashMap::new(),
                opacity: 0.0,
                target_opacity: 0.0,
                hide_at: None,
                last_signature: String::new(),
                last_down_at: None,
                repeat_count: 1,
                pop_started: None,
                pulse_started: None,
                toast: None,
                last_frame: Instant::now(),
                timer_running: false,
                last_drawn: None,
                force_draw: true,
                last_topmost: None,
                taskbar_created_message: RegisterWindowMessageW(w!("TaskbarCreated")),
            });
        });

        // Get told about lock/unlock so stuck held keys can be cleared;
        // the input reconciliation thread is the primary mechanism.
        let _ = WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);

        position_window(window);
        add_tray_icon(window);
        input::start_listener(sender, window, config);

        let _ = ShowWindow(window, SW_SHOW);
        draw(window);

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).into() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Explorer restarted: the tray icon is gone, add it again.
    let taskbar_created = APP.with(|app| {
        app.borrow()
            .as_ref()
            .map(|app| app.taskbar_created_message)
            .unwrap_or(0)
    });
    if taskbar_created != 0 && message == taskbar_created {
        add_tray_icon(window);
        return LRESULT(0);
    }

    match message {
        WM_APP_INPUT => {
            drain_input_events(window);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xffff) as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(window);
            } else if event == WM_LBUTTONDBLCLK {
                apply_menu_command(window, MENU_TOGGLE);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID {
                tick(window);
            }
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            // Lock/unlock: key-ups on the secure desktop never reach the
            // hook, so forget any held keys instead of showing them stuck.
            input::clear_held_state();
            LRESULT(0)
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            input::clear_held_state();
            position_window(window);
            draw(window);
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray_icon(window);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

fn drain_input_events(window: HWND) {
    let events: Vec<InputEvent> = APP.with(|app| {
        let mut app = app.borrow_mut();
        match app.as_mut() {
            Some(app) => app.receiver.try_iter().collect(),
            None => Vec::new(),
        }
    });
    if events.is_empty() {
        return;
    }
    APP.with(|app| {
        if let Some(app) = app.borrow_mut().as_mut() {
            for event in events {
                match event {
                    InputEvent::Key(key) => app.on_key_event(key),
                    InputEvent::Status { enabled, mode } => {
                        app.on_status(enabled, mode);
                        app.save_settings();
                    }
                    InputEvent::Toast(text) => app.show_toast(text),
                    InputEvent::ShortcutCaptured(shortcut) => {
                        app.save_settings();
                        app.show_toast(format!("Toggle shortcut: {}", shortcut.label()));
                    }
                }
            }
        }
    });
    ensure_timer(window);
    draw(window);
}

impl App {
    fn on_key_event(&mut self, event: KeyEvent) {
        if event.keys.is_empty() {
            return;
        }
        let now = Instant::now();
        let signature = event
            .keys
            .iter()
            .map(|key| {
                format!(
                    "{}:{}:{}",
                    key.id,
                    key.label,
                    key.sub_label.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("+");

        if event.is_down {
            self.hide_at = None;
            let is_repeat = signature == self.last_signature
                && self.target_opacity > 0.0
                && self
                    .last_down_at
                    .map(|at| now.duration_since(at) <= REPEAT_WINDOW)
                    .unwrap_or(false);
            if is_repeat {
                self.repeat_count += 1;
                self.pulse_started = Some(now);
            } else {
                self.repeat_count = 1;
            }
            self.last_signature = signature;
            self.last_down_at = Some(now);
            self.target_opacity = 1.0;
        }

        if self.keys != event.keys {
            self.keys = event.keys.clone();
            self.pop_started = Some(now);
            for key in &self.keys {
                self.pressed_amount.entry(key.id).or_insert(0.0);
            }
        }
        self.pressed = event.pressed_keys.iter().copied().collect();
        let current_ids: HashSet<u16> = self.keys.iter().map(|key| key.id).collect();
        self.pressed_amount.retain(|id, _| current_ids.contains(id));

        if event.all_released {
            self.hide_at = Some(now + HOLD_DURATION);
        }
    }

    fn on_status(&mut self, enabled: bool, mode: CaptureMode) {
        if !enabled {
            self.target_opacity = 0.0;
            self.hide_at = None;
            self.show_toast("pressedkeyboard Paused".to_string());
        } else {
            let label = match mode {
                CaptureMode::AllKeys => "All Keys",
                CaptureMode::ShortcutsOnly => "Shortcuts Only",
            };
            self.show_toast(format!("pressedkeyboard Active \u{00b7} {label}"));
        }
    }

    fn show_status_toast(&mut self) {
        let enabled = self
            .config
            .enabled
            .load(std::sync::atomic::Ordering::Relaxed);
        let mode = *self.config.mode.lock().unwrap();
        self.on_status(enabled, mode);
    }

    fn show_toast(&mut self, text: String) {
        self.toast = Some((text, Instant::now()));
    }

    /// Persist mode, anchor, enabled, and toggle shortcut to the registry.
    fn save_settings(&self) {
        settings::save(&settings::Settings {
            mode: *self.config.mode.lock().unwrap(),
            anchor: self.anchor.to_setting(),
            enabled: self
                .config
                .enabled
                .load(std::sync::atomic::Ordering::Relaxed),
            toggle: *self.config.toggle.lock().unwrap(),
        });
    }

    /// Advance animations. Returns true while another frame is needed.
    fn update(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        if let Some(hide_at) = self.hide_at {
            if now >= hide_at {
                self.target_opacity = 0.0;
                self.hide_at = None;
            }
        }
        if let Some((_, started)) = &self.toast {
            if now.duration_since(*started) >= TOAST_DURATION {
                self.toast = None;
            }
        }

        // Exponential smoothing, kept gentle for a low-profile feel.
        let fade = 1.0 - (-dt * 10.0).exp();
        self.opacity += (self.target_opacity - self.opacity) * fade;
        if (self.opacity - self.target_opacity).abs() < 0.01 {
            self.opacity = self.target_opacity;
        }

        let press_step = 1.0 - (-dt * 20.0).exp();
        let mut press_animating = false;
        for (key, amount) in self.pressed_amount.iter_mut() {
            let target = if self.pressed.contains(key) { 1.0 } else { 0.0 };
            *amount += (target - *amount) * press_step;
            if (*amount - target).abs() < 0.02 {
                *amount = target;
            } else {
                press_animating = true;
            }
        }

        // Keep the timer only while something is actually changing or a
        // deadline (hide / toast expiry) is pending. A settled pill during
        // the hold period still needs the hide deadline, but draw() skips
        // unchanged frames, so nothing flickers.
        let pop_active = self
            .pop_started
            .map(|started| started.elapsed().as_secs_f32() < 0.140)
            .unwrap_or(false);
        let pulse_active = self
            .pulse_started
            .map(|started| started.elapsed().as_secs_f32() < 0.140)
            .unwrap_or(false);
        self.opacity != self.target_opacity
            || press_animating
            || pop_active
            || pulse_active
            || self.toast.is_some()
            || self.hide_at.is_some()
    }

    fn pop_progress(&self) -> f32 {
        match self.pop_started {
            Some(started) => {
                let t = (started.elapsed().as_secs_f32() / 0.140).clamp(0.0, 1.0);
                1.0 - (1.0 - t).powi(4)
            }
            None => 1.0,
        }
    }

    fn pulse_scale(&self) -> f32 {
        match self.pulse_started {
            Some(started) => {
                let t = started.elapsed().as_secs_f32() / 0.140;
                if t >= 1.0 {
                    1.0
                } else if t < 0.45 {
                    1.0 + 0.012 * (t / 0.45)
                } else {
                    1.012 - 0.012 * ((t - 0.45) / 0.55)
                }
            }
            None => 1.0,
        }
    }
}

fn tick(window: HWND) {
    let needs_more = APP.with(|app| {
        app.borrow_mut()
            .as_mut()
            .map(|app| app.update())
            .unwrap_or(false)
    });
    // Reassert topmost at most once a second while visible, so fullscreen
    // or topmost apps cannot bury the overlay permanently, without
    // churning the z-order (and risking flicker) on every frame.
    let reassert_topmost = APP.with(|app| {
        let mut app = app.borrow_mut();
        match app.as_mut() {
            Some(app) if app.opacity > 0.001 => {
                let due = app
                    .last_topmost
                    .map(|at| at.elapsed() >= Duration::from_secs(1))
                    .unwrap_or(true);
                if due {
                    app.last_topmost = Some(Instant::now());
                }
                due
            }
            _ => false,
        }
    });
    if reassert_topmost {
        unsafe {
            let _ = SetWindowPos(
                window,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    draw(window);
    if !needs_more {
        APP.with(|app| {
            if let Some(app) = app.borrow_mut().as_mut() {
                app.timer_running = false;
            }
        });
        unsafe {
            let _ = KillTimer(window, TIMER_ID);
        }
    }
}

fn ensure_timer(window: HWND) {
    let should_start = APP.with(|app| {
        let mut app = app.borrow_mut();
        match app.as_mut() {
            Some(app) if !app.timer_running => {
                app.timer_running = true;
                app.last_frame = Instant::now();
                true
            }
            _ => false,
        }
    });
    if should_start {
        unsafe {
            SetTimer(window, TIMER_ID, 16, None);
        }
    }
}

fn draw(window: HWND) {
    APP.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(app) = cell.as_mut() else { return };
        let Some(renderer) = app.renderer.take() else {
            return;
        };

        // Quantize animation values so tiny per-frame changes neither
        // redraw nor shimmer: opacity in 0.01 steps, pop in 0.02 steps,
        // pressed amounts in 0.02 steps.
        let quantize = |value: f32, step: f32| (value / step).round() * step;
        let opacity = quantize(app.opacity, 0.01);
        let pop = quantize(app.pop_progress(), 0.02);
        let pulse = quantize(app.pulse_scale(), 0.002);
        let pressed_amount: HashMap<u16, f32> = app
            .pressed_amount
            .iter()
            .map(|(id, amount)| (*id, quantize(*amount, 0.02)))
            .collect();

        let toast = app.toast.as_ref().map(|(text, started)| {
            let elapsed = started.elapsed().as_secs_f32();
            let total = TOAST_DURATION.as_secs_f32();
            let raw_opacity = if elapsed < 0.2 {
                elapsed / 0.2
            } else if elapsed > total - 0.2 {
                ((total - elapsed) / 0.2).max(0.0)
            } else {
                1.0
            };
            let toast_opacity = quantize(raw_opacity, 0.02);
            (text.as_str(), toast_opacity, 4.0 * (1.0 - toast_opacity))
        });

        let frame_key = format!(
            "{:?}|{:?}|{:?}|{}|{:.2}|{:.2}|{:.3}|{:?}",
            app.keys
                .iter()
                .map(|key| (key.id, &key.label, &key.sub_label))
                .collect::<Vec<_>>(),
            {
                let mut ids: Vec<u16> = app.pressed.iter().copied().collect();
                ids.sort_unstable();
                ids
            },
            {
                let mut amounts: Vec<(u16, i32)> = pressed_amount
                    .iter()
                    .map(|(id, amount)| (*id, (amount * 50.0) as i32))
                    .collect();
                amounts.sort_unstable();
                amounts
            },
            app.repeat_count,
            opacity,
            pop,
            pulse,
            toast.map(|(text, toast_opacity, _)| (text, (toast_opacity * 50.0) as i32)),
        );
        if !app.force_draw && app.last_drawn.as_deref() == Some(frame_key.as_str()) {
            app.renderer = Some(renderer);
            return;
        }
        app.last_drawn = Some(frame_key);
        app.force_draw = false;

        let frame = Frame {
            keys: &app.keys,
            pressed: &app.pressed,
            pressed_amount: &pressed_amount,
            repeat_count: app.repeat_count,
            opacity,
            slide_y: 5.0 * (1.0 - opacity),
            pill_scale: (0.985 + 0.015 * opacity) * pulse,
            pop,
            toast,
        };
        renderer.draw(window, app.window_x, app.window_y, &frame);
        app.renderer = Some(renderer);
    });
}

/// Size and position the overlay for its anchor on the primary monitor's
/// work area, scaled for the window's DPI. Recreates the renderer surface
/// when the physical size changes.
fn position_window(window: HWND) {
    unsafe {
        let dpi = GetDpiForWindow(window).max(96);
        let scale = dpi as f32 / 96.0;
        let width = (LOGICAL_WIDTH * scale).round() as i32;
        let height = (LOGICAL_HEIGHT * scale).round() as i32;

        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            info.rcMonitor
        };

        let anchor = APP.with(|app| {
            app.borrow()
                .as_ref()
                .map(|app| app.anchor)
                .unwrap_or(Anchor::BottomCenter)
        });
        let margin_x = (36.0 * scale) as i32;
        let margin_bottom = (64.0 * scale) as i32;
        let x = match anchor {
            Anchor::BottomCenter => work.left + (work.right - work.left - width) / 2,
            Anchor::BottomLeft => work.left + margin_x,
            Anchor::BottomRight => work.right - width - margin_x,
        };
        let y = work.bottom - height - margin_bottom;

        let _ = SetWindowPos(window, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);

        APP.with(|cell| {
            if let Some(app) = cell.borrow_mut().as_mut() {
                app.window_x = x;
                app.window_y = y;
                app.force_draw = true;
                match app.renderer.as_mut() {
                    Some(renderer) => renderer.resize(width, height, scale),
                    None => {
                        app.renderer = Renderer::new(width, height, scale).ok();
                    }
                }
            }
        });
    }
}

/// The app icon, drawn in code at startup (no .ico file, no build step):
/// a light keycap with a "P" on a dark rounded square, 32x32. Created once
/// and cached; falls back to the default Windows app icon on any failure.
fn app_icon() -> HICON {
    use std::sync::OnceLock;
    static ICON: OnceLock<isize> = OnceLock::new();
    let handle = *ICON.get_or_init(|| unsafe {
        create_keycap_icon()
            .map(|icon| icon.0 as isize)
            .unwrap_or_else(|| {
                LoadIconW(None, IDI_APPLICATION)
                    .map(|icon| icon.0 as isize)
                    .unwrap_or(0)
            })
    });
    HICON(handle as *mut core::ffi::c_void)
}

unsafe fn create_keycap_icon() -> Option<HICON> {
    const SIZE: i32 = 32;
    // Pixels in BGRA order, top row first.
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    let mut set_pixel = |x: i32, y: i32, b: u8, g: u8, r: u8| {
        let offset = ((y * SIZE + x) * 4) as usize;
        pixels[offset] = b;
        pixels[offset + 1] = g;
        pixels[offset + 2] = r;
        pixels[offset + 3] = 255;
    };
    // True when (x, y) is inside a rounded rectangle.
    let in_rounded = |x: i32, y: i32, left: i32, top: i32, right: i32, bottom: i32, radius: i32| {
        if x < left || x >= right || y < top || y >= bottom {
            return false;
        }
        let corner_x = if x < left + radius {
            left + radius
        } else if x >= right - radius {
            right - radius - 1
        } else {
            x
        };
        let corner_y = if y < top + radius {
            top + radius
        } else if y >= bottom - radius {
            bottom - radius - 1
        } else {
            y
        };
        let dx = x - corner_x;
        let dy = y - corner_y;
        dx * dx + dy * dy <= radius * radius
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            if in_rounded(x, y, 1, 1, 31, 31, 7) {
                set_pixel(x, y, 33, 30, 28); // dark background
            }
            if in_rounded(x, y, 6, 5, 26, 25, 4) {
                set_pixel(x, y, 247, 244, 242); // light keycap face
            }
            if in_rounded(x, y, 6, 23, 26, 28, 3) {
                set_pixel(x, y, 173, 163, 154); // keycap bottom lip
            }
        }
    }
    // Letter "P", 5x7 bitmap scaled by 2, centered on the keycap.
    let letter_p = [
        0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
    ];
    for (row, bits) in letter_p.iter().enumerate() {
        for col in 0..5 {
            if bits & (1 << (4 - col)) != 0 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        set_pixel(11 + col * 2 + dx, 8 + row as i32 * 2 + dy, 33, 30, 28);
                    }
                }
            }
        }
    }

    // 1bpp mask: bit set = transparent. Rows are padded to 16-bit words,
    // so 32 pixels = 4 bytes per row.
    let mut mask = vec![0u8; (SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let alpha = pixels[((y * SIZE + x) * 4 + 3) as usize];
            if alpha == 0 {
                mask[(y * 4 + x / 8) as usize] |= 1 << (7 - x % 8);
            }
        }
    }

    let color_bitmap = CreateBitmap(
        SIZE,
        SIZE,
        1,
        32,
        Some(pixels.as_ptr() as *const core::ffi::c_void),
    );
    let mask_bitmap = CreateBitmap(
        SIZE,
        SIZE,
        1,
        1,
        Some(mask.as_ptr() as *const core::ffi::c_void),
    );
    if color_bitmap.is_invalid() || mask_bitmap.is_invalid() {
        return None;
    }
    let info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bitmap,
        hbmColor: color_bitmap,
    };
    let icon = CreateIconIndirect(&info).ok();
    // The icon copies the bitmaps; ours can be deleted right away.
    let _ = DeleteObject(HGDIOBJ(color_bitmap.0));
    let _ = DeleteObject(HGDIOBJ(mask_bitmap.0));
    icon
}

fn tray_icon_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        ..Default::default()
    };
    data.hIcon = app_icon();
    let tip: Vec<u16> = "pressedkeyboard \u{2014} Keystroke Overlay"
        .encode_utf16()
        .collect();
    for (slot, ch) in data.szTip.iter_mut().zip(tip.iter()) {
        *slot = *ch;
    }
    data
}

fn add_tray_icon(window: HWND) {
    unsafe {
        let data = tray_icon_data(window);
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

fn remove_tray_icon(window: HWND) {
    unsafe {
        let data = tray_icon_data(window);
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

fn show_tray_menu(window: HWND) {
    // Read current state, then release the borrow: TrackPopupMenu runs a
    // modal loop that can re-enter window_proc (timer messages).
    let (enabled, mode, anchor, toggle) = APP.with(|app| {
        let app = app.borrow();
        match app.as_ref() {
            Some(app) => (
                app.config
                    .enabled
                    .load(std::sync::atomic::Ordering::Relaxed),
                *app.config.mode.lock().unwrap(),
                app.anchor,
                *app.config.toggle.lock().unwrap(),
            ),
            None => (
                true,
                CaptureMode::ShortcutsOnly,
                Anchor::BottomCenter,
                ToggleShortcut::DEFAULT,
            ),
        }
    });

    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let toggle_text = if enabled {
            format!("Pause / Resume overlay ({})", toggle.label())
        } else {
            format!("Resume overlay ({})", toggle.label())
        };
        let toggle_label: Vec<u16> = toggle_text
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE, PCWSTR(toggle_label.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if mode == CaptureMode::ShortcutsOnly {
                    MF_CHECKED
                } else {
                    Default::default()
                },
            MENU_MODE_SHORTCUTS,
            w!("Mode: Shortcuts Only (Default)"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if mode == CaptureMode::AllKeys {
                    MF_CHECKED
                } else {
                    Default::default()
                },
            MENU_MODE_ALL,
            w!("Mode: All Keys"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        for (id, item_anchor, label) in [
            (
                MENU_ANCHOR_CENTER,
                Anchor::BottomCenter,
                w!("Position: Bottom Center"),
            ),
            (
                MENU_ANCHOR_LEFT,
                Anchor::BottomLeft,
                w!("Position: Bottom Left"),
            ),
            (
                MENU_ANCHOR_RIGHT,
                Anchor::BottomRight,
                w!("Position: Bottom Right"),
            ),
        ] {
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if anchor == item_anchor {
                        MF_CHECKED
                    } else {
                        Default::default()
                    },
                id,
                label,
            );
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_CHANGE_SHORTCUT,
            w!("Change toggle shortcut..."),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_RESET_SHORTCUT,
            w!("Reset toggle shortcut (Win+Shift+K)"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if settings::autostart_enabled() {
                    MF_CHECKED
                } else {
                    Default::default()
                },
            MENU_AUTOSTART,
            w!("Launch at startup"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_START_MENU_SHORTCUT,
            if start_menu_shortcut_path().is_some_and(|path| path.exists()) {
                w!("Remove Start Menu shortcut")
            } else {
                w!("Create Start Menu shortcut")
            },
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));

        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        // Required so the menu closes when clicking elsewhere.
        let _ = SetForegroundWindow(window);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            cursor.x,
            cursor.y,
            0,
            window,
            None,
        );
        let _ = PostMessageW(window, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        if command.0 != 0 {
            apply_menu_command(window, command.0 as usize);
        }
    }
}

fn apply_menu_command(window: HWND, command: usize) {
    match command {
        MENU_TOGGLE => {
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    let prev = app
                        .config
                        .enabled
                        .load(std::sync::atomic::Ordering::Relaxed);
                    app.config
                        .enabled
                        .store(!prev, std::sync::atomic::Ordering::Relaxed);
                    app.save_settings();
                    app.show_status_toast();
                }
            });
        }
        MENU_MODE_SHORTCUTS | MENU_MODE_ALL => {
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    *app.config.mode.lock().unwrap() = if command == MENU_MODE_ALL {
                        CaptureMode::AllKeys
                    } else {
                        CaptureMode::ShortcutsOnly
                    };
                    app.save_settings();
                    app.show_status_toast();
                }
            });
        }
        MENU_ANCHOR_CENTER | MENU_ANCHOR_LEFT | MENU_ANCHOR_RIGHT => {
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    app.anchor = match command {
                        MENU_ANCHOR_LEFT => Anchor::BottomLeft,
                        MENU_ANCHOR_RIGHT => Anchor::BottomRight,
                        _ => Anchor::BottomCenter,
                    };
                    app.save_settings();
                }
            });
            position_window(window);
        }
        MENU_CHANGE_SHORTCUT => {
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    app.config
                        .capturing_shortcut
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    app.show_toast("Press new toggle shortcut (Esc to cancel)".to_string());
                }
            });
        }
        MENU_RESET_SHORTCUT => {
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    *app.config.toggle.lock().unwrap() = ToggleShortcut::DEFAULT;
                    app.save_settings();
                    app.show_toast(format!(
                        "Toggle shortcut: {}",
                        ToggleShortcut::DEFAULT.label()
                    ));
                }
            });
        }
        MENU_AUTOSTART => {
            let target = !settings::autostart_enabled();
            let ok = settings::set_autostart(target);
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    app.show_toast(
                        if ok && target {
                            "Launch at startup: on"
                        } else if ok {
                            "Launch at startup: off"
                        } else {
                            "Launch at startup: failed"
                        }
                        .to_string(),
                    );
                }
            });
        }
        MENU_START_MENU_SHORTCUT => {
            let exists = start_menu_shortcut_path().is_some_and(|path| path.exists());
            let (ok, message) = if exists {
                (remove_start_menu_shortcut(), "Start Menu shortcut removed")
            } else {
                (create_start_menu_shortcut(), "Start Menu shortcut created")
            };
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    app.show_toast(
                        if ok {
                            message
                        } else {
                            "Start Menu shortcut failed"
                        }
                        .to_string(),
                    );
                }
            });
        }
        MENU_QUIT => {
            unsafe {
                let _ = DestroyWindow(window);
            }
            return;
        }
        _ => return,
    }
    ensure_timer(window);
    draw(window);
}


/// Create (or replace) a Start Menu shortcut pointing at this exe, so the
/// app can be launched from Start search and Win+R by name. Per-user
/// Programs folder, no admin rights needed.
fn create_start_menu_shortcut() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(link_path) = start_menu_shortcut_path() else {
        return false;
    };
    let exe_wide: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let dir_wide: Vec<u16> = exe
        .parent()
        .map(|dir| dir.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let link_wide: Vec<u16> = link_path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        if link.SetPath(PCWSTR(exe_wide.as_ptr())).is_err() {
            return false;
        }
        let _ = link.SetWorkingDirectory(PCWSTR(dir_wide.as_ptr()));
        let _ = link.SetDescription(w!("Windows overlay that shows pressed keys and shortcuts as keycaps."));
        let Ok(file) = windows::core::Interface::cast::<IPersistFile>(&link) else {
            return false;
        };
        file.Save(PCWSTR(link_wide.as_ptr()), TRUE).is_ok()
    }
}


fn start_menu_shortcut_path() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        std::path::PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs\\pressedkeyboard.lnk"),
    )
}

fn remove_start_menu_shortcut() -> bool {
    let Some(path) = start_menu_shortcut_path() else {
        return false;
    };
    std::fs::remove_file(path).is_ok()
}
