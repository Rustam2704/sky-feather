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
sudo cp udev/70-sky-feather.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger
cargo build --release
cp -r Profiles target/release/        # profiles are read from the folder next to the binary
target/release/sky-feather
```

## Not translated yet

- Updates (Velopack): there is no Linux release channel; "Check for updates" reports a non-installed copy.
- Dismissing the radial menu on an outside mouse click or any key press (the Windows low-level
  hooks): a Wayland client has no global hooks. Pen leaving range, a pen tap outside and a
  right click on the menu still dismiss it.
- `Profiles/elan2513.json` is derived from the device's HID descriptor; which bit is the lower and
  which the upper side button has not been measured with `button_probe` yet.
- Numpad keys cannot be told apart when capturing a shortcut; per-sector tooltips in the editor.
