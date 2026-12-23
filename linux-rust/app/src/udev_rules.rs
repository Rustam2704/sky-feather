//! The udev rules travel inside the binary: self-update replaces only the binary in the
//! user's home, while the rules are installed by hand into /etc. Nothing here writes there.
//!
//! Not in the original.

use std::io::{ErrorKind, Write};
use std::path::Path;

use sky_feather_base::health::{self, Problem};
use sky_feather_base::log;

/// The command-line word that prints the rules.
pub const SUBCOMMAND: &str = "udev-rules";
const RULES: &str = include_str!("../../udev/70-sky-feather.rules");
const INSTALLED: &str = "/etc/udev/rules.d/70-sky-feather.rules";
const COMMAND: &str = "sky-feather udev-rules | sudo tee /etc/udev/rules.d/70-sky-feather.rules && sudo udevadm control --reload && sudo udevadm trigger";

/// `sky-feather udev-rules`.
pub fn print() -> std::io::Result<()> {
    std::io::stdout().write_all(RULES.as_bytes())
}

/// Reports [`Problem::UdevRules`] when the installed file lacks a rule this version ships.
pub fn check() {
    if outdated(Path::new(INSTALLED), RULES) {
        health::report(Problem::UdevRules, COMMAND);
    }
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
}
