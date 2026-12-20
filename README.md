# pressedkeyboard

A small Windows keystroke overlay: pressed keys and shortcuts appear as
keycaps at the bottom of the screen. One exe, no installer, no WebView2.
Windows 10/11, 64-bit.

Native Win32 + Direct2D/DirectWrite, written in Rust. No Electron, no
Node, no runtime dependencies.

## Features

- Shortcuts Only mode (default): shows `Ctrl+C`, `Alt+Tab`, `Win+R` and
  special keys, not plain typing.
- All Keys mode: shows everything, with letter case (`a` vs `A`).
- Proper labels for CapsLock, media/volume, numpad, navigation and IME keys.
- Dual-legend keycaps: Shift+1 shows `[! over 1]`, resolved from your
  keyboard layout.
- Repeat badge, status toast, bottom left/center/right anchors.
- Click-through, always on top, never steals focus.
- Tray icon and menu; toggle pause with `Ctrl+Shift+O`.

## Keyboard support

![Keyboard support map](docs/keyboard-support.svg)

Full detailed version: [`docs/keyboard-support.html`](docs/keyboard-support.html)

## Build

```powershell
cargo build --release
```
