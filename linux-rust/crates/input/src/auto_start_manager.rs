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
    fs::read_to_string(entry_path()).is_ok_and(|text| reads_as_enabled(&text))
}

/// Whether the entry file is there, switched on or off.
pub fn has_entry() -> bool {
    fs::symlink_metadata(entry_path()).is_ok()
}

fn reads_as_enabled(text: &str) -> bool {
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

/// The text of the entry that starts `program`, or why no entry can start it.
fn entry_text(program: &Path) -> io::Result<String> {
    // `%`, `\`: systemd's XDG autostart generator (`xdg-autostart-service.c`) looks the first `Exec`
    // argument up before it turns `%%` into `%`, and unescapes it a second time, so a correct entry
    // with either is not started. Control characters (a line break): they would break the line.
    let cannot_start = |c: char| c == '%' || c == '\\' || c.is_control();
    if program.to_string_lossy().contains(cannot_start) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the session cannot start a program at login from a path with '%', '\\' or a line break: {}",
                program.display()
            ),
        ));
    }
    let quoted = quoted(program);
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Sky Feather\nIcon=sky-feather\nExec=\"{quoted}\" {AUTO_START_ARGUMENT}\nX-KDE-autostart-phase=2\n"
    ))
}

/// The entry of a refused autostart: `Hidden=true` is "deleted" for the session (Desktop Entry spec).
const REFUSED: &str = "[Desktop Entry]\nType=Application\nName=Sky Feather\nHidden=true\n";

/// Switches autostart off and leaves the entry. Unlike a missing entry it says that a choice was made,
/// also when the settings could not be saved.
pub fn refuse() -> io::Result<()> {
    write_entry(&entry_path(), REFUSED)
}

pub fn set_enabled(enabled: bool, program: &Path) -> io::Result<()> {
    let path = entry_path();
    if !enabled {
        return match fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }

    write_entry(&path, &entry_text(program)?)
}

fn write_entry(path: &Path, entry: &str) -> io::Result<()> {
    // The same entry is not written again: systemd takes every write for a changed unit.
    if fs::read_to_string(path).is_ok_and(|text| text == entry) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Written whole or not at all: a half-written entry would read as "disabled".
    let temporary = path.with_extension("desktop.tmp");
    fs::write(&temporary, entry)?;
    fs::rename(&temporary, path)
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

    #[test]
    fn every_character_of_a_path_reads_back() {
        let each = (' '..='~').chain(['\t', 'é', 'ї']).map(|c| format!("/a{c}b/{c}{c}/sky-feather"));
        let together = String::from(r#"/\\"\$`%%\/sky-feather"#);
        for path in each.chain([together]) {
            let text = format!("Exec=\"{}\" --autostart\n", quoted(Path::new(&path)));
            assert_eq!(exec_program(&text), Some(PathBuf::from(&path)), "{text}");
        }
    }

    #[test]
    fn a_refused_entry_reads_as_off_and_a_written_one_as_on() {
        assert!(!reads_as_enabled(REFUSED));
        assert!(reads_as_enabled(&entry_text(Path::new("/bin/sky-feather")).unwrap()));
    }

    #[test]
    fn a_path_the_session_cannot_start_is_refused() {
        for path in ["/a/100%/sky-feather", r"/a\b/sky-feather", "/a\nb/sky-feather"] {
            let refused = entry_text(Path::new(path)).map_err(|err| err.kind());
            assert_eq!(refused, Err(io::ErrorKind::InvalidInput), "{path:?}");
        }
        let path = Path::new(r#"/a b/"x" $y `z`/sky-feather"#);
        assert_eq!(exec_program(&entry_text(path).unwrap()).as_deref(), Some(path));
    }
}
