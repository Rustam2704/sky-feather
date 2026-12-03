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
| named mutex `Local\SkyFeather.SingleInstance` | lock file in `$XDG_RUNTIME_DIR`; the running copy also serves `org.freedesktop.Application` as `org.skyfeather.SkyFeather`, so a second launch shows its settings window (the original exits silently) |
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

## Known gaps

- Rotated screens: the 90°/270° mapping follows the `wl_output` protocol text and has not been
  checked on a rotated screen.
- The pen-to-output binding is read from KWin (`outputName`, `mapToWorkspace`, `outputArea` of the
  tablet device, re-read when KWin saves `kcminputrc` or a device comes or goes). On other
  compositors, and in KWin for a pen with no explicit binding, the pen goes to the built-in panel
  (`eDP`/`LVDS`/`DSI`), else to the first output.

Deliberately as in the original, or different by design:

- The OTD database sync cannot be cancelled (the original has no cancel either); it ends on its
  own within its 180 s limit.
- Radial tiles are scaled with a bilinear filter (`BitmapScalingMode.Linear` in the original).
- The hover animation is paced by the compositor's frame callbacks (the display refresh rate),
  not capped at the original's 40 FPS.
