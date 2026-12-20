#![windows_subsystem = "windows"]

// pressedkeyboard, native Win32 version: no WebView2, no Node.
//
// - render.rs: Direct2D + DirectWrite drawing into a layered window.
// - This file: overlay window, animation state, tray icon and menu.
//
// The overlay is click-through, always on top, hidden from Alt+Tab and the
// taskbar, and never steals focus. Quit from the tray menu.
// Ctrl+Shift+O pauses/resumes. 64-bit only.

mod input;
mod render;

use input::{CaptureMode, InputEvent, KeyEvent, SharedConfig, WM_APP_INPUT};
use render::{Frame, Renderer, LOGICAL_HEIGHT, LOGICAL_WIDTH};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{
                GetDpiForWindow, SetProcessDpiAwarenessContext,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            Shell::{
                Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
                NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
                DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, LoadIconW,
                PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
                SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu,
                TranslateMessage, HWND_TOPMOST, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR,
                MF_STRING, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOW, TPM_BOTTOMALIGN,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
                WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDBLCLK,
                WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
            },
        },
    },
};

const WM_APP_TRAY: u32 = WM_APP + 2;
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Anchor {
    BottomCenter,
    BottomLeft,
    BottomRight,
}

struct App {
    config: Arc<SharedConfig>,
    receiver: Receiver<InputEvent>,
    renderer: Option<Renderer>,
    anchor: Anchor,
    window_x: i32,
    window_y: i32,

    keys: Vec<String>,
    pressed: HashSet<String>,
    pressed_amount: HashMap<String, f32>,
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
    taskbar_created_message: u32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = GetModuleHandleW(None).expect("GetModuleHandleW failed");
        let class_name: PCWSTR = w!("pressedkeyboardNativeWindow");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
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

        let config = Arc::new(SharedConfig::new());
        let (sender, receiver) = channel::<InputEvent>();

        APP.with(|app| {
            *app.borrow_mut() = Some(App {
                config: Arc::clone(&config),
                receiver,
                renderer: None,
                anchor: Anchor::BottomCenter,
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
                taskbar_created_message: RegisterWindowMessageW(w!("TaskbarCreated")),
            });
        });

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
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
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
                    InputEvent::Status { enabled, mode } => app.on_status(enabled, mode),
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
        let signature = event.keys.join("+");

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
                self.pressed_amount.entry(key.clone()).or_insert(0.0);
            }
        }
        self.pressed = event.pressed_keys.iter().cloned().collect();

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

        // Exponential smoothing approximates the CSS ease-out transitions.
        let fade = 1.0 - (-dt * 14.0).exp();
        self.opacity += (self.target_opacity - self.opacity) * fade;
        if (self.opacity - self.target_opacity).abs() < 0.005 {
            self.opacity = self.target_opacity;
        }

        let press_step = 1.0 - (-dt * 28.0).exp();
        for (key, amount) in self.pressed_amount.iter_mut() {
            let target = if self.pressed.contains(key) { 1.0 } else { 0.0 };
            *amount += (target - *amount) * press_step;
            if (*amount - target).abs() < 0.01 {
                *amount = target;
            }
        }

        self.opacity > 0.001
            || self.target_opacity > 0.0
            || self.toast.is_some()
            || self.hide_at.is_some()
    }

    fn pop_progress(&self) -> f32 {
        match self.pop_started {
            Some(started) => {
                let t = (started.elapsed().as_secs_f32() / 0.170).clamp(0.0, 1.0);
                1.0 - (1.0 - t).powi(4)
            }
            None => 1.0,
        }
    }

    fn pulse_scale(&self) -> f32 {
        match self.pulse_started {
            Some(started) => {
                let t = started.elapsed().as_secs_f32() / 0.180;
                if t >= 1.0 {
                    1.0
                } else if t < 0.45 {
                    1.0 + 0.035 * (t / 0.45)
                } else {
                    1.035 - 0.035 * ((t - 0.45) / 0.55)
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
    // Reassert topmost while visible so fullscreen/topmost apps and
    // virtual-desktop switches cannot bury the overlay permanently.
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

        let toast = app.toast.as_ref().map(|(text, started)| {
            let elapsed = started.elapsed().as_secs_f32();
            let total = TOAST_DURATION.as_secs_f32();
            let opacity = if elapsed < 0.2 {
                elapsed / 0.2
            } else if elapsed > total - 0.2 {
                ((total - elapsed) / 0.2).max(0.0)
            } else {
                1.0
            };
            (text.as_str(), opacity, 8.0 * (1.0 - opacity))
        });

        let frame = Frame {
            keys: &app.keys,
            pressed: &app.pressed,
            pressed_amount: &app.pressed_amount,
            repeat_count: app.repeat_count,
            opacity: app.opacity,
            slide_y: 12.0 * (1.0 - app.opacity),
            pill_scale: (0.96 + 0.04 * app.opacity) * app.pulse_scale(),
            pop: app.pop_progress(),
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

fn tray_icon_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        ..Default::default()
    };
    unsafe {
        data.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
    }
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
    let (enabled, mode, anchor) = APP.with(|app| {
        let app = app.borrow();
        match app.as_ref() {
            Some(app) => (
                app.config
                    .enabled
                    .load(std::sync::atomic::Ordering::Relaxed),
                *app.config.mode.lock().unwrap(),
                app.anchor,
            ),
            None => (true, CaptureMode::ShortcutsOnly, Anchor::BottomCenter),
        }
    });

    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let toggle_label = if enabled {
            w!("Pause / Resume HUD (Ctrl+Shift+O)")
        } else {
            w!("Resume HUD (Ctrl+Shift+O)")
        };
        let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE, toggle_label);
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
                w!("Anchor: Bottom Center"),
            ),
            (
                MENU_ANCHOR_LEFT,
                Anchor::BottomLeft,
                w!("Anchor: Bottom Left"),
            ),
            (
                MENU_ANCHOR_RIGHT,
                Anchor::BottomRight,
                w!("Anchor: Bottom Right"),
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
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit pressedkeyboard"));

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
                }
            });
            position_window(window);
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
