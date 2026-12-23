//! Translation of `AutoStartManager.cs`.
//!
//! The registry Run key becomes the XDG autostart entry
//! `$XDG_CONFIG_HOME/autostart/sky-feather.desktop` (default `~/.config`).

use sky_feather_base::app_paths;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

/// Whether the entry's program exists.
pub fn names_a_program() -> bool {
    fs::read_to_string(entry_path()).is_ok_and(|text| exec_program(&text).is_some_and(|program| program.is_file()))
}

/// The program of the `Exec` line as [`set_enabled`] writes it: in double quotes, escaped.
fn exec_program(text: &str) -> Option<PathBuf> {
    let command = text.lines().find_map(|line| line.trim().strip_prefix("Exec="))?.trim();
    let Some(quoted) = command.strip_prefix('"') else {
        return command.split_whitespace().next().map(PathBuf::from);
    };
    // The string level first (`\\\\` is one backslash), then the quoting level.
    let quoted = quoted.replace("\\\\", "\\");
    let mut program = String::new();
    let mut chars = quoted.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(program.into()),
            '\\' => program.extend(chars.next()),
            '%' if chars.peek() == Some(&'%') => program.extend(chars.next()),
            _ => program.push(c),
        }
    }
    None
}

/// `program` for the inside of a double-quoted `Exec` argument.
fn quoted(program: &Path) -> String {
    // Desktop Entry quoting: inside double quotes `"`, `` ` ``, `$` and `\` are
    // backslash-escaped (and `\` again at the string level); `%` is doubled.
    let mut quoted = String::new();
    for c in program.to_string_lossy().chars() {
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
    quoted
}

pub fn set_enabled(enabled: bool, program: &Path) -> io::Result<()> {
    let path = entry_path();
    if !enabled {
        return match fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }

    let quoted = quoted(program);
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Sky Feather\nIcon=sky-feather\nExec=\"{quoted}\" {AUTO_START_ARGUMENT}\nX-KDE-autostart-phase=2\n"
    );
    // The same entry is not written again: systemd takes every write for a changed unit.
    if fs::read_to_string(&path).is_ok_and(|text| text == entry) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Written whole or not at all: a half-written entry would read as "disabled".
    let temporary = path.with_extension("desktop.tmp");
    fs::write(&temporary, entry)?;
    fs::rename(&temporary, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_of_an_entry_reads_back_as_it_was_written() {
        for path in ["/home/u/.local/bin/sky-feather", r#"/a b/100%/"x" $y `z` \w/sky-feather"#] {
            let text = format!("[Desktop Entry]\nName=Sky Feather\nExec=\"{}\" --autostart\n", quoted(Path::new(path)));
            assert_eq!(exec_program(&text).as_deref(), Some(Path::new(path)));
        }
        assert_eq!(exec_program("Exec=/bin/sky-feather --autostart\n").as_deref(), Some(Path::new("/bin/sky-feather")));
        assert_eq!(exec_program("[Desktop Entry]\n"), None);
    }
}
