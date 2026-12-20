// Keyboard listener. Capture uses a WH_KEYBOARD_LL
// low-level hook instead of Raw Input: shell-handled combinations such as
// Alt+Tab and Win+R are never delivered to a RIDEV_INPUTSINK listener, but
// the hook sees them. The combination logic is unchanged: Shortcuts Only default
// with AltGr filtering, All Keys mode, and a configurable toggle shortcut
// (default Win+Shift+K). Output
// is InputEvent values over a channel plus a WM_APP_INPUT post to the
// overlay window so its message loop wakes up.

use std::collections::BTreeSet;
use std::sync::mpsc::Sender;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
    VK_ACCEPT, VK_ADD, VK_APPS, VK_BACK, VK_BROWSER_BACK, VK_BROWSER_FAVORITES, VK_BROWSER_FORWARD,
    VK_BROWSER_HOME, VK_BROWSER_REFRESH, VK_BROWSER_SEARCH, VK_BROWSER_STOP, VK_CAPITAL, VK_CLEAR,
    VK_CONTROL, VK_CONVERT, VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_EXECUTE, VK_F1, VK_F24, VK_FINAL, VK_HELP, VK_HOME, VK_INSERT, VK_JUNJA, VK_KANA, VK_KANJI,
    VK_LAUNCH_APP1, VK_LAUNCH_APP2, VK_LAUNCH_MAIL, VK_LAUNCH_MEDIA_SELECT, VK_LCONTROL, VK_LEFT,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
    VK_MEDIA_STOP, VK_MENU, VK_MODECHANGE, VK_MULTIPLY, VK_NEXT, VK_NONCONVERT, VK_NUMLOCK,
    VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7,
    VK_NUMPAD8, VK_NUMPAD9, VK_PAUSE, VK_PRINT, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SCROLL, VK_SELECT, VK_SEPARATOR, VK_SHIFT, VK_SLEEP,
    VK_SNAPSHOT, VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE,
    VK_VOLUME_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    PostMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT,
    LLKHF_UP, MSG, WH_KEYBOARD_LL, WM_APP,
};

pub const WM_APP_INPUT: u32 = WM_APP + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    ShortcutsOnly,
    AllKeys,
}

pub const MOD_CTRL: u32 = 1;
pub const MOD_ALT: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

/// The pause/resume shortcut: a modifier bitmask plus one non-modifier
/// virtual key. Default is Win+Shift+K, chosen because Ctrl+Shift+O is
/// already claimed by Chrome (Bookmark Manager) and VS Code (Go to Symbol),
/// while Win+Shift+K has no documented Windows or common-app function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToggleShortcut {
    pub modifiers: u32,
    pub key: u16,
}

impl ToggleShortcut {
    pub const DEFAULT: Self = Self {
        modifiers: MOD_WIN | MOD_SHIFT,
        key: b'K' as u16,
    };

    pub fn is_valid(self) -> bool {
        self.modifiers != 0
            && self.modifiers & !(MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_WIN) == 0
            && self.key != 0
            && self.key <= 0xFE
            && !is_modifier(self.key)
            && !matches!(self.key, 0xA0..=0xA5)
    }

    pub fn label(self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.modifiers & MOD_CTRL != 0 {
            parts.push("Ctrl");
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win");
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt");
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift");
        }
        format!("{}+{}", parts.join("+"), vk_to_label(self.key))
    }
}

pub struct SharedConfig {
    pub enabled: AtomicBool,
    pub mode: Mutex<CaptureMode>,
    pub toggle: Mutex<ToggleShortcut>,
    /// True while waiting for the user to press a new toggle shortcut.
    pub capturing_shortcut: AtomicBool,
}

impl SharedConfig {
    pub fn new(enabled: bool, mode: CaptureMode, toggle: ToggleShortcut) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            mode: Mutex::new(mode),
            toggle: Mutex::new(toggle),
            capturing_shortcut: AtomicBool::new(false),
        }
    }
}

