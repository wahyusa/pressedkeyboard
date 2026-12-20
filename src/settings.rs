// Persistent settings in the registry: HKCU\Software\pressedkeyboard,
// DWORD values only. No config file, no folder. Deleting that registry key
// resets everything to defaults. All failures are non-fatal: a value that
// cannot be read or is out of range falls back to its default.

use crate::input::{CaptureMode, ToggleShortcut};
use windows::core::w;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

pub struct Settings {
    pub mode: CaptureMode,
    /// 0 = bottom center, 1 = bottom left, 2 = bottom right.
    pub anchor: u32,
    pub enabled: bool,
    pub toggle: ToggleShortcut,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: CaptureMode::ShortcutsOnly,
            anchor: 0,
            enabled: true,
            toggle: ToggleShortcut::DEFAULT,
        }
    }
}

pub fn load() -> Settings {
    let defaults = Settings::default();
    let mode = match read_dword("Mode") {
        Some(1) => CaptureMode::AllKeys,
        _ => CaptureMode::ShortcutsOnly,
    };
    let anchor = match read_dword("Anchor") {
        Some(value @ 0..=2) => value,
        _ => defaults.anchor,
    };
    let enabled = match read_dword("Enabled") {
        Some(0) => false,
        Some(1) => true,
        _ => defaults.enabled,
    };
    let toggle = match (read_dword("ToggleModifiers"), read_dword("ToggleKey")) {
        (Some(modifiers), Some(key)) if key <= u16::MAX as u32 => {
            let candidate = ToggleShortcut {
                modifiers,
                key: key as u16,
            };
            if candidate.is_valid() {
                candidate
            } else {
                defaults.toggle
            }
        }
        _ => defaults.toggle,
    };
    Settings {
        mode,
        anchor,
        enabled,
        toggle,
    }
}

pub fn save(settings: &Settings) {
    write_dword(
        "Mode",
        match settings.mode {
            CaptureMode::ShortcutsOnly => 0,
            CaptureMode::AllKeys => 1,
        },
    );
    write_dword("Anchor", settings.anchor);
    write_dword("Enabled", u32::from(settings.enabled));
    write_dword("ToggleModifiers", settings.toggle.modifiers);
    write_dword("ToggleKey", u32::from(settings.toggle.key));
}

fn read_dword(name: &str) -> Option<u32> {
    let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut value: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\pressedkeyboard"),
            windows::core::PCWSTR(wide_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if result == ERROR_SUCCESS && size == std::mem::size_of::<u32>() as u32 {
        Some(value)
    } else {
        None
    }
}

fn write_dword(name: &str, value: u32) {
    let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            w!("Software\\pressedkeyboard"),
            windows::core::PCWSTR(wide_name.as_ptr()),
            REG_DWORD.0,
            Some(&value as *const u32 as *const core::ffi::c_void),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

const RUN_KEY: windows::core::PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

/// True if the Run registry value points at this exe. This is the standard
/// per-user "start with Windows" mechanism; no admin rights needed.
pub fn autostart_enabled() -> bool {
    let Some(exe) = current_exe_quoted() else {
        return false;
    };
    read_run_value().is_some_and(|value| value.eq_ignore_ascii_case(&exe))
}

pub fn set_autostart(enabled: bool) -> bool {
    if !enabled {
        let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("pressedkeyboard")) };
        return result == ERROR_SUCCESS;
    }
    let Some(exe) = current_exe_quoted() else {
        return false;
    };
    let wide: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            w!("pressedkeyboard"),
            REG_SZ.0,
            Some(wide.as_ptr() as *const core::ffi::c_void),
            (wide.len() * 2) as u32,
        )
    };
    result == ERROR_SUCCESS
}

fn current_exe_quoted() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\"", exe.display()))
}

fn read_run_value() -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size: u32 = (buffer.len() * 2) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            w!("pressedkeyboard"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// If launch-at-startup is on but points at an old exe location (the exe
/// was moved, or a package manager updated it into a new folder), point it
/// at the current exe. Does nothing when the option is off, which is the
/// default.
pub fn repair_autostart_path() {
    if read_run_value().is_some() && !autostart_enabled() {
        let _ = set_autostart(true);
    }
}
