//! Translation of `SkyFeather.Probe/Program.cs`: dumps the HID description of the
//! WACF2200 pen (identifiers, open check, raw report descriptor, decoded items,
//! top-level collections and input data items) into a text file.
//! Usage: `probe [output-file] [keyword]` (defaults: `<keyword>-hid.txt` in the current
//! folder, keyword `wacf2200`). The keyword is matched against the device's own name, as a
//! profile's `pathKeyword`. Only digitizers (HID usage page 0x0D) are described; an
//! existing output file is never overwritten.

use std::fs;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use sky_feather_pens::hid::{get_hid_devices, HidDevice};
use sky_feather_pens::pen_profile_resolver::path_contains;
use sky_feather_pens::udev_access;

const WACOM_VENDOR_ID: i32 = 0x056A;

fn main() {
    let keyword = std::env::args().nth(2).unwrap_or_else(|| "wacf2200".to_string()).to_lowercase();
    if keyword.trim().is_empty() {
        eprintln!("usage: probe [output-file] [keyword of the device's name]");
        sky_feather_base::log::flush();
        std::process::exit(2);
    }
    let output: PathBuf = match std::env::args().nth(1) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(format!("{keyword}-hid.txt")),
    };
    let mut lines: Vec<String> = Vec::new();
    let mut opened = false;
    let mut failures: Vec<String> = Vec::new();

    for device in get_hid_devices() {
        // The default keyword is the Wacom WACF2200 of the original; another keyword
        // selects any vendor's digitizer.
        if keyword == "wacf2200" && device.vendor_id != WACOM_VENDOR_ID {
            continue;
        }
        if !path_contains(&device, &keyword) {
            continue;
        }
        if !device.get_report_descriptor().is_ok_and(|descriptor| descriptor.application_usages.iter().any(|usage| usage >> 16 == 0x0D)) {
            continue;
        }
        match describe(&device, &mut lines) {
            Ok(()) => opened = true,
            Err(failure) => failures.push(failure),
        }
        lines.push(String::new());
    }
    if lines.is_empty() {
        eprintln!("No digitizer matches \"{keyword}\"; nothing written.");
        sky_feather_base::log::flush();
        std::process::exit(1);
    }

    let full = std::path::absolute(&output).unwrap_or_else(|_| output.clone());
    if let Some(parent) = full.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!("Cannot create {}: {err}", parent.display());
            sky_feather_base::log::flush();
            std::process::exit(1);
        }
    }
    let mut text = lines.join("\n");
    text.push('\n');
    let written = fs::OpenOptions::new().write(true).create_new(true).open(&full).and_then(|mut file| file.write_all(text.as_bytes()));
    if let Err(err) = written {
        eprintln!("Cannot write {}: {err}", full.display());
        sky_feather_base::log::flush();
        std::process::exit(1);
    }
    println!("Saved {} lines to {}", lines.len(), full.display());
    // The description comes from sysfs and is complete, but the program could not read this pen.
    if !opened {
        eprintln!("{}", unopened_text(&keyword, &failures));
        sky_feather_base::log::flush();
        std::process::exit(1);
    }
    sky_feather_base::log::flush();
}

/// One node that did not open. Only a refused permission is something access rules can mend.
fn open_failure(node: &Path, err: &std::io::Error, hint: impl FnOnce() -> String) -> String {
    let text = format!("{}: {err}", node.display());
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        format!("{text} ({})", hint())
    } else {
        text
    }
}

fn unopened_text(keyword: &str, failures: &[String]) -> String {
    format!("Digitizer(s) matching \"{keyword}\" found, but none could be opened:\n  {}", failures.join("\n  "))
}

