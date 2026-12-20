# pressedkeyboard v0.2.0

A small Windows keystroke overlay: pressed keys and shortcuts appear as
keycaps at the bottom of the screen. One exe, no installer, no WebView2.

## What's new

- **Persistent settings**: mode, anchor, enabled state, and toggle shortcut
  survive quit/relaunch. Stored in the registry at
  `HKCU\Software\pressedkeyboard` (DWORD values only, no config file or
  folder). Delete that key to reset everything to defaults.
- **New default toggle shortcut: `Win+Shift+K`**. The old default conflicted
  with Chrome's Bookmark Manager and VS Code's Go to Symbol.
- **Customizable toggle shortcut**: tray → **Change toggle shortcut...**,
  then press the new chord (at least one of Ctrl/Alt/Shift/Win; Esc
  cancels). Tray → **Reset toggle shortcut** restores `Win+Shift+K`.

## Install

1. Download `pressedkeyboard-v0.2.0-windows-x64.zip` below.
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
- `Win+Shift+K` pauses/resumes. Double-click the tray icon does the same.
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
