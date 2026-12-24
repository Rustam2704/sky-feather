//! Translation of `SkyFeather.ButtonProbe/Program.cs`.
//!
//! Diagnostic only: shows what the WACF2200 side buttons actually emit. Opens every
//! hidraw node of the device (one per top level collection) and prints each input
//! report as hex, marking which bytes changed against the previous report of the
//! same node. The Windows Raw Input registration, the low level mouse/keyboard
//! hooks and the probe window have no Linux counterpart and are dropped; the
//! output goes to the console and to `buttonprobe.log` in the log directory.
//! Usage: `button_probe [keyword]` (default `wacf2200`), matched against the device's own
//! name as a profile's `pathKeyword`.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use sky_feather_base::app_paths;
use sky_feather_pens::hid::{get_hid_devices, HidDevice};
use sky_feather_pens::pen_profile_resolver::path_contains;
use sky_feather_pens::udev_access;

/// Console plus log file behind one lock, so lines of different threads never mix.
struct Sink {
    stdout: io::Stdout,
    file: Option<File>,
}

type SharedSink = Arc<Mutex<Sink>>;

fn log(sink: &SharedSink, line: &str) {
    let stamped = if line.is_empty() {
        String::new()
    } else {
        format!("{}  {line}", chrono::Local::now().format("%H:%M:%S%.3f"))
    };
    let Ok(mut guard) = sink.lock() else { return };
    let _ = writeln!(guard.stdout, "{stamped}");
    if let Some(file) = guard.file.as_mut() {
        let _ = writeln!(file, "{stamped}");
    }
}

/// Whether a top-level collection of the device is on the Digitizers usage page.
fn is_digitizer(application_usages: &[u32]) -> bool {
    application_usages.iter().any(|usage| usage >> 16 == 0x0D)
}

/// Why nothing is being read: a wrong keyword and a node without access must not look alike.
fn no_reader_text(keyword: &str, found: usize) -> String {
    if found == 0 {
        format!("No digitizer matches \"{keyword}\".")
    } else {
        format!("Found {found} node(s) of digitizers matching \"{keyword}\", but none may be read or opened (see above).")
    }
}

fn main() {
    let log_path: PathBuf = app_paths::log_directory().join("buttonprobe.log");
    let file = log_path
        .parent()
        .and_then(|dir| std::fs::create_dir_all(dir).ok())
        // The log holds raw input reports: readable by the user only, also when it already existed.
        .and_then(|()| OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&log_path).ok())
        .inspect(|file| {
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        });
    let sink: SharedSink = Arc::new(Mutex::new(Sink { stdout: io::stdout(), file }));

    // Which device to watch: a keyword of its own name, matched as a profile's
    // `pathKeyword`, so that what works here works in a profile. The original is fixed to
    // the WACF2200; that stays the default.
    let keyword = std::env::args().nth(1).unwrap_or_else(|| "wacf2200".to_string());
    if keyword.trim().is_empty() {
        eprintln!("usage: button_probe [keyword of the device's name], e.g. wacf2200");
        sky_feather_base::log::flush();
        std::process::exit(2);
    }

    log(&sink, "=== HID device inventory ===");
    let mut targets: Vec<HidDevice> = Vec::new();
    for device in get_hid_devices() {
        if !path_contains(&device, &keyword) {
            continue;
        }
        let descriptor = device.get_report_descriptor();
        // Only digitizers (HID usage page 0x0D) are read: a keyword that also matches a
        // keyboard or a mouse must not log keystrokes.
        if !descriptor.as_ref().is_ok_and(|descriptor| is_digitizer(&descriptor.application_usages)) {
            continue;
        }
        let usages = match descriptor {
            Ok(descriptor) => descriptor
                .application_usages
                .iter()
                .map(|u| format!("page=0x{:04X} usage=0x{:04X}", u >> 16, u & 0xFFFF))
                .collect::<Vec<_>>()
                .join("; "),
            Err(err) => format!("descriptor unreadable: {err}"),
        };
        log(
            &sink,
            &format!(
                "  vid={:04X} pid={:04X} {}  {}  [{usages}]",
                device.vendor_id,
                device.product_id,
                device.hidraw_path.display(),
                device.device_path
            ),
        );
        targets.push(device);
    }

    let found = targets.len();
    log(&sink, &format!("=== Reading {found} collections ==="));
    let mut workers = Vec::new();
    for device in targets {
        let tag = device
            .hidraw_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "?".to_string());
        match File::open(&device.hidraw_path) {
            Ok(file) => {
                let sink = Arc::clone(&sink);
                workers.push(thread::spawn(move || read_reports(file, &tag, &sink)));
            }
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => log(
                &sink,
                &format!("{}: {err} ({})", device.hidraw_path.display(), udev_access::hint(&device.sysfs_path)),
            ),
            Err(err) => log(&sink, &format!("{}: open failed: {err}", device.hidraw_path.display())),
        }
    }

    if workers.is_empty() {
        log(&sink, &no_reader_text(&keyword, found));
        sky_feather_base::log::flush();
        std::process::exit(1);
    }
    log(&sink, "");
    log(&sink, ">>> PRESS THE PEN SIDE BUTTONS NOW <<<");
    // Ctrl+C simply ends the process.
    for worker in workers {
        let _ = worker.join();
    }
    sky_feather_base::log::flush();
}

/// One `read()` is one report, byte 0 is the report id.
fn read_reports(mut file: File, tag: &str, sink: &SharedSink) {
    let mut buffer = [0u8; 4096];
    let mut previous: Vec<u8> = Vec::new();
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => {
                let report = &buffer[..count];
                let hex: String = report.iter().map(|b| format!("{b:02X}")).collect();
                log(sink, &format!("HID  {tag}  {hex}{}", changes(&previous, report)));
                previous = report.to_vec();
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => {
                log(sink, &format!("{tag}: read failed: {err}"));
                return;
            }
        }
    }
}

/// Lists the bytes (and bits) that differ from the previous report of the same node.
fn changes(previous: &[u8], current: &[u8]) -> String {
    if previous.len() != current.len() || previous.first() != current.first() {
        return String::new();
    }
    let parts: Vec<String> = current
        .iter()
        .zip(previous)
        .enumerate()
        .filter(|(_, (now, before))| now != before)
        .map(|(index, (now, before))| format!("[{index}] {before:02X}->{now:02X} bits=0x{:02X}", now ^ before))
        .collect();
    if parts.is_empty() { String::new() } else { format!("   changed: {}", parts.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::{is_digitizer, no_reader_text};

    #[test]
    fn no_reader_text_tells_no_match_from_no_access() {
        let none = no_reader_text("MyPen", 0);
        let closed = no_reader_text("MyPen", 2);
        assert!(none.contains("\"MyPen\"") && closed.contains("\"MyPen\""));
        assert!(closed.contains('2'));
        assert_ne!(none, closed);
    }

    #[test]
    fn only_digitizer_collections_are_read() {
        assert!(is_digitizer(&[0x0001_0002, 0x000D_0002]));
        assert!(!is_digitizer(&[0x0001_0006, 0x0001_0002, 0x000C_0001]));
        assert!(!is_digitizer(&[]));
    }
}
