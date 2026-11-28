//! Counterpart of `scripts/Install-SkyFeather.ps1`: installs the built program for the
//! current user, without root.
//!
//! ```text
//! sky-feather-setup            install (or reinstall over a running copy)
//! sky-feather-setup --remove   uninstall; settings and logs are kept
//! ```
//!
//! Installed layout (`$XDG_DATA_HOME` defaults to `~/.local/share`):
//! - `~/.local/lib/sky-feather/` — `sky-feather`, the diagnostic tools, `Profiles/`
//!   (profiles are read from the folder next to the executable), the udev rule;
//! - `~/.local/bin/sky-feather` — a link to the program;
//! - `$XDG_DATA_HOME/applications/sky-feather.desktop` — the launcher entry, which is also
//!   what gives the windows their icon on Wayland (matched by application id);
//! - `$XDG_DATA_HOME/icons/hicolor/<size>/apps/sky-feather.png`.
//!
//! The udev rule needs root, so it is only checked for and the command is printed.

use std::fs;
use std::io;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const APP_ID: &str = "sky-feather";
const DESKTOP_ENTRY: &str = include_str!("../../../../packaging/sky-feather.desktop");
const UDEV_RULE_NAME: &str = "70-sky-feather.rules";
const UDEV_RULE: &str = include_str!("../../../../udev/70-sky-feather.rules");

macro_rules! icon {
    ($size:literal) => {
        (
            concat!($size, "x", $size),
            include_bytes!(concat!("../../../../packaging/icons/hicolor/", $size, "x", $size, "/apps/sky-feather.png")).as_slice(),
        )
    };
}
const ICONS: &[(&str, &[u8])] =
    &[icon!("16"), icon!("22"), icon!("24"), icon!("32"), icon!("48"), icon!("64"), icon!("128"), icon!("256"), icon!("512")];

const PROFILES: &[(&str, &str)] = &[
    ("wacf2200.json", include_str!("../../../../Profiles/wacf2200.json")),
    ("elan2513.json", include_str!("../../../../Profiles/elan2513.json")),
];

/// Built next to this program; the first is required, the tools are copied when present.
const PROGRAMS: &[&str] = &["sky-feather", "button_probe", "probe", "self_test"];

struct Layout {
    app_directory: PathBuf,
    bin_link: PathBuf,
    desktop_entry: PathBuf,
    icons_root: PathBuf,
    autostart_entry: PathBuf,
}

impl Layout {
    fn resolve() -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()));
        let xdg = |variable: &str, fallback: &str| {
            std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute()).unwrap_or_else(|| home.join(fallback))
        };
        let data = xdg("XDG_DATA_HOME", ".local/share");
        Self {
            app_directory: home.join(".local/lib").join(APP_ID),
            bin_link: home.join(".local/bin").join(APP_ID),
            desktop_entry: data.join("applications").join(format!("{APP_ID}.desktop")),
            icons_root: data.join("icons/hicolor"),
            autostart_entry: xdg("XDG_CONFIG_HOME", ".config").join("autostart").join(format!("{APP_ID}.desktop")),
        }
    }
}

fn main() -> ExitCode {
    let layout = Layout::resolve();
    let remove = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--remove") => true,
        Some(_) => {
            eprintln!("usage: sky-feather-setup [--remove]");
            return ExitCode::FAILURE;
        }
    };
    let result = if remove { uninstall(&layout) } else { install(&layout) };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("sky-feather-setup: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Writes through a temporary sibling and a rename, so a file that is in use (the running
/// program) is replaced instead of being written into.
fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("setup-tmp");
    fs::write(&temporary, bytes)?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))?;
    fs::rename(&temporary, path)
}

fn context(path: &Path, err: io::Error) -> io::Error {
    io::Error::new(err.kind(), format!("{}: {err}", path.display()))
}

fn install(layout: &Layout) -> io::Result<()> {
    let build_directory = std::env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::other("the setup program has no parent folder"))?;

    for (index, name) in PROGRAMS.iter().enumerate() {
        let source = build_directory.join(name);
        match fs::read(&source) {
            Ok(bytes) => {
                let target = layout.app_directory.join(name);
                write_atomic(&target, &bytes, 0o755).map_err(|err| context(&target, err))?;
            }
            // Only the program itself is required.
            Err(err) if index > 0 && err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(context(&source, err)),
        }
    }
    for (name, text) in PROFILES {
        let target = layout.app_directory.join("Profiles").join(name);
        write_atomic(&target, text.as_bytes(), 0o644).map_err(|err| context(&target, err))?;
    }
    let rule = layout.app_directory.join(UDEV_RULE_NAME);
    write_atomic(&rule, UDEV_RULE.as_bytes(), 0o644).map_err(|err| context(&rule, err))?;

    let program = layout.app_directory.join(PROGRAMS[0]);
    if let Some(parent) = layout.bin_link.parent() {
        fs::create_dir_all(parent)?;
    }
    remove_if_present(&layout.bin_link)?;
    symlink(&program, &layout.bin_link).map_err(|err| context(&layout.bin_link, err))?;

    for (size, bytes) in ICONS {
        let target = layout.icons_root.join(size).join("apps").join(format!("{APP_ID}.png"));
        write_atomic(&target, bytes, 0o644).map_err(|err| context(&target, err))?;
    }

    // The launcher entry names the installed program by its full path: `~/.local/bin` is
    // not on every session's PATH.
    let entry = DESKTOP_ENTRY.replace("Exec=sky-feather\n", &format!("Exec={}\n", exec_quote(&program)));
    write_atomic(&layout.desktop_entry, entry.as_bytes(), 0o644).map_err(|err| context(&layout.desktop_entry, err))?;

    println!("Installed: {}", program.display());
    println!("Launcher:  {}", layout.desktop_entry.display());
    if fs::read_to_string(Path::new("/etc/udev/rules.d").join(UDEV_RULE_NAME)).ok().as_deref() != Some(UDEV_RULE) {
        println!();
        println!("The pen cannot be read until the udev rule is installed (needs root):");
        println!("  sudo install -m644 {} /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger", rule.display());
    }
    Ok(())
}

fn uninstall(layout: &Layout) -> io::Result<()> {
    remove_if_present(&layout.autostart_entry)?;
    remove_if_present(&layout.desktop_entry)?;
    remove_if_present(&layout.bin_link)?;
    for (size, _) in ICONS {
        remove_if_present(&layout.icons_root.join(size).join("apps").join(format!("{APP_ID}.png")))?;
    }
    match fs::remove_dir_all(&layout.app_directory) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(context(&layout.app_directory, err)),
        _ => {}
    }
    println!("Removed. Settings and logs stay in the SkyFeather data folder.");
    println!("The udev rule, if installed: sudo rm /etc/udev/rules.d/{UDEV_RULE_NAME}");
    Ok(())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(context(path, err)),
        _ => Ok(()),
    }
}

/// Desktop Entry `Exec` quoting: the argument in double quotes, with `"`, `` ` ``, `$` and
/// `\` backslash-escaped, the backslash doubled once more for the string value, `%` doubled.
fn exec_quote(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}
