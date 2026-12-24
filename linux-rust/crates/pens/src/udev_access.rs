//! Which devices the shipped udev rules let the logged-in user read. A pen with a profile the person
//! wrote may be named by none of them; installing them again would not help it, a rule of its own does.
//!
//! Not in the original.

use std::path::Path;

/// The shipped rules.
pub const RULES: &str = include_str!("../../../udev/70-sky-feather.rules");

/// Where they are installed.
pub const INSTALLED: &str = "/etc/udev/rules.d/70-sky-feather.rules";

/// Where a rule of the person's own goes: installing the shipped rules replaces their file, not this one.
/// The name sorts before 73-seat-late.rules, which acts on the `uaccess` tag.
pub const OWN_RULES_FILE: &str = "/etc/udev/rules.d/70-sky-feather-own.rules";

/// The rule to add for the HID device at `sysfs` (`HidDevice::sysfs_path`, the canonical path); `None`
/// when a shipped rule names it.
pub fn missing_rule(sysfs: &Path) -> Option<String> {
    (!named(RULES, sysfs)).then(|| format!("SUBSYSTEM==\"hidraw\", KERNELS==\"{}\", TAG+=\"uaccess\"", pattern(sysfs)))
}

/// One English line for the command-line tools: what gives access to a node that may not be read.
pub fn hint(sysfs: &Path) -> String {
    hint_with(&std::fs::read_to_string(INSTALLED).unwrap_or_default(), sysfs)
}

fn hint_with(installed: &str, sysfs: &Path) -> String {
    if named(installed, sysfs) {
        return "the installed rules name this device but are not in force: \
                run sudo udevadm control --reload && sudo udevadm trigger"
            .to_string();
    }
    match missing_rule(sysfs) {
        None => "install udev/70-sky-feather.rules".to_string(),
        Some(line) => format!(
            "the shipped rules do not cover this device: add the line {line} to {OWN_RULES_FILE}, \
             then run sudo udevadm control --reload && sudo udevadm trigger"
        ),
    }
}

/// Whether a hidraw rule of `rules` names the device at `sysfs`. As udev's `KERNELS`, a pattern is
/// held against the device and all its parents; it is a literal, or a literal with one `*` at the end.
fn named(rules: &str, sysfs: &Path) -> bool {
    rules
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("SUBSYSTEM==\"hidraw\""))
        .filter_map(|line| line.split_once("KERNELS==\"")?.1.split_once('"'))
        .any(|(pattern, _)| {
            sysfs.components().any(|component| {
                let name = component.as_os_str().to_string_lossy();
                match pattern.strip_suffix('*') {
                    Some(prefix) => name.starts_with(prefix),
                    None => name == pattern,
                }
            })
        })
}

/// What names the device in a rule of its own, and still does after it is plugged in again.
fn pattern(sysfs: &Path) -> String {
    let name = |path: Option<&Path>| path.and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
    // An I2C client named by ACPI (`i2c-ELAN9008:00`) has the pen's own name.
    if let Some(client) = name(sysfs.parent()) {
        let acpi = client.strip_prefix("i2c-").and_then(|rest| rest.split_once(':')).filter(|(id, instance)| {
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
            let number = !instance.is_empty() && instance.chars().all(|c| c.is_ascii_alphanumeric());
            !id.is_empty() && id.chars().all(plain) && number
        });
        if let Some((id, _)) = acpi {
            return format!("i2c-{id}:*");
        }
    }
    // Otherwise the HID device's own name; the number after the dot changes on every plug.
    let device = name(Some(sysfs)).unwrap_or_default();
    match device.rsplit_once('.') {
        Some((stable, _)) => format!("{stable}.*"),
        None => device,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: &str = "/sys/devices/pci0000:00/0000:00:15.0/i2c_designware.0/i2c-0/i2c-ELAN9008:00/0018:04F3:4063.0001";
    const ACPI: &str = "/sys/devices/pci0000:00/0000:00:15.0/i2c_designware.0/i2c-0/i2c-WCOM51A5:00/0018:056A:51A5.0003";
    const USB: &str = "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/0003:056A:0357.0004";
    const DEVICE_TREE: &str = "/sys/devices/platform/soc/a80000.i2c/i2c-1/1-0014/0018:27C6:0113.0001";

    fn line(pattern: &str) -> Option<String> {
        Some(format!("SUBSYSTEM==\"hidraw\", KERNELS==\"{pattern}\", TAG+=\"uaccess\""))
    }

    #[test]
    fn a_pen_the_shipped_rules_name_needs_no_rule() {
        assert_eq!(missing_rule(Path::new(SHIPPED)), None);
        assert_eq!(hint_with("", Path::new(SHIPPED)), "install udev/70-sky-feather.rules");
    }

    #[test]
    fn installed_rules_are_not_to_be_installed_again() {
        let text = hint_with(RULES, Path::new(SHIPPED));
        assert!(text.contains("udevadm trigger") && !text.contains("install udev"), "{text}");
        assert!(hint_with(RULES, Path::new(USB)).contains("KERNELS==\"0003:056A:0357.*\""));
    }

    #[test]
    fn an_acpi_i2c_pen_is_named_by_its_client() {
        assert_eq!(missing_rule(Path::new(ACPI)), line("i2c-WCOM51A5:*"));
    }

    #[test]
    fn another_pen_is_named_by_its_hid_device_without_the_plug_number() {
        assert_eq!(missing_rule(Path::new(USB)), line("0003:056A:0357.*"));
        assert_eq!(missing_rule(Path::new(DEVICE_TREE)), line("0018:27C6:0113.*"));
    }

    #[test]
    fn the_given_line_names_the_device() {
        for path in [ACPI, USB, DEVICE_TREE].map(Path::new) {
            let rule = missing_rule(path).unwrap();
            assert!(!named(RULES, path));
            assert!(named(&rule, path), "{rule}");
            assert!(hint_with("", path).contains(&format!("add the line {rule} to {OWN_RULES_FILE}")));
        }
    }

    #[test]
    fn only_hidraw_rules_that_are_not_comments_name_a_device() {
        let path = Path::new(USB);
        assert!(!named("# SUBSYSTEM==\"hidraw\", KERNELS==\"0003:*\"\nSUBSYSTEM==\"input\", KERNELS==\"0003:*\"\n", path));
        assert!(named("SUBSYSTEM==\"hidraw\", KERNELS==\"usb1\", TAG+=\"uaccess\"\n", path));
        assert!(!named("SUBSYSTEM==\"hidraw\", KERNELS==\"usb\", TAG+=\"uaccess\"\n", path));
    }
}