/// One keycap in a key combination. `id` is the normalized virtual-key code, stable
/// across label changes (e.g. releasing Shift while 1 is held), so pressed
/// state matching never depends on the rendered text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayKey {
    pub id: u16,
    /// Main legend: the produced symbol for dual-legend caps (e.g. "!"),
    /// otherwise the key name (e.g. "Ctrl", "A", "1").
    pub label: String,
    /// Smaller sub-legend under the main one for dual-legend caps, like a
    /// real keycap face: "!" over "1". None for single-legend caps.
    pub sub_label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct KeyEvent {
    /// Current combination keys in display order (modifiers first, then main key).
    pub keys: Vec<DisplayKey>,
    /// Ids of keys that are physically held down right now.
    pub pressed_keys: Vec<u16>,
    /// True if this update was triggered by a key-down (vs key-up).
    pub is_down: bool,
    /// True if all keys in the combination have been released.
    pub all_released: bool,
}

pub enum InputEvent {
    Key(KeyEvent),
    Status { enabled: bool, mode: CaptureMode },
    Toast(String),
    ShortcutCaptured(ToggleShortcut),
}

struct ListenerState {
    sender: Sender<InputEvent>,
    overlay_window: isize,
    config: Arc<SharedConfig>,
    held_vkeys: Mutex<BTreeSet<u16>>,
    last_combination: Mutex<Vec<DisplayKey>>,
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
        last_combination: Mutex::new(Vec::new()),
    });
    // Reconciliation thread: the hook never sees key-up events that happen
    // on the secure desktop (Win+L lock screen, Ctrl+Alt+Del screen), so
    // without this the combination would stay "held" forever after unlocking.
    // Every 250 ms, drop held keys that are no longer physically down.
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(250));
        unsafe { reconcile_held_keys() };
    });
    std::thread::spawn(|| unsafe {
        // WH_KEYBOARD_LL hooks are delivered to the installing thread, so
        // this thread must run a message loop for the hook to fire.
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hinstance, 0) {
            Ok(h) => h,
            Err(_) => return,
        };

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnhookWindowsHookEx(hook);
    });
}

/// True while the key is physically down right now. The held set stores
/// normalized modifiers, so check both left and right variants for those.
unsafe fn physically_down(vk: u16) -> bool {
    let variants: &[u16] = match VIRTUAL_KEY(vk) {
        VK_SHIFT => &[VK_LSHIFT.0, VK_RSHIFT.0],
        VK_CONTROL => &[VK_LCONTROL.0, VK_RCONTROL.0],
        VK_MENU => &[VK_LMENU.0, VK_RMENU.0],
        VK_LWIN => &[VK_LWIN.0, VK_RWIN.0],
        _ => &[vk],
    };
    // GetAsyncKeyState high bit = key is currently down. (The low bit is
    // toggle state for CapsLock/NumLock/ScrLk and must not be used here.)
    variants
        .iter()
        .any(|&code| GetAsyncKeyState(code as i32) < 0)
}

/// Drop held keys whose key-up was missed (secure desktop, lock screen)
/// and tell the overlay, exactly as if those key-ups had arrived.
unsafe fn reconcile_held_keys() {
    let Some(state) = LISTENER_STATE.get() else {
        return;
    };
    let mut held = state.held_vkeys.lock().unwrap();
    if held.is_empty() {
        return;
    }
    let stale: Vec<u16> = held
        .iter()
        .copied()
        .filter(|&vk| !physically_down(vk))
        .collect();
    if stale.is_empty() {
        return;
    }
    for vk in stale {
        held.remove(&vk);
    }
    emit_release_update(state, &held);
}

/// Forget all held keys at once (session lock/unlock, display change).
pub fn clear_held_state() {
    let Some(state) = LISTENER_STATE.get() else {
        return;
    };
    let mut held = state.held_vkeys.lock().unwrap();
    if held.is_empty() {
        return;
    }
    held.clear();
    unsafe { emit_release_update(state, &held) };
}

