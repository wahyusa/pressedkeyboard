# pressedkeyboard

A small Windows keystroke overlay: pressed keys and shortcuts appear as
keycaps at the bottom of the screen. One exe, no installer. Windows 10/11,
64-bit.

## Keyboard support

![Keyboard support map](docs/keyboard-support.svg)

Full detailed version: [`docs/keyboard-support.html`](docs/keyboard-support.html)

## Features

- Shortcuts Only mode (default): shows `Ctrl+C`, `Alt+Tab`, `Win+R`,
  `Shift+!` and special keys, not plain typing.
- All Keys mode: shows everything, with letter case (`a` vs `A`).
- Dual-legend keycaps: Shift+1 shows `[! over 1]`, resolved from your
  keyboard layout.
- Proper labels for CapsLock, media/volume, numpad, navigation and IME keys.
- Repeat badge (`×N`), status toast, bottom left/center/right positions.
- Click-through, always on top, never steals focus. Records fine in
  entire-screen capture.

## Install

### Scoop

```powershell
scoop bucket add pressedkeyboard https://github.com/wahyusa/pressedkeyboard
scoop install pressedkeyboard
```

Update with `scoop update pressedkeyboard`, remove with
`scoop uninstall pressedkeyboard`.

### Portable download

Get the exe from the
[latest release](https://github.com/wahyusa/pressedkeyboard/releases)
and run it. A zip of the same exe is attached too, for networks that
block exe downloads. This is a portable installation: there is no
installer, you choose where the exe lives and manage updates and removal
yourself. A permanent location such as
`%LOCALAPPDATA%\Programs\pressedkeyboard\` is recommended over Downloads.
Tray → **Create Start Menu shortcut** and **Launch at startup** make it
behave like an installed app. The exe is not code-signed yet, so
SmartScreen warns on first run: **More info → Run anyway**. Checksums are in
`SHA256SUMS.txt` on each release.

## Usage

- Tray icon: switch mode, switch position, pause/resume, change the toggle
  shortcut, launch at startup,
  create a Start Menu shortcut, quit.
- `Win+Shift+K`: pause/resume. Double-clicking the tray icon does the same.
  Change it via tray → **Change toggle shortcut...**, then press the new
  combination (needs at least one of Ctrl/Alt/Shift/Win; Esc cancels). Tray →
  **Reset toggle shortcut** restores `Win+Shift+K`.
- Settings (mode, position, enabled, toggle shortcut) persist across
  quit/relaunch in the registry at `HKCU\Software\pressedkeyboard`.
  No config file or folder. Delete that registry key to reset everything.
- Only one copy runs at a time; launching it again does nothing.
- Tray → **Launch at startup** registers the exe in the per-user Run
  registry key. Tray → **Create Start Menu shortcut** adds a Start Menu
  entry, so the app can be launched from Start search or Win+R by name.
  Both are off by default. If the exe moves or a package manager updates
  it into a new folder, the app repoints both at the current exe on next
  launch, as long as you had enabled them.

## Build from source

Needs Rust stable on Windows:

```powershell
cargo build --release --locked
```

The exe lands at `target\release\pressedkeyboard.exe`.

## Limitations

- The Fn key itself cannot be shown: laptop firmware handles it before
  Windows sees anything. Fn combos that emit standard keys (Fn+F1 → `Mute`)
  show as those keys; combos handled entirely by the vendor driver emit no
  key, so nothing appears. See the support map for the ThinkPad probe
  details (`tools/probe-lenovo-fn-events.ps1`).
- `Ctrl+Alt+Del` and `Win+L` switch to the Windows secure desktop, where
  key releases are not delivered to the app; the overlay clears the combination
  itself instead of leaving it stuck on screen.

## License

Mozilla Public License 2.0 (MPL-2.0), see [`LICENSE`](LICENSE). The only
dependency, the `windows` crate, is MIT OR Apache-2.0.
