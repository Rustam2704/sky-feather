//! Replacement for the HidSharp library on Linux: enumerates `/sys/class/hidraw`
//! and parses report descriptors (HID 1.11 short items).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One HID device as seen through hidraw/sysfs.
#[derive(Debug, Clone)]
pub struct HidDevice {
    /// `/dev/hidrawN`.
    pub hidraw_path: PathBuf,
    /// Canonicalised `/sys/class/hidraw/hidrawN/device`.
    pub sysfs_path: PathBuf,
    /// `HID_NAME` from `<sysfs>/uevent`.
    pub name: String,
    /// Vendor id from `HID_ID=BBBB:VVVVVVVV:PPPPPPPP`.
    pub vendor_id: i32,
    /// Product id from `HID_ID=BBBB:VVVVVVVV:PPPPPPPP`.
    pub product_id: i32,
    /// Match string: `"<sysfs_path> <HID_NAME> <HID_PHYS> <MODALIAS>"`.
    pub device_path: String,
}

/// Enumerates `/sys/class/hidraw/*`, sorted by name; unreadable entries are skipped.
pub fn get_hid_devices() -> Vec<HidDevice> {
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else {
        return Vec::new();
    };
    let mut devices: Vec<HidDevice> = entries
        .flatten()
        .filter_map(|entry| read_device(&entry.file_name().to_string_lossy(), &entry.path()))
        .collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.hidraw_path.cmp(&b.hidraw_path)));
    devices
}

fn read_device(node: &str, entry: &Path) -> Option<HidDevice> {
    let sysfs_path = fs::canonicalize(entry.join("device")).ok()?;
    let uevent = fs::read_to_string(sysfs_path.join("uevent")).ok()?;

    let (mut hid_id, mut name, mut phys, mut modalias) = (None, String::new(), String::new(), String::new());
    for line in uevent.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        match key {
            "HID_ID" => hid_id = Some(value.to_string()),
            "HID_NAME" => name = value.to_string(),
            "HID_PHYS" => phys = value.to_string(),
            "MODALIAS" => modalias = value.to_string(),
            _ => {}
        }
    }

    let hid_id = hid_id?;
    let mut parts = hid_id.split(':');
    let _bus = parts.next()?;
    let vendor_id = i32::from_str_radix(parts.next()?.trim(), 16).ok()?;
    let product_id = i32::from_str_radix(parts.next()?.trim(), 16).ok()?;

    let device_path = format!("{} {} {} {}", sysfs_path.display(), name, phys, modalias);
    Some(HidDevice {
        hidraw_path: PathBuf::from("/dev").join(node),
        sysfs_path,
        name,
        vendor_id,
        product_id,
        device_path,
    })
}

impl HidDevice {
    /// Reads and parses `<sysfs_path>/report_descriptor`.
    pub fn get_report_descriptor(&self) -> io::Result<ReportDescriptor> {
        let bytes = fs::read(self.sysfs_path.join("report_descriptor"))?;
        Ok(parse_report_descriptor(&bytes))
    }

    pub fn get_product_name(&self) -> String {
        self.name.clone()
    }
}

/// The parts of a report descriptor the pen code needs.
#[derive(Debug, Clone, Default)]
pub struct ReportDescriptor {
    /// Usage of every top-level collection, as `(page << 16) | usage`.
    pub application_usages: Vec<u32>,
    /// Every Input main item.
    pub input_items: Vec<DataItem>,
}

/// One Input main item with the usages that were declared for it.
#[derive(Debug, Clone)]
pub struct DataItem {
    /// Usage of the top-level collection the item belongs to (0 outside any). One
    /// hidraw node carries every top-level collection of the interface — a touch
    /// screen and its pen, for instance — where Windows shows one device per collection.
    pub application_usage: u32,
    pub report_id: u8,
    pub usages: Vec<u32>,
    pub logical_maximum: i32,
}

