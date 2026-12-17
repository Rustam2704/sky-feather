//! The `instance` part of a digitizer's identity (`TabletId`): which of several identical
//! devices (same vendor:product) is meant. Two sides must agree on it without talking to
//! each other: the hidraw side (`sky_feather_pens`, which reads the buttons) and the
//! compositor side (KWin's tablet-tool devices, which hold the output binding and the
//! pressure curve). Both derive the ordinal from the same fact, the sysfs path of the
//! physical device, with the one rule in [`instances`]; a path is stable across suspend and
//! changes only when the device is plugged into another port.

use std::path::{Path, PathBuf};

/// The physical device a sysfs path belongs to: the bus device that carries the HID device.
/// Looks at the path itself and its ancestors for the HID device directory
/// (`0018:04F3:4063.0005`; for an evdev node that is above `input/inputN`) and returns its
/// parent (`i2c-ELAN9008:00`), so every hidraw/evdev node of one pen is the same device.
/// A USB interface directory (`1-2:1.0`) is not the device: the parent of it is. `None` when
/// the path has no HID device in it.
pub fn physical_device(sysfs_path: &Path) -> Option<PathBuf> {
    let hid = sysfs_path.ancestors().find(|dir| dir.file_name().is_some_and(|name| is_hid_directory(&name.to_string_lossy())))?;
    let mut parent = hid.parent()?;
    if parent.file_name().is_some_and(|name| is_usb_interface(&name.to_string_lossy())) {
        parent = parent.parent()?;
    }
    Some(parent.to_path_buf())
}

/// `<bus>:<vendor>:<product>.<number>`, all hexadecimal, e.g. `0018:04F3:4063.0005`.
fn is_hid_directory(name: &str) -> bool {
    let Some((ids, number)) = name.split_once('.') else { return false };
    let parts: Vec<&str> = ids.split(':').collect();
    let hex = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_hexdigit());
    parts.len() == 3 && parts.iter().all(|part| hex(part)) && hex(number)
}

/// `<bus>-<port path>:<configuration>.<interface>`, e.g. `1-2:1.0` or `3-1.4:1.1`.
fn is_usb_interface(name: &str) -> bool {
    let Some((port, interface)) = name.split_once(':') else { return false };
    let digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let Some((bus, ports)) = port.split_once('-') else { return false };
    digits(bus)
        && !ports.is_empty()
        && ports.split('.').all(digits)
        && interface.split_once('.').is_some_and(|(configuration, number)| digits(configuration) && digits(number))
}

/// The ordinal of every device among the devices with the same vendor:product: its rank
/// among their distinct physical devices, ordered by path. `devices` are `(vendor, product,
/// physical device)`; the answer is in the same order. A device whose physical device is
/// unknown (`None`) is instance 0, and so is the only device of its ids, so a machine
/// without twins gets 0 everywhere.
pub fn instances(devices: &[(i32, i32, Option<&Path>)]) -> Vec<u16> {
    devices
        .iter()
        .map(|&(vendor, product, physical)| {
            let Some(physical) = physical else { return 0 };
            let mut twins: Vec<&Path> = devices
                .iter()
                .filter(|(v, p, _)| (*v, *p) == (vendor, product))
                .filter_map(|(_, _, other)| *other)
                .collect();
            twins.sort();
            twins.dedup();
            let rank = twins.iter().position(|&other| other == physical).unwrap_or(0);
            u16::try_from(rank).unwrap_or(u16::MAX)
        })
        .collect()
}

/// The physical device of KWin's input device `sys_name` (`event5`), read from sysfs; `None`
/// when the node is gone or is not behind a HID device.
pub fn physical_device_of_event_node(sys_name: &str) -> Option<PathBuf> {
    // A name from the bus must stay a plain file name under /sys/class/input.
    if sys_name.is_empty() || sys_name.contains('/') || sys_name == ".." || sys_name == "." {
        return None;
    }
    let node = std::fs::canonicalize(Path::new("/sys/class/input").join(sys_name).join("device")).ok()?;
    physical_device(&node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hidraw_and_the_evdev_side_find_the_same_physical_device() {
        let i2c = "/sys/devices/pci0000:00/0000:00:15.0/i2c_designware.0/i2c-1/i2c-ELAN9008:00";
        let hidraw = PathBuf::from(format!("{i2c}/0018:04F3:4063.0005"));
        let evdev = PathBuf::from(format!("{i2c}/0018:04F3:4063.0005/input/input12"));
        assert_eq!(physical_device(&hidraw), Some(PathBuf::from(i2c)));
        assert_eq!(physical_device(&evdev), Some(PathBuf::from(i2c)));
        // Another collection of the same pen is the same device.
        assert_eq!(physical_device(&PathBuf::from(format!("{i2c}/0018:04F3:4063.0006"))), Some(PathBuf::from(i2c)));
    }

    #[test]
    fn a_usb_interface_is_not_the_device() {
        let usb = "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2";
        let first = PathBuf::from(format!("{usb}/1-2:1.0/0003:056A:0314.0007"));
        let second = PathBuf::from(format!("{usb}/1-2:1.1/0003:056A:0314.0008/input/input20"));
        assert_eq!(physical_device(&first), Some(PathBuf::from(usb)));
        assert_eq!(physical_device(&second), Some(PathBuf::from(usb)));
    }

    #[test]
    fn a_path_without_a_hid_device_has_no_physical_device() {
        assert_eq!(physical_device(Path::new("/sys/devices/virtual/input/input3")), None);
        assert_eq!(physical_device(Path::new("/")), None);
    }

    #[test]
    fn a_machine_without_twins_gets_instance_zero_everywhere() {
        let main = Path::new("/sys/i2c-ELAN9008:00");
        let lower = Path::new("/sys/i2c-ELAN9009:00");
        // The owner's two panels (04F3:4063 and 04F3:4068), several nodes of one device, a device with no path.
        let devices = [
            (0x04F3, 0x4063, Some(main)),
            (0x04F3, 0x4063, Some(main)),
            (0x04F3, 0x4068, Some(lower)),
            (0x1234, 0x0001, None),
        ];
        assert_eq!(instances(&devices), vec![0, 0, 0, 0]);
    }

    #[test]
    fn twins_are_numbered_by_path_whatever_the_order_they_are_listed_in() {
        let first = Path::new("/sys/devices/a/i2c-ELAN9008:00");
        let second = Path::new("/sys/devices/b/i2c-ELAN9008:00");
        let other = Path::new("/sys/devices/a/i2c-ELAN9009:00");
        let listed = [(1, 2, Some(second)), (1, 2, Some(first)), (1, 3, Some(other)), (1, 2, Some(second))];
        assert_eq!(instances(&listed), vec![1, 0, 0, 1]);
        let reversed = [(1, 2, Some(first)), (1, 2, Some(second))];
        assert_eq!(instances(&reversed), vec![0, 1]);
    }

    #[test]
    fn a_device_node_name_cannot_leave_the_input_class_directory() {
        assert_eq!(physical_device_of_event_node("../../etc"), None);
        assert_eq!(physical_device_of_event_node(""), None);
    }
}
