# pressedkeyboard

A small Windows keystroke overlay: pressed keys and shortcuts appear as
keycaps at the bottom of the screen. One exe, no installer, no WebView2.
Windows 10/11, 64-bit.

Native Win32 + Direct2D/DirectWrite, written in Rust. No Electron, no
Node, no runtime dependencies.

Current state: scaffold. A topmost borderless Win32 window with a message
loop, proving the crate and CI compile and produce a standalone
`pressedkeyboard.exe`. Right-click the window to close.

Planned, in order:

1. Layered transparent click-through overlay with per-pixel alpha.
2. Direct2D + DirectWrite keycap rendering and animation.
3. Keyboard capture for shortcuts and special keys.
4. Tray icon and menu via `Shell_NotifyIcon` / `TrackPopupMenu`.

## Build

```powershell
cargo build --release
```
