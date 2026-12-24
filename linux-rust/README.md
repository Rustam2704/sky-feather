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
cargo run --release -p xtask -- install
sudo install -m644 udev/70-sky-feather.rules /etc/udev/rules.d/ && sudo modprobe uinput
sudo udevadm control --reload && sudo udevadm trigger
sky-feather update
sky-feather update --back
```

An update replaces only the program, not the udev rules in `/etc`. The rules the installed
version needs are compiled into it; `sky-feather udev-rules` prints them. When the installed
`/etc/udev/rules.d/70-sky-feather.rules` lacks one of them, or there is no such file and the system
refuses access to the pen or to `/dev/uinput`, the program saves its rules in `~/.local/share/SkyFeather`
and the settings window shows the command that installs them (this replaces the file, so add your own
lines again afterwards): `sudo sh ~/.local/share/SkyFeather/udev.sh`.
For a pen that the shipped rules do not list, the settings window shows the one rule line this pen needs: put it
into `/etc/udev/rules.d/70-sky-feather-own.rules` (a file of your own, which installing the program's rules does
not replace), then run `sudo udevadm control --reload && sudo udevadm trigger`. When the rules are installed and
only `/dev/uinput` cannot be opened, the window shows `sudo modprobe uinput` instead.
One rule tags the program's virtual input device so that KWin does not count it as a mouse and can still enter
tablet mode; a file that lacks only this line is not reported. To get it, install the rules the program prints
(this replaces the file too):

```sh
sky-feather udev-rules > 70-sky-feather.rules && sudo install -m644 70-sky-feather.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

The tag reaches the virtual device when the device is made, so restart Sky Feather after installing the rules.

Processes cargo starts (tests, `cargo run`) log into `target/logs`: `.cargo/config.toml` sets `SKY_FEATHER_LOG_DIR`. The installed app logs into `~/.local/share/SkyFeather/logs`.

The install command builds and packages the app under `~/.local/share/sky-feather/versions/<id>`,
links `~/.local/bin/sky-feather`, and installs the launcher entry and icons. The launcher entry
also gives the windows their icon on Wayland. Built-in pen profiles are compiled into the app;
user profiles live in `~/.local/share/SkyFeather/Profiles` by default.

## Releases

One GitHub release per version holds the Windows and Linux files. The repository-root workflow
`.github/workflows/release-linux.yml` makes the draft; `cargo run -p xtask -- publish --version <V> --key <file>`
signs and publishes it.

## Not translated yet

- Dismissing the radial menu on any key press (the Windows keyboard hook): left out on purpose.
  A Wayland client has no global hooks, so it would need read access to the keyboard, which is
  keylogger-grade. An outside mouse or touchpad press does dismiss it: Sky Feather reads those devices
  passively (read-only, never grabbed, the click still reaches the app) and only while the menu is shown.
  The mouse/touchpad lines of `udev/70-sky-feather.rules` grant more than that: every program of the
  logged-in user may read and write their whole event nodes, at any time.
- `Profiles/elan2513.json` is derived from the device's HID descriptor; which bit is the lower and
  which the upper side button has not been measured with `button_probe` yet.

## Several digitizers for one pen

The core (`crates/input`, `crates/radial`, the app) has one path for any number of digitizers: each bound
digitizer gets its own reader, decode state and screen mapping, and the pen counts as out of range only when no
digitizer sees it. `crates/multipen` adds what only makes sense with 2+ digitizers: it detects the topology, makes
the mapper ignore a digitizer whose output is missing or not yet bound, and lets the first digitizer that sees
the pen own it at the hinge. The app turns it on only when 2+ distinct digitizers are bound. The rule: only
behaviour that has no meaning with a single digitizer lives there; anything that also applies to one digitizer
belongs in the core, so a fix there reaches every machine. `Profiles/elan9008.json`, `Profiles/elan9009.json` and
the ELAN lines of `udev/70-sky-feather.rules` are device data that match only that hardware (ASUS UX582ZM).

## Known gaps

- Rotated screens: the 90°/270° mapping follows the `wl_output` protocol text and has not been
  checked on a rotated screen.
- The pen-to-output binding is read from KWin (`outputName`, `mapToWorkspace`, `outputArea` of the
  tablet device, re-read when KWin saves `kcminputrc` or a device comes or goes). On other
  compositors, in KWin for a pen with no explicit binding, and for a pen bound to an output that is
  not present, the pen goes to the built-in panel (`eDP`/`LVDS`/`DSI`), else to the first output.
  With several digitizers such a digitizer is ignored instead (see above).

Deliberately as in the original, or different by design:

- The OTD database sync cannot be cancelled (the original has no cancel either); it ends on its
  own within its 180 s limit.
- The radial menu is kept inside the whole output, not inside the area left free by panels: it is
  drawn above the panels, so it stays fully visible and usable there.
- A pressure curve takes effect at once, before Save, so it can be tried with the pen; KWin owns
  the curve and the window shows the one KWin has.
- Radial tiles are scaled with a bilinear filter (`BitmapScalingMode.Linear` in the original).
- The hover animation is paced by the compositor's frame callbacks (the display refresh rate),
  not capped at the original's 40 FPS.
