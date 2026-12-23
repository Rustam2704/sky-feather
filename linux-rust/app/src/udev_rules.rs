//! The udev rules travel inside the binary: self-update replaces only the binary in the
//! user's home, while the rules are installed by hand into /etc. Nothing here writes there:
//! when they are outdated, the shipped ones are saved in the app's data folder and the
//! suggested command installs that file. `install` fails, and leaves the old rules alone,
//! when the file is not there; a pipe into `tee` would empty them.
//!
//! Not in the original.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use sky_feather_base::health::{self, Problem};
use sky_feather_base::{app_paths, log};

/// The command-line word that prints the rules.
pub const SUBCOMMAND: &str = "udev-rules";
const RULES: &str = include_str!("../../udev/70-sky-feather.rules");
const INSTALLED: &str = "/etc/udev/rules.d/70-sky-feather.rules";

/// `sky-feather udev-rules`.
pub fn print() -> std::io::Result<()> {
    std::io::stdout().write_all(RULES.as_bytes())
}

/// Reports [`Problem::UdevRules`] when the installed file lacks a rule this version ships.
pub fn check() {
    if !outdated(Path::new(INSTALLED), RULES) {
        return;
    }
    match save(&app_paths::root(), RULES) {
        Ok(saved) => health::report(Problem::UdevRules, command(&saved, INSTALLED)),
        Err(err) => log::write_err("APP", "Installed udev rules are outdated; the new ones could not be saved", &err),
    }
}

/// Saves the shipped rules in `folder`, whole or not at all.
fn save(folder: &Path, shipped: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = folder.join("70-sky-feather.rules");
    let temporary = path.with_extension("rules.tmp");
    std::fs::write(&temporary, shipped)?;
    std::fs::rename(&temporary, &path)?;
    Ok(path)
}

/// The shell command that installs the saved rules; udev is reloaded only when that worked.
fn command(saved: &Path, installed: &str) -> String {
    let saved = saved.to_string_lossy().replace('\'', r"'\''");
    format!("sudo install -m644 '{saved}' {installed} && sudo udevadm control --reload && sudo udevadm trigger")
}

/// Whether `installed` exists and lacks a rule of `shipped`. A missing file is not a problem:
/// the rules may be packaged elsewhere. Neither are extra rules: a pen without a built-in
/// profile needs a line added by hand.
fn outdated(installed: &Path, shipped: &str) -> bool {
    match std::fs::read_to_string(installed) {
        Ok(text) => rules(shipped).any(|rule| !rules(&text).any(|line| line == rule)),
        Err(err) => {
            if err.kind() != ErrorKind::NotFound {
                log::write_err("APP", "Installed udev rules could not be read", &err);
            }
            false
        }
    }
}

/// The lines that are rules: no comments, no blank lines.
fn rules(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_file(name: &str, installed: Option<&str>) -> bool {
        let path = std::env::temp_dir().join(format!("sky-feather-udev-{}-{name}", std::process::id()));
        if let Some(text) = installed {
            std::fs::write(&path, text).unwrap();
        }
        let result = outdated(&path, "# shipped\nA==\"1\"\n\nB==\"2\"\n");
        let _ = std::fs::remove_file(&path);
        result
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        assert!(!check_file("same", Some("# another comment\n\nA==\"1\"\n  # indented\nB==\"2\"\n\n")));
    }

    #[test]
    fn a_missing_file_is_no_problem() {
        assert!(!check_file("missing", None));
    }

    #[test]
    fn a_rule_added_by_hand_is_no_problem() {
        assert!(!check_file("added", Some("A==\"1\"\nMINE==\"9\"\nB==\"2\"\n")));
    }

    #[test]
    fn a_missing_or_different_rule_is_a_problem() {
        assert!(check_file("changed", Some("A==\"1\"\nB==\"3\"\n")));
        assert!(check_file("fewer", Some("A==\"1\"\n")));
    }

    /// Runs the suggested command with `sudo` and `udevadm` replaced by harmless functions.
    fn run_command(saved: &Path, installed: &Path) -> bool {
        let script = format!("sudo() {{ \"$@\"; }}; udevadm() {{ :; }}; {}", command(saved, installed.to_str().unwrap()));
        std::process::Command::new("bash").args(["-c", &script]).stderr(std::process::Stdio::null()).status().unwrap().success()
    }

    #[test]
    fn the_command_installs_the_saved_rules_or_leaves_the_old_ones_alone() {
        let folder = std::env::temp_dir().join(format!("sky-feather-udev-{}-it's a folder", std::process::id()));
        let saved = save(&folder, "NEW==\"1\"\n").unwrap();
        let installed = std::env::temp_dir().join(format!("sky-feather-udev-{}-installed", std::process::id()));
        std::fs::write(&installed, "OLD==\"1\"\n").unwrap();
        // The saved file is gone: the command fails and the rules stay as they were.
        std::fs::rename(&saved, folder.join("away")).unwrap();
        assert!(!run_command(&saved, &installed));
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "OLD==\"1\"\n");
        std::fs::rename(folder.join("away"), &saved).unwrap();
        assert!(run_command(&saved, &installed));
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "NEW==\"1\"\n");
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::remove_file(&installed).unwrap();
    }
}
