# Sky Feather

Puts key shortcuts and a radial menu on the side buttons of a pen (stylus). The menu opens while the pen
is above the screen, not while it touches it. Windows, and Linux with KDE Plasma 6 on Wayland.

Side buttons work with the pens that have a built-in profile: WACF2200 on Windows; WACF2200, ELAN2513, ELAN9008 and
ELAN9009 on Linux.

## Windows

Download `SkyFeather-win-Setup.exe` from the [latest release](https://github.com/Rustam2704/sky-feather/releases/latest) and run it.

If version 1.0.4 or older is installed, start its "Check for updates" or this file as you like: from 1.0.5 on both keep your settings.

## Linux

The menu needs a Wayland desktop with the layer-shell protocol. KDE Plasma has it; on GNOME and on X11 the menu does
not open. The archives need glibc 2.36 or newer (Debian 12, Ubuntu 24.04).

1. Download the archive for your processor from the [latest release](https://github.com/Rustam2704/sky-feather/releases/latest):
   `x86_64-v3` (Intel and AMD with AVX2, about 2013 and later) or `aarch64`.
2. Unpack it into a new empty folder and install it from there:

   ```sh
   mkdir sky-feather && tar -xzf sky-feather-*-linux-gnu.tar.gz -C sky-feather
   cd sky-feather && ./sky-feather install .
   ```

3. Start Sky Feather from the application menu (or `~/.local/bin/sky-feather`). If the pen needs access rules, the
   settings window shows the command that installs them: `sudo sh ~/.local/share/SkyFeather/udev.sh`.

The unpacked folder can be deleted afterwards. Updates: "Check for updates" in the settings window, or
`~/.local/bin/sky-feather update` (the short `sky-feather update` works where `~/.local/bin` is in `PATH`).

To remove Sky Feather, choose Exit in its tray menu, then:

```sh
rm -rf ~/.local/share/sky-feather ~/.local/bin/sky-feather ~/.cache/sky-feather
rm -f ~/.local/share/applications/sky-feather.desktop ~/.local/share/icons/hicolor/*/apps/sky-feather.png
rm -f ~/.config/autostart/sky-feather.desktop
sudo rm -f /etc/udev/rules.d/70-sky-feather.rules
```

The access that the rules gave ends at the next restart of the computer. Your settings, your pen profiles and the logs
stay in `~/.local/share/SkyFeather`; delete that folder too if you do not need them.

Building from source and the details: [linux-rust/README.md](linux-rust/README.md). The build needs Rust and these
packages (Debian and Ubuntu names): `build-essential pkg-config curl ca-certificates git libudev-dev libfontconfig1-dev
libfreetype-dev libwayland-dev libxkbcommon-dev`.
