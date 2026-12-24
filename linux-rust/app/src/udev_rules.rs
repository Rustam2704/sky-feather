//! The udev rules travel inside the binary: self-update replaces only the binary in the
//! user's home, while the rules are installed by hand into /etc. Nothing here writes there:
//! when they are missing or outdated, the shipped ones are saved in the app's data folder with
//! a script that installs them, and the settings window shows the command that runs it: short
//! enough to be read there whole. The script fails, and leaves the old rules alone, when the
//! rules file is not there; a pipe into `tee` would empty them.
//!
//! Not in the original.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use sky_feather_base::health::{self, Problem};
use sky_feather_base::pens::PenInputBinding;
use sky_feather_base::{app_paths, log};

/// The command-line word that prints the rules.
pub const SUBCOMMAND: &str = "udev-rules";
const RULES: &str = include_str!("../../udev/70-sky-feather.rules");
const INSTALLED: &str = "/etc/udev/rules.d/70-sky-feather.rules";
/// The tag that keeps our virtual device from counting as a mouse for KWin's tablet mode.
const TABLET_MODE_TAG: &str = "TAG+=\"kwin-ignore-tablet-mode\"";

/// `sky-feather udev-rules`.
pub fn print() -> std::io::Result<()> {
    std::io::stdout().write_all(RULES.as_bytes())
}

/// Reports [`Problem::UdevRules`] when the installed file lacks a rule this version ships, or
/// when there is none and the system refuses what the rules allow; clears it otherwise.
pub fn check(pens: &[PenInputBinding]) {
    let installed = Path::new(INSTALLED);
    if !outdated(installed, RULES) && (installed.exists() || !refused(pens)) {
        health::clear(Problem::UdevRules);
        return;
    }
    match save(&app_paths::root(), RULES, INSTALLED) {
        Ok(script) => health::report(Problem::UdevRules, command(&script, &app_paths::home())),
        Err(err) => log::write_err("APP", "The udev rules are missing or outdated; the shipped ones could not be saved", &err),
    }
}

/// Whether this user may not send keys or may not read a connected pen.
fn refused(pens: &[PenInputBinding]) -> bool {
    let denied = |result: std::io::Result<File>| result.is_err_and(|err| err.kind() == ErrorKind::PermissionDenied);
    denied(File::options().write(true).open("/dev/uinput"))
        || pens.iter().flat_map(|pen| &pen.nodes).any(|node| denied(File::open(node)))
}

/// Saves the shipped rules and the script that installs them as `installed` in `folder`, each
/// whole or not at all; returns the script.
fn save(folder: &Path, shipped: &str, installed: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let write = |name: &str, text: &str| {
        let path = folder.join(name);
        let temporary = folder.join(format!("{name}.tmp"));
        std::fs::write(&temporary, text)?;
        std::fs::rename(&temporary, &path)?;
        Ok(path)
    };
    write("70-sky-feather.rules", shipped)?;
    // The module gives /dev/uinput; where it is built in there is nothing to load.
    write("udev.sh", &format!("#!/bin/sh\n\
        # Lets the logged-in user read the pen and send keys: installs the rules next to this file.\n\
        set -e\n\
        install -m644 \"$(dirname \"$0\")/70-sky-feather.rules\" {installed}\n\
        modprobe uinput || true\n\
        udevadm control --reload\n\
        udevadm trigger\n"))
}

/// The shell command that runs the saved script, with `~` for the home folder.
fn command(script: &Path, home: &Path) -> String {
    let plain = |path: &str| path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    match script.strip_prefix(home).ok().and_then(Path::to_str) {
        Some(rest) if plain(rest) => format!("sudo sh ~/{rest}"),
        _ => format!("sudo sh '{}'", script.to_string_lossy().replace('\'', r"'\''")),
    }
}