/// Appends the device's description; `Err` says why its node could not be opened.
fn describe(device: &HidDevice, lines: &mut Vec<String>) -> Result<(), String> {
    lines.push(format!("DEVICE {}", device.device_path));
    lines.push(format!(
        "VID={:04X} PID={:04X} HIDRAW={} NAME={}",
        device.vendor_id,
        device.product_id,
        device.hidraw_path.display(),
        device.name
    ));
    // Opening the node read-only is the Linux counterpart of `TryOpen`.
    let open = match File::open(&device.hidraw_path) {
        Ok(_) => {
            lines.push("OPEN=YES".to_string());
            Ok(())
        }
        Err(err) => {
            let failure = open_failure(&device.hidraw_path, &err, || udev_access::hint(&device.sysfs_path));
            lines.push("OPEN=NO".to_string());
            lines.push(format!("  {failure}"));
            Err(failure)
        }
    };

    match fs::read(device.sysfs_path.join("report_descriptor")) {
        Ok(raw) => {
            lines.push(format!("RAW {}", hex(&raw)));
            decode_items(&raw, lines);
        }
        Err(err) => lines.push(format!("ERROR {}: {err}", io_kind(&err))),
    }

    match device.get_report_descriptor() {
        Ok(descriptor) => {
            lines.push(format!("TOP {}", usages_text(&descriptor.application_usages)));
            for item in &descriptor.input_items {
                lines.push(format!(
                    "  DATA report_id={} logical_max={} usages={}",
                    item.report_id,
                    item.logical_maximum,
                    usages_text(&item.usages)
                ));
            }
        }
        Err(err) => lines.push(format!("ERROR {}: {err}", io_kind(&err))),
    }
    open
}

fn io_kind(err: &std::io::Error) -> String {
    format!("{:?}", err.kind())
}

fn usages_text(usages: &[u32]) -> String {
    usages.iter().map(|u| format!("0x{u:08X}")).collect::<Vec<_>>().join(",")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// Walks the descriptor as HID short items and prints one line per item.
fn decode_items(bytes: &[u8], lines: &mut Vec<String>) {
    let mut i = 0usize;
    while i < bytes.len() {
        let prefix = bytes[i];
        if prefix == 0xFE {
            let length = bytes.get(i + 1).copied().unwrap_or(0) as usize;
            lines.push(format!("LONG tag=0x{:02X} length={length}", bytes.get(i + 2).copied().unwrap_or(0)));
            i += 3 + length;
            continue;
        }
        let size = match prefix & 3 {
            3 => 4,
            n => n as usize,
        };
        let end = i + 1 + size;
        if end > bytes.len() {
            lines.push(format!("TRUNCATED at {i}"));
            break;
        }
        let value = bytes[i + 1..end]
            .iter()
            .enumerate()
            .fold(0u32, |acc, (n, b)| acc | (u32::from(*b) << (8 * n)));
        lines.push(format!("{} 0x{value:0width$X}", item_name(prefix), width = size * 2));
        i = end;
    }
}

fn item_name(prefix: u8) -> &'static str {
    let tag = prefix >> 4;
    match (((prefix >> 2) & 3), tag) {
        (0, 0x8) => "Input",
        (0, 0x9) => "Output",
        (0, 0xA) => "Collection",
        (0, 0xB) => "Feature",
        (0, 0xC) => "EndCollection",
        (1, 0x0) => "UsagePage",
        (1, 0x1) => "LogicalMinimum",
        (1, 0x2) => "LogicalMaximum",
        (1, 0x3) => "PhysicalMinimum",
        (1, 0x4) => "PhysicalMaximum",
        (1, 0x5) => "UnitExponent",
        (1, 0x6) => "Unit",
        (1, 0x7) => "ReportSize",
        (1, 0x8) => "ReportID",
        (1, 0x9) => "ReportCount",
        (1, 0xA) => "Push",
        (1, 0xB) => "Pop",
        (2, 0x0) => "Usage",
        (2, 0x1) => "UsageMinimum",
        (2, 0x2) => "UsageMaximum",
        (2, 0x3) => "DesignatorIndex",
        (2, 0x4) => "DesignatorMinimum",
        (2, 0x5) => "DesignatorMaximum",
        (2, 0x7) => "StringIndex",
        (2, 0x8) => "StringMinimum",
        (2, 0x9) => "StringMaximum",
        (2, 0xA) => "Delimiter",
        _ => "Item",
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};
    use std::path::Path;

    use super::{open_failure, unopened_text};

    #[test]
    fn access_hint_only_for_a_refused_permission() {
        let node = Path::new("/dev/hidraw7");
        let refused = open_failure(node, &Error::from(ErrorKind::PermissionDenied), || "HINT".to_string());
        let gone = open_failure(node, &Error::from(ErrorKind::NotFound), || "HINT".to_string());
        assert!(refused.starts_with("/dev/hidraw7: ") && refused.ends_with(" (HINT)"));
        assert!(gone.starts_with("/dev/hidraw7: ") && !gone.contains("HINT"));
        let text = unopened_text("mypen", &[refused.clone(), gone.clone()]);
        assert!(text.contains("\"mypen\"") && text.contains(&refused) && text.contains(&gone));
    }
}