#[derive(Clone, Default)]
struct Global {
    usage_page: u32,
    logical_minimum: i32,
    logical_maximum_raw: u32,
    logical_maximum_size: usize,
    report_id: u8,
}

impl Global {
    fn logical_maximum(&self) -> i32 {
        let raw = self.logical_maximum_raw;
        if self.logical_minimum >= 0 {
            // A non-negative range: the maximum is unsigned (e.g. 0xFFFF in two bytes).
            i32::try_from(raw).unwrap_or(i32::MAX)
        } else {
            sign_extend(raw, self.logical_maximum_size)
        }
    }
}

fn sign_extend(value: u32, size: usize) -> i32 {
    match size {
        1 => value as u8 as i8 as i32,
        2 => value as u16 as i16 as i32,
        _ => value as i32,
    }
}

fn full_usage(page: u32, size: usize, value: u32) -> u32 {
    if size == 4 { value } else { (page << 16) | (value & 0xFFFF) }
}

/// Plain HID 1.11 short-item walker. Never panics on truncated input.
pub fn parse_report_descriptor(bytes: &[u8]) -> ReportDescriptor {
    let mut result = ReportDescriptor::default();
    let mut global = Global::default();
    let mut stack: Vec<Global> = Vec::new();
    let mut usages: Vec<u32> = Vec::new();
    let mut usage_min: Option<u32> = None;
    let mut usage_max: Option<u32> = None;
    let mut depth = 0u32;
    let mut application_usage = 0u32;
    let mut i = 0usize;

    while i < bytes.len() {
        let prefix = bytes[i];
        if prefix == 0xFE {
            // Long item: skipped (prefix, data size, tag, data).
            let length = bytes.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + length;
            continue;
        }
        let size = match prefix & 3 {
            3 => 4,
            n => n as usize,
        };
        let start = i + 1;
        let end = start + size;
        if end > bytes.len() {
            break;
        }
        let value = bytes[start..end]
            .iter()
            .enumerate()
            .fold(0u32, |acc, (n, b)| acc | (u32::from(*b) << (8 * n)));
        i = end;

        let kind = (prefix >> 2) & 3;
        let tag = prefix >> 4;
        let mut main_item = false;
        match (kind, tag) {
            // Global items.
            (1, 0x0) => global.usage_page = value,
            (1, 0x1) => global.logical_minimum = sign_extend(value, size),
            (1, 0x2) => {
                global.logical_maximum_raw = value;
                global.logical_maximum_size = size;
            }
            (1, 0x8) => global.report_id = value as u8,
            (1, 0xA) => stack.push(global.clone()),
            (1, 0xB) => {
                if let Some(saved) = stack.pop() {
                    global = saved;
                }
            }
            // Local items.
            (2, 0x0) => usages.push(full_usage(global.usage_page, size, value)),
            (2, 0x1) => usage_min = Some(full_usage(global.usage_page, size, value)),
            (2, 0x2) => usage_max = Some(full_usage(global.usage_page, size, value)),
            // Main items.
            (0, 0x8) => {
                main_item = true;
                let mut item_usages = usages.clone();
                if let (Some(min), Some(max)) = (usage_min, usage_max) {
                    let last = max.min(min.saturating_add(255));
                    item_usages.extend(min..=last);
                }
                result.input_items.push(DataItem {
                    application_usage,
                    report_id: global.report_id,
                    usages: item_usages,
                    logical_maximum: global.logical_maximum(),
                });
            }
            (0, 0x9) | (0, 0xB) => main_item = true,
            (0, 0xA) => {
                main_item = true;
                if depth == 0 {
                    application_usage = usages.first().copied().unwrap_or(0);
                    if application_usage != 0 {
                        result.application_usages.push(application_usage);
                    }
                }
                depth += 1;
            }
            (0, 0xC) => {
                main_item = true;
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    application_usage = 0;
                }
            }
            _ => {}
        }

        if main_item {
            usages.clear();
            usage_min = None;
            usage_max = None;
        }
    }
    result
}
