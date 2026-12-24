//! Translation of `SkyFeather.Probe/Program.cs`: dumps the HID description of the
//! WACF2200 pen (identifiers, open check, raw report descriptor, decoded items,
//! top-level collections and input data items) into a text file.
//! Usage: `probe [output-file] [path keyword]` (defaults: `<keyword>-hid.txt` in the current
//! folder, keyword `wacf2200`). Only digitizers (HID usage page 0x0D) are described; an
//! existing output file is never overwritten.

use std::fs;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use sky_feather_pens::hid::{get_hid_devices, HidDevice};

const WACOM_VENDOR_ID: i32 = 0x056A;

fn main() {
    let keyword = std::env::args().nth(2).unwrap_or_else(|| "wacf2200".to_string()).to_lowercase();
    if keyword.trim().is_empty() {
        eprintln!("usage: probe [output-file] [path keyword]");
        sky_feather_base::log::flush();
        std::process::exit(2);
    }
    let output: PathBuf = match std::env::args().nth(1) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(format!("{keyword}-hid.txt")),
    };
    let mut lines: Vec<String> = Vec::new();

    for device in get_hid_devices() {
        // The default keyword is the Wacom WACF2200 of the original; another keyword
        // selects any vendor's digitizer.
        if keyword == "wacf2200" && device.vendor_id != WACOM_VENDOR_ID {
            continue;
        }
        if !device.device_path.to_lowercase().contains(&keyword) {
            continue;
        }
        if !device.get_report_descriptor().is_ok_and(|descriptor| descriptor.application_usages.iter().any(|usage| usage >> 16 == 0x0D)) {
            continue;
        }
        describe(&device, &mut lines);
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
    sky_feather_base::log::flush();
}

fn describe(device: &HidDevice, lines: &mut Vec<String>) {
    lines.push(format!("DEVICE {}", device.device_path));
    lines.push(format!(
        "VID={:04X} PID={:04X} HIDRAW={} NAME={}",
        device.vendor_id,
        device.product_id,
        device.hidraw_path.display(),
        device.name
    ));
    // Opening the node read-only is the Linux counterpart of `TryOpen`.
    match File::open(&device.hidraw_path) {
        Ok(_) => lines.push("OPEN=YES".to_string()),
        Err(err) => {
            lines.push("OPEN=NO".to_string());
            lines.push(format!("  {}: {err} (install udev/70-sky-feather.rules)", device.hidraw_path.display()));
        }
    }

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