/// Whether `installed` exists and lacks a rule of `shipped`. A missing file is no problem by itself:
/// the rules may be packaged elsewhere (see `refused`). Neither are extra rules: a pen without a built-in
/// profile needs a line added by hand. Nor is a missing [`TABLET_MODE_TAG`] line: the pen works without
/// it, so it arrives with the saved file when another rule is missing.
fn outdated(installed: &Path, shipped: &str) -> bool {
    match std::fs::read_to_string(installed) {
        Ok(text) => rules(shipped)
            .filter(|rule| !rule.contains(TABLET_MODE_TAG))
            .any(|rule| !rules(&text).any(|line| line == rule)),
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

    #[test]
    fn the_tablet_mode_tag_alone_does_not_make_the_installed_rules_outdated() {
        let shipped = format!("A==\"1\"\nB==\"2\"\nC==\"3\", {TABLET_MODE_TAG}\n");
        let path = std::env::temp_dir().join(format!("sky-feather-udev-{}-tag", std::process::id()));
        std::fs::write(&path, "A==\"1\"\nB==\"2\"\n").unwrap();
        assert!(!outdated(&path, &shipped));
        std::fs::write(&path, "A==\"1\"\n").unwrap();
        assert!(outdated(&path, &shipped));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn one_shipped_rule_has_the_tablet_mode_tag_and_names_the_virtual_device() {
        let tagged: Vec<&str> = rules(RULES).filter(|rule| rule.contains(TABLET_MODE_TAG)).collect();
        assert_eq!(tagged.len(), 1);
        let name = sky_feather_input::action_executor::VIRTUAL_DEVICE_NAME;
        assert!(tagged[0].contains(&format!("ATTRS{{name}}==\"{name}\"")));
    }

    /// Runs the suggested command with `sudo`, `udevadm` and `modprobe` replaced by harmless ones.
    fn run_command(script: &Path, tools: &Path) -> bool {
        let command = format!("sudo() {{ \"$@\"; }}; {}", command(script, Path::new("/nonexistent")));
        std::process::Command::new("bash")
            .args(["-c", &command])
            .env("PATH", format!("{}:{}", tools.display(), std::env::var("PATH").unwrap()))
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn the_command_installs_the_saved_rules_or_leaves_the_old_ones_alone() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("sky-feather-udev-{}-it's a folder", std::process::id()));
        let tools = folder.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        // `modprobe` fails here as where the module is built in.
        for (name, code) in [("udevadm", 0), ("modprobe", 1)] {
            std::fs::write(tools.join(name), format!("#!/bin/sh\nexit {code}\n")).unwrap();
            std::fs::set_permissions(tools.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let installed = std::env::temp_dir().join(format!("sky-feather-udev-{}-installed", std::process::id()));
        std::fs::write(&installed, "OLD==\"1\"\n").unwrap();
        let script = save(&folder, "NEW==\"1\"\n", installed.to_str().unwrap()).unwrap();
        // The saved file is gone: the command fails and the rules stay as they were.
        let saved = folder.join("70-sky-feather.rules");
        std::fs::rename(&saved, folder.join("away")).unwrap();
        assert!(!run_command(&script, &tools));
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "OLD==\"1\"\n");
        std::fs::rename(folder.join("away"), &saved).unwrap();
        assert!(run_command(&script, &tools));
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "NEW==\"1\"\n");
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::remove_file(&installed).unwrap();
    }

    #[test]
    fn the_command_is_short_in_the_home_folder_and_quoted_elsewhere() {
        let home = Path::new("/home/u");
        assert_eq!(command(Path::new("/home/u/.local/share/SkyFeather/udev.sh"), home), "sudo sh ~/.local/share/SkyFeather/udev.sh");
        assert_eq!(command(Path::new("/home/u/a b/udev.sh"), home), "sudo sh '/home/u/a b/udev.sh'");
        assert_eq!(command(Path::new("/data/udev.sh"), home), "sudo sh '/data/udev.sh'");
    }
}
