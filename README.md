# Sky Feather

Puts key shortcuts and a radial menu on the side buttons of a pen (stylus). The menu opens while the pen
is above the screen, not while it touches it. Windows, and Linux with a Wayland desktop (made on KDE Plasma 6).

Side buttons work with the pens that have a built-in profile: WACF2200 on Windows; WACF2200, ELAN2513, ELAN9008 and
ELAN9009 on Linux.

## Windows

Download `SkyFeather-win-Setup.exe` from the [latest release](https://github.com/Rustam2704/sky-feather/releases/latest) and run it.

If version 1.0.4 or older is installed, start its "Check for updates" or this file as you like: from 1.0.5 on both keep your settings.

## Linux

1. Download the archive for your processor from the [latest release](https://github.com/Rustam2704/sky-feather/releases/latest):
   `x86_64-v3` (Intel and AMD with AVX2, about 2013 and later) or `aarch64`.
2. Unpack it into a new empty folder and install it from there:

   ```sh
   mkdir sky-feather && tar -xzf sky-feather-*-linux-gnu.tar.gz -C sky-feather
   cd sky-feather && ./sky-feather install .
   ```

3. Start Sky Feather from the application menu (or `~/.local/bin/sky-feather`). If the pen needs access rules, the
   settings window shows the command that installs them: `sudo sh ~/.local/share/SkyFeather/udev.sh`.

The unpacked folder can be deleted afterwards. Updates: "Check for updates" in the settings window, or `sky-feather update`.

Building from source and the details: [linux-rust/README.md](linux-rust/README.md).
