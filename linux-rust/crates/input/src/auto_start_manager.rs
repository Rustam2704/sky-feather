//! Translation of `AutoStartManager.cs`.
//!
//! The registry Run key becomes the XDG autostart entry
//! `$XDG_CONFIG_HOME/autostart/sky-feather.desktop` (default `~/.config`).

use sky_feather_base::app_paths;
use std::fs;
use std::io;
use std::path::PathBuf;

pub const AUTO_START_ARGUMENT: &str = "--autostart";

fn entry_path() -> PathBuf {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| app_paths::home().join(".config"));
    config_home.join("autostart").join("sky-feather.desktop")
}

pub fn is_enabled() -> bool {
    let Ok(text) = fs::read_to_string(entry_path()) else {
        return false;
    };
    let mut has_exec = false;
    for line in text.lines().map(str::trim) {
        if line.eq_ignore_ascii_case("Hidden=true") {
            return false;
        }
        if line.strip_prefix("Exec=").is_some_and(|command| !command.trim().is_empty()) {
            has_exec = true;
        }
    }
    has_exec
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let path = entry_path();
    if !enabled {
        return match fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }

    let executable = std::env::current_exe()?;
    // Desktop Entry quoting: inside double quotes `"`, `` ` ``, `$` and `\` are
    // backslash-escaped (and `\` again at the string level); `%` is doubled.
    let mut quoted = String::new();
    for c in executable.to_string_lossy().chars() {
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
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Sky Feather\nIcon=sky-feather\nExec=\"{quoted}\" {AUTO_START_ARGUMENT}\nX-KDE-autostart-phase=2\n"
    );
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Written whole or not at all: a half-written entry would read as "disabled".
    let temporary = path.with_extension("desktop.tmp");
    fs::write(&temporary, entry)?;
    fs::rename(&temporary, &path)
}
