// RIDEV_INPUTSINK, Shortcuts Only default with AltGr filtering, All Keys
// mode, and the Ctrl+Shift+O toggle. Only the output changed: instead of
// WM_APP_INPUT to the overlay window so its message loop wakes up.

use std::collections::BTreeSet;
use std::mem::size_of;
use std::sync::mpsc::Sender;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F24, VK_HOME, VK_INSERT,
    VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RCONTROL,
    VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEKEYBOARD,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, PostMessageW, RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG,
    RI_KEY_BREAK, RI_KEY_E0, WM_APP, WM_INPUT, WNDCLASSW,
};

pub const WM_APP_INPUT: u32 = WM_APP + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    ShortcutsOnly,
    AllKeys,
}

pub struct SharedConfig {
    pub enabled: AtomicBool,
    pub mode: Mutex<CaptureMode>,
}

impl SharedConfig {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            mode: Mutex::new(CaptureMode::ShortcutsOnly),
        }
    }
}

#[derive(Clone, Debug)]
pub struct KeyEvent {
    /// Current chord keys in display order (modifiers first, then main key).
    pub keys: Vec<String>,
    /// Subset of keys that are physically held down right now.
    pub pressed_keys: Vec<String>,
    /// True if this update was triggered by a key-down (vs key-up).
    pub is_down: bool,
    /// True if all keys in the chord have been released.
    pub all_released: bool,
}

pub enum InputEvent {
    Key(KeyEvent),
    Status { enabled: bool, mode: CaptureMode },
}

struct ListenerState {
    sender: Sender<InputEvent>,
    overlay_window: isize,
    config: Arc<SharedConfig>,
    held_vkeys: Mutex<BTreeSet<u16>>,
    last_chord: Mutex<Vec<String>>,
}

