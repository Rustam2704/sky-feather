# Sky Feather — Linux (Rust)

A one-to-one Rust translation of the Windows app in `source/SkyFeather` for Linux
(Wayland; developed on KDE Plasma 6). One Rust module per original C# file.

| Windows original | Here |
|---|---|
| Raw Input (digitizer reports) | `/dev/hidraw*` — same raw reports, same `Profiles/*.json` |
| `SendInput` | a uinput virtual device |
| WPF topmost no-activate overlay | Wayland layer-shell surface (tiny-skia + cosmic-text) |
| WPF settings window, tray icon | Slint |
| registry Run key | `~/.config/autostart/sky-feather.desktop` |
| `%LOCALAPPDATA%\SkyFeather` | `~/.local/share/SkyFeather` |
| pointer-device monitor/rotation | `wl_output` + `xdg_output` events |
| `ms-screenclip:` | `spectacle --region` |

Layout: `crates/base` (config, log, paths, texts), `crates/pens` (profiles, HID descriptor
reading, OTD sync), `crates/input` (pen reader, actions, autostart, hot-plug, screen mapping),
`crates/radial` (radial menu renderer, overlay window, its thread), `crates/tools`
(`probe`, `button_probe [keyword]`, `self_test`), `app` (the `sky-feather` program).

## Build and run

```sh
cargo build --release
target/release/sky-feather-setup      # per-user install, no root; `--remove` uninstalls
sudo install -m644 udev/70-sky-feather.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger
```

`sky-feather-setup` copies the program, the tools and `Profiles/` to `~/.local/lib/sky-feather/`,
links `~/.local/bin/sky-feather`, and installs the launcher entry and the icons
(`packaging/`) under `~/.local/share`. The launcher entry is also what gives the windows their
icon on Wayland. To run from the build folder instead: `cp -r Profiles target/release/ &&
target/release/sky-feather`.

## Not translated yet

- Updates (Velopack): there is no Linux release channel; "Check for updates" reports a non-installed copy.
- Dismissing the radial menu on an outside mouse click or any key press (the Windows low-level
  hooks): a Wayland client has no global hooks. Pen leaving range, a pen tap outside and a
  right click on the menu still dismiss it.
- `Profiles/elan2513.json` is derived from the device's HID descriptor; which bit is the lower and
  which the upper side button has not been measured with `button_probe` yet.
- Per-sector tooltips in the radial editor.

## Known gaps (from the code review, not fixed yet)

- The pen is mapped to the built-in panel (`eDP`/`LVDS`/`DSI`), else to the first output; the
  compositor's own pen-to-output binding is not read. Rotated screens: the 90°/270° mapping follows
  the protocol text and has not been checked on a rotated screen.
- Without `xdg_output` the mapping falls back to a fixed 1920×1080 rectangle.
- A user profile's JSON keys are case-sensitive (the original accepts any case).
- The OTD sync cannot be cancelled; it ends on its own (180 s limit).
- A panic on a worker thread is logged but leaves its "busy" state set until restart.
- The settings window's maximize glyph does not follow a maximize done by the compositor.
- Radial overlay: the hover animation is not capped at 40 FPS as in the original; every frame
  allocates its pixmap and buffer; tiles are downscaled with a bilinear filter.
