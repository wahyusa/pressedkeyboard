# pressedkeyboard v0.1.0

A small Windows keystroke overlay: pressed keys and shortcuts appear as
keycaps at the bottom of the screen. One exe, no installer, no WebView2.

## Install

1. Download `pressedkeyboard-v0.1.0-windows-x64.zip` below.
2. Unzip it anywhere and run `pressedkeyboard.exe`.
3. Windows SmartScreen will warn because the exe is not code-signed yet:
   click **More info → Run anyway** if you trust this build. You can verify
   the download against `SHA256SUMS.txt`.

Requires Windows 10 or 11, 64-bit.

## Use

- **Shortcuts Only** mode (default) shows combos like `Ctrl+C`, `Alt+Tab`,
  `Win+R`, `Shift+!` and special keys, but not plain typing.
- **All Keys** mode shows everything, with letter case (`a` vs `A`).
- Switch mode and bottom anchor (left / center / right) from the tray icon.
- `Ctrl+Shift+O` pauses/resumes. Double-click the tray icon does the same.
- Quit from the tray menu. Only one copy runs at a time; launching it again
  does nothing while it is already running.

## Known limitations

- The **Fn key itself cannot be shown**: laptop firmware handles it before
  Windows sees anything. Fn combos that emit standard keys (for example
  Fn+F1 → `Mute`, Fn+F2/F3 → `Vol-`/`Vol+`) are shown as those keys. Some Fn
  combos are handled entirely by the vendor driver and emit no key at all,
  so nothing appears for them.
- `Ctrl+Alt+Del` and `Win+L` are handled by Windows and cannot be captured.
- The exe is unsigned (see SmartScreen note above).

## License

Mozilla Public License 2.0 (MPL-2.0). The `windows` crate dependency is
MIT OR Apache-2.0.