/// Send a key-up style update for the current held set, unless capturing
/// a shortcut or paused, where the overlay shows nothing anyway.
unsafe fn emit_release_update(state: &ListenerState, held: &BTreeSet<u16>) {
    if state.config.capturing_shortcut.load(Ordering::Relaxed)
        || !state.config.enabled.load(Ordering::Relaxed)
    {
        if held.is_empty() {
            state.last_combination.lock().unwrap().clear();
        }
        return;
    }
    let last = state.last_combination.lock().unwrap().clone();
    if last.is_empty() {
        return;
    }
    let active_display = build_display_keys(held);
    let all_released = active_display.is_empty();
    if all_released {
        state.last_combination.lock().unwrap().clear();
    }
    state.send(InputEvent::Key(KeyEvent {
        keys: last,
        pressed_keys: active_display.iter().map(|key| key.id).collect(),
        is_down: false,
        all_released,
    }));
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let is_up = (kb.flags.0 & LLKHF_UP.0) != 0;
        handle_key(kb.vkCode as u16, is_up);
    }
    // Always pass the event on; we only observe, never swallow keys.
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe fn handle_key(raw_vk: u16, is_up: bool) {
    if raw_vk == 0xFF || raw_vk == 0 {
        return;
    }

    let vk = normalize_vk(raw_vk);

    let Some(state) = LISTENER_STATE.get() else {
        return;
    };

    let mut held = state.held_vkeys.lock().unwrap();
    let was_held = held.contains(&vk);
    if is_up {
        held.remove(&vk);
    } else {
        // Ignore OS key-repeat flooding for already-held modifiers
        if is_modifier(vk) && was_held {
            return;
        }
        held.insert(vk);
    }

    // Capturing a new toggle shortcut: swallow everything so the combination is
    // not shown as overlay keys and cannot trigger the old toggle.
    if state.config.capturing_shortcut.load(Ordering::Relaxed) {
        if is_up || was_held || is_modifier(vk) {
            return;
        }
        if vk == VK_ESCAPE.0 {
            state
                .config
                .capturing_shortcut
                .store(false, Ordering::Relaxed);
            state.send(InputEvent::Toast("Shortcut change cancelled".to_string()));
            return;
        }
        let modifiers = modifier_mask(&held);
        if modifiers == 0 {
            state.send(InputEvent::Toast(
                "Shortcut needs Ctrl, Alt, Shift, or Win".to_string(),
            ));
            return;
        }
        let shortcut = ToggleShortcut { modifiers, key: vk };
        *state.config.toggle.lock().unwrap() = shortcut;
        state
            .config
            .capturing_shortcut
            .store(false, Ordering::Relaxed);
        state.send(InputEvent::ShortcutCaptured(shortcut));
        return;
    }

    // Global toggle shortcut (default Win+Shift+K): exact modifier set.
    let toggle = *state.config.toggle.lock().unwrap();
    if !is_up && !was_held && vk == toggle.key && modifier_mask(&held) == toggle.modifiers {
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
        let last = state.last_combination.lock().unwrap().clone();
        if last.is_empty() {
            return;
        }
        let all_released = active_display.is_empty();
        let payload = KeyEvent {
            keys: last,
            pressed_keys: active_display.iter().map(|key| key.id).collect(),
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

    *state.last_combination.lock().unwrap() = active_display.clone();

    let payload = KeyEvent {
        pressed_keys: active_display.iter().map(|key| key.id).collect(),
        keys: active_display,
        is_down: true,
        all_released: false,
    };
    state.send(InputEvent::Key(payload));
}

fn normalize_vk(vk: u16) -> u16 {
    match VIRTUAL_KEY(vk) {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => VK_SHIFT.0,
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => VK_CONTROL.0,
        VK_MENU | VK_LMENU | VK_RMENU => VK_MENU.0,
        VK_LWIN | VK_RWIN => VK_LWIN.0,
        _ => vk,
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

/// Modifier bitmask of the currently held keys. Left/right variants are
/// already normalized into one code each by normalize_vk.
fn modifier_mask(held: &BTreeSet<u16>) -> u32 {
    let mut mask = 0;
    if has_ctrl(held) {
        mask |= MOD_CTRL;
    }
    if has_alt(held) {
        mask |= MOD_ALT;
    }
    if has_shift(held) {
        mask |= MOD_SHIFT;
    }
    if has_win(held) {
        mask |= MOD_WIN;
    }
    mask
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
            // Toggle/status keys and dedicated media/browser keys: users
            // expect these to show even without a command modifier.
            | VK_CAPITAL
            | VK_NUMLOCK
            | VK_SCROLL
            | VK_PAUSE
            | VK_APPS
            | VK_VOLUME_MUTE
            | VK_VOLUME_DOWN
            | VK_VOLUME_UP
            | VK_MEDIA_NEXT_TRACK
            | VK_MEDIA_PREV_TRACK
            | VK_MEDIA_STOP
            | VK_MEDIA_PLAY_PAUSE
            | VK_BROWSER_BACK
            | VK_BROWSER_FORWARD
            | VK_BROWSER_REFRESH
            | VK_BROWSER_STOP
            | VK_BROWSER_SEARCH
            | VK_BROWSER_FAVORITES
            | VK_BROWSER_HOME
            | VK_LAUNCH_MAIL
            | VK_LAUNCH_MEDIA_SELECT
            | VK_LAUNCH_APP1
            | VK_LAUNCH_APP2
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

unsafe fn build_display_keys(held: &BTreeSet<u16>) -> Vec<DisplayKey> {
    let mut out = Vec::new();
    let mut modifier = |id: u16, label: &str| {
        out.push(DisplayKey {
            id,
            label: label.to_string(),
            sub_label: None,
        });
    };
    if has_ctrl(held) {
        modifier(VK_CONTROL.0, "Ctrl");
    }
    if has_win(held) {
        modifier(VK_LWIN.0, "Win");
    }
    if has_alt(held) {
        modifier(VK_MENU.0, "Alt");
    }
    if has_shift(held) {
        modifier(VK_SHIFT.0, "Shift");
    }
    for &vk in held {
        if is_modifier(vk) {
            continue;
        }
        let mut base_label = vk_to_label(vk);
        // Letter case follows Shift XOR CapsLock, so All Keys mode shows
        // "a" vs "A" as typed. With Ctrl/Alt/Win held it stays uppercase
        // (Ctrl+A combination convention).
        if (b'A' as u16..=b'Z' as u16).contains(&vk)
            && !has_ctrl(held)
            && !has_alt(held)
            && !has_win(held)
        {
            let caps_lock_on = (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0;
            if has_shift(held) == caps_lock_on {
                base_label = base_label.to_lowercase();
            }
        }
        // Dual legend like a real keycap face: with Shift held, a digit or
        // punctuation key shows the produced symbol as the main legend and
        // the base key as the sub-legend (Shift + [! over 1]). Letters stay
        // single-legend. The symbol lookup uses Shift alone, so Ctrl+Shift+1
        // still shows the symbol.
        let dual = if has_shift(held) {
            shifted_symbol(vk, &base_label)
        } else {
            None
        };
        match dual {
            Some(symbol) => out.push(DisplayKey {
                id: vk,
                label: symbol.to_string(),
                sub_label: Some(base_label),
            }),
            None => out.push(DisplayKey {
                id: vk,
                label: base_label,
                sub_label: None,
            }),
        }
    }
    out
}

/// The single printable symbol Shift+key produces under the active
/// foreground layout, when it differs from the base label. Returns None for
/// letters, multi-char labels, dead keys, and keys whose shifted character
/// is the same as the base. wFlags = 0x4 avoids mutating dead-key state.
unsafe fn shifted_symbol(vk: u16, base_label: &str) -> Option<char> {
    let mut base_chars = base_label.chars();
    let base = base_chars.next()?;
    if base_chars.next().is_some() || base.is_ascii_alphabetic() {
        return None;
    }

    let fg = GetForegroundWindow();
    let tid = GetWindowThreadProcessId(fg, None);
    let hkl = GetKeyboardLayout(tid);

    let mut key_state = [0u8; 256];
    key_state[VK_SHIFT.0 as usize] = 0x80;
    key_state[VK_LSHIFT.0 as usize] = 0x80;

    let scan = MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, hkl);
    let mut out = [0u16; 8];
    let count = ToUnicodeEx(vk as u32, scan, &key_state, &mut out, 0x4, hkl);
    if count <= 0 {
        return None;
    }
    let text = String::from_utf16(&out[..count as usize]).ok()?;
    let mut chars = text.chars();
    let symbol = chars.next()?;
    if chars.next().is_some()
        || symbol == base
        || symbol.is_control()
        || symbol.is_alphabetic()
        || symbol.is_whitespace()
    {
        return None;
    }
    Some(symbol)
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
        VK_CAPITAL => "CapsLock".into(),
        VK_NUMLOCK => "NumLock".into(),
        VK_SCROLL => "ScrLk".into(),
        VK_PAUSE => "Pause".into(),
        VK_APPS => "Menu".into(),
        VK_CLEAR => "Clear".into(),
        VK_SELECT => "Select".into(),
        VK_PRINT => "Print".into(),
        VK_EXECUTE => "Exec".into(),
        VK_HELP => "Help".into(),
        VK_SLEEP => "Sleep".into(),
        VK_NUMPAD0 => "Num0".into(),
        VK_NUMPAD1 => "Num1".into(),
        VK_NUMPAD2 => "Num2".into(),
        VK_NUMPAD3 => "Num3".into(),
        VK_NUMPAD4 => "Num4".into(),
        VK_NUMPAD5 => "Num5".into(),
        VK_NUMPAD6 => "Num6".into(),
        VK_NUMPAD7 => "Num7".into(),
        VK_NUMPAD8 => "Num8".into(),
        VK_NUMPAD9 => "Num9".into(),
        VK_MULTIPLY => "Num*".into(),
        VK_ADD => "Num+".into(),
        VK_SEPARATOR => "Num,".into(),
        VK_SUBTRACT => "Num-".into(),
        VK_DECIMAL => "Num.".into(),
        VK_DIVIDE => "Num/".into(),
        VK_VOLUME_MUTE => "Mute".into(),
        VK_VOLUME_DOWN => "Vol-".into(),
        VK_VOLUME_UP => "Vol+".into(),
        VK_MEDIA_NEXT_TRACK => "Next".into(),
        VK_MEDIA_PREV_TRACK => "Prev".into(),
        VK_MEDIA_STOP => "Stop".into(),
        VK_MEDIA_PLAY_PAUSE => "Play/Pause".into(),
        VK_BROWSER_BACK => "BrowserBack".into(),
        VK_BROWSER_FORWARD => "BrowserFwd".into(),
        VK_BROWSER_REFRESH => "Refresh".into(),
        VK_BROWSER_STOP => "BrowserStop".into(),
        VK_BROWSER_SEARCH => "Search".into(),
        VK_BROWSER_FAVORITES => "Favorites".into(),
        VK_BROWSER_HOME => "BrowserHome".into(),
        VK_LAUNCH_MAIL => "Mail".into(),
        VK_LAUNCH_MEDIA_SELECT => "Media".into(),
        VK_LAUNCH_APP1 => "App1".into(),
        VK_LAUNCH_APP2 => "App2".into(),
        VK_KANA => "Kana".into(),
        VK_JUNJA => "Junja".into(),
        VK_FINAL => "Final".into(),
        VK_KANJI => "Kanji".into(),
        VK_CONVERT => "Convert".into(),
        VK_NONCONVERT => "NonConvert".into(),
        VK_ACCEPT => "Accept".into(),
        VK_MODECHANGE => "ModeChg".into(),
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
            0xDF => "OEM8".into(),
            0xE2 => "\\".into(), // OEM102, extra key on ISO layouts
            _ => format!("K{:02X}", vk),
        },
    }
}