impl ListenerState {
    fn send(&self, event: InputEvent) {
        let _ = self.sender.send(event);
        unsafe {
            let _ = PostMessageW(
                HWND(self.overlay_window as *mut _),
                WM_APP_INPUT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

static LISTENER_STATE: OnceLock<ListenerState> = OnceLock::new();

pub fn start_listener(sender: Sender<InputEvent>, overlay_window: HWND, config: Arc<SharedConfig>) {
    let _ = LISTENER_STATE.set(ListenerState {
        sender,
        overlay_window: overlay_window.0 as isize,
        config,
        held_vkeys: Mutex::new(BTreeSet::new()),
        last_chord: Mutex::new(Vec::new()),
    });
    std::thread::spawn(|| unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name: Vec<u16> = "pressedkeyboardRawInputWindow\0".encode_utf16().collect();

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = match CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        let rid = RAWINPUTDEVICE {
            usUsagePage: 0x01, // Generic Desktop Controls
            usUsage: 0x06,     // Keyboard
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };

        if RegisterRawInputDevices(&[rid], size_of::<RAWINPUTDEVICE>() as u32).is_err() {
            return;
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        handle_raw_input(HRAWINPUT(lparam.0 as *mut _));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_raw_input(hraw: HRAWINPUT) {
    let mut size: u32 = 0;
    let header_size = size_of::<RAWINPUTHEADER>() as u32;
    if GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) != 0 || size == 0 {
        return;
    }

    let mut buffer = vec![0u8; size as usize];
    let read = GetRawInputData(
        hraw,
        RID_INPUT,
        Some(buffer.as_mut_ptr() as *mut _),
        &mut size,
        header_size,
    );
    if read == u32::MAX {
        return;
    }

    let raw = &*(buffer.as_ptr() as *const RAWINPUT);
    if raw.header.dwType != RIM_TYPEKEYBOARD.0 {
        return;
    }

    let kb = raw.data.keyboard;
    let raw_vk = kb.VKey;
    if raw_vk == 0xFF || raw_vk == 0 {
        return;
    }

    let is_up = (kb.Flags & RI_KEY_BREAK as u16) != 0;
    let is_e0 = (kb.Flags & RI_KEY_E0 as u16) != 0;
    let vk = normalize_vk(raw_vk, kb.MakeCode, is_e0);

    let Some(state) = LISTENER_STATE.get() else {
        return;
    };

    let mut held = state.held_vkeys.lock().unwrap();
    if is_up {
        held.remove(&vk);
    } else {
        // Ignore OS key-repeat flooding for already-held modifiers
        if is_modifier(vk) && held.contains(&vk) {
            return;
        }
        held.insert(vk);
    }

    // Global toggle hotkey: Ctrl + Shift + O
    if !is_up && vk == b'O' as u16 && has_ctrl(&held) && has_shift(&held) && !has_alt(&held) {
        let prev = state.config.enabled.load(Ordering::Relaxed);
        let next = !prev;
        state.config.enabled.store(next, Ordering::Relaxed);
        let mode = *state.config.mode.lock().unwrap();
        state.send(InputEvent::Status {
            enabled: next,
            mode,
        });
        return;
    }

    if !state.config.enabled.load(Ordering::Relaxed) {
        return;
    }

    let mode = *state.config.mode.lock().unwrap();
    let active_display = build_display_keys(&held);

    if is_up {
        let last = state.last_chord.lock().unwrap().clone();
        if last.is_empty() {
            return;
        }
        let all_released = active_display.is_empty();
        let payload = KeyEvent {
            keys: last,
            pressed_keys: active_display,
            is_down: false,
            all_released,
        };
        state.send(InputEvent::Key(payload));
        return;
    }

    // Decide whether this key-down should be displayed.
    let should_show = match mode {
        CaptureMode::AllKeys => true,
        CaptureMode::ShortcutsOnly => should_show_in_shortcuts_mode(vk, &held),
    };

    if !should_show {
        return;
    }

    *state.last_chord.lock().unwrap() = active_display.clone();

    let payload = KeyEvent {
        keys: active_display.clone(),
        pressed_keys: active_display,
        is_down: true,
        all_released: false,
    };
    state.send(InputEvent::Key(payload));
}

fn normalize_vk(vk: u16, make_code: u16, is_e0: bool) -> u16 {
    match VIRTUAL_KEY(vk) {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => VK_SHIFT.0,
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => VK_CONTROL.0,
        VK_MENU | VK_LMENU | VK_RMENU => VK_MENU.0,
        VK_LWIN | VK_RWIN => VK_LWIN.0,
        _ => {
            let _ = (make_code, is_e0);
            vk
        }
    }
}

fn is_modifier(vk: u16) -> bool {
    matches!(
        VIRTUAL_KEY(vk),
        VK_CONTROL | VK_SHIFT | VK_MENU | VK_LWIN | VK_RWIN
    )
}

fn has_ctrl(held: &BTreeSet<u16>) -> bool {
    held.contains(&VK_CONTROL.0)
}

fn has_alt(held: &BTreeSet<u16>) -> bool {
    held.contains(&VK_MENU.0)
}

fn has_shift(held: &BTreeSet<u16>) -> bool {
    held.contains(&VK_SHIFT.0)
}

fn has_win(held: &BTreeSet<u16>) -> bool {
    held.contains(&VK_LWIN.0)
}

fn is_standalone_special_key(vk: u16) -> bool {
    if vk >= VK_F1.0 && vk <= VK_F24.0 {
        return true;
    }
    matches!(
        VIRTUAL_KEY(vk),
        VK_ESCAPE
            | VK_RETURN
            | VK_TAB
            | VK_BACK
            | VK_DELETE
            | VK_INSERT
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_LEFT
            | VK_RIGHT
            | VK_UP
            | VK_DOWN
            | VK_SNAPSHOT
    )
}

/// Checks if a key produces a printable character under the active foreground layout
/// without mutating dead-key state (wFlags = 0x4). Helps avoid misclassifying AltGr typing.
unsafe fn produces_printable_char(vk: u16, held: &BTreeSet<u16>) -> bool {
    let fg = GetForegroundWindow();
    let tid = GetWindowThreadProcessId(fg, None);
    let hkl = GetKeyboardLayout(tid);

    let mut key_state = [0u8; 256];
    if has_shift(held) {
        key_state[VK_SHIFT.0 as usize] = 0x80;
    }
    if has_ctrl(held) {
        key_state[VK_CONTROL.0 as usize] = 0x80;
    }
    if has_alt(held) {
        key_state[VK_MENU.0 as usize] = 0x80;
    }

    let scan = MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, hkl);
    let mut out = [0u16; 8];
    let count = ToUnicodeEx(vk as u32, scan, &key_state, &mut out, 0x4, hkl);
    if count > 0 {
        if let Some(ch) = char::from_u32(out[0] as u32) {
            return !ch.is_control();
        }
    }
    false
}

unsafe fn should_show_in_shortcuts_mode(vk: u16, held: &BTreeSet<u16>) -> bool {
    // Always show modifiers immediately so held state animates live, except standalone Shift.
    if is_modifier(vk) {
        return vk != VK_SHIFT.0 || has_ctrl(held) || has_alt(held) || has_win(held);
    }

    // Standalone navigation / function keys are always useful in tutorials.
    if is_standalone_special_key(vk) {
        return true;
    }

    // Command modifier held (Ctrl, Alt, or Win).
    let has_cmd_mod = has_ctrl(held) || has_alt(held) || has_win(held);
    if !has_cmd_mod {
        return false;
    }

    // Filter out AltGr (Ctrl + Alt producing a printable symbol like @ or €).
    if has_ctrl(held) && has_alt(held) && !has_win(held) && produces_printable_char(vk, held) {
        return false;
    }

    true
}

fn build_display_keys(held: &BTreeSet<u16>) -> Vec<String> {
    let mut out = Vec::new();
    if has_ctrl(held) {
        out.push("Ctrl".to_string());
    }
    if has_win(held) {
        out.push("Win".to_string());
    }
    if has_alt(held) {
        out.push("Alt".to_string());
    }
    if has_shift(held) {
        out.push("Shift".to_string());
    }
    for &vk in held {
        if !is_modifier(vk) {
            out.push(vk_to_label(vk));
        }
    }
    out
}

fn vk_to_label(vk: u16) -> String {
    if (b'A' as u16..=b'Z' as u16).contains(&vk) || (b'0' as u16..=b'9' as u16).contains(&vk) {
        return (vk as u8 as char).to_string();
    }
    if vk >= VK_F1.0 && vk <= VK_F24.0 {
        return format!("F{}", vk - VK_F1.0 + 1);
    }
    match VIRTUAL_KEY(vk) {
        VK_ESCAPE => "Esc".into(),
        VK_RETURN => "Enter".into(),
        VK_TAB => "Tab".into(),
        VK_SPACE => "Space".into(),
        VK_BACK => "Backspace".into(),
        VK_DELETE => "Del".into(),
        VK_INSERT => "Ins".into(),
        VK_HOME => "Home".into(),
        VK_END => "End".into(),
        VK_PRIOR => "PgUp".into(),
        VK_NEXT => "PgDn".into(),
        VK_LEFT => "←".into(),
        VK_RIGHT => "→".into(),
        VK_UP => "↑".into(),
        VK_DOWN => "↓".into(),
        VK_SNAPSHOT => "PrtSc".into(),
        _ => match vk {
            0xBA => ";".into(),
            0xBB => "=".into(),
            0xBC => ",".into(),
            0xBD => "-".into(),
            0xBE => ".".into(),
            0xBF => "/".into(),
            0xC0 => "`".into(),
            0xDB => "[".into(),
            0xDC => "\\".into(),
            0xDD => "]".into(),
            0xDE => "'".into(),
            _ => format!("K{:02X}", vk),
        },
    }
}
