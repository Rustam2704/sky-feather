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

    /// The device's own name components, for matching a profile keyword: `HID_NAME` (for an
    /// ACPI/I2C device `ELAN9008:00 04F3:4063`), its own sysfs directory (`0018:04F3:4063.0001`)
    /// and the directory of the bus device it hangs on (`i2c-ELAN9008:00`). The rest of the
    /// path (controllers, hubs, other devices) and `HID_PHYS`/`MODALIAS` are not the device's name.
    pub fn name_components(&self) -> Vec<String> {
        let mut components = vec![self.name.clone()];
        let mut path = self.sysfs_path.as_path();
        for _ in 0..2 {
            if let Some(name) = path.file_name() {
                components.push(name.to_string_lossy().into_owned());
            }
            match path.parent() {
                Some(parent) => path = parent,
                None => break,
            }
        }
        components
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

/// A local Usage as the kernel keeps it: the value and the size in bytes of the item that
/// declared it (a 4-byte usage carries its own page).
type LocalUsage = (u32, usize);

/// Kernel `complete_usage` (`drivers/hid/hid-core.c`):
/// `usage[index] &= 0xFFFF; usage[index] |= (global.usage_page & 0xFFFF) << 16;`
fn complete_usage(usage: &mut u32, page: u32) {
    *usage = (*usage & 0xFFFF) | ((page & 0xFFFF) << 16);
}

/// Kernel `hid_add_usage`: "If Usage item only includes usage id, concatenate it with
/// currently defined usage page" (`if (size <= 2) complete_usage(...)`). The page is the one
/// in force now; `concatenate_last_usage_page` corrects it at the main item.
fn add_usage(usages: &mut Vec<LocalUsage>, page: u32, size: usize, value: u32) {
    let mut usage = value;
    if size <= 2 {
        complete_usage(&mut usage, page);
    }
    usages.push((usage, size));
}

/// Kernel `hid_concatenate_last_usage_page`, called at the start of every main item: walking
/// back from the last usage, a usage of 16 bits or less whose page is not the last declared
/// Usage Page gets that page ("Concatenate usage page again only if last declared Usage Page
/// has not been already used in previous usages concatenation"; extended usages are ignored).
/// This is what makes `Usage` before `Usage Page` in the same scope come out right.
fn concatenate_last_usage_page(usages: &mut [LocalUsage], page: u32) {
    for (usage, size) in usages.iter_mut().rev() {
        if *size > 2 {
            continue;
        }
        if *usage >> 16 == page & 0xFFFF {
            break;
        }
        complete_usage(usage, page);
    }
}

/// Plain HID 1.11 short-item walker. Never panics on truncated input.
pub fn parse_report_descriptor(bytes: &[u8]) -> ReportDescriptor {
    let mut result = ReportDescriptor::default();
    let mut global = Global::default();
    let mut stack: Vec<Global> = Vec::new();
    let mut usages: Vec<LocalUsage> = Vec::new();
    let mut usage_min: Option<u32> = None;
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
            (2, 0x0) => add_usage(&mut usages, global.usage_page, size, value),
            (2, 0x1) => usage_min = Some(value),
            // As in the kernel, the range is expanded into single usages when the maximum
            // arrives, each added like a Usage item of the maximum's size.
            (2, 0x2) => {
                if let Some(min) = usage_min {
                    for n in min..=value.min(min.saturating_add(255)) {
                        add_usage(&mut usages, global.usage_page, size, n);
                    }
                }
            }
            // Main items.
            (0, 0x8) => {
                main_item = true;
                concatenate_last_usage_page(&mut usages, global.usage_page);
                result.input_items.push(DataItem {
                    application_usage,
                    report_id: global.report_id,
                    usages: usages.iter().map(|(usage, _)| *usage).collect(),
                    logical_maximum: global.logical_maximum(),
                });
            }
            (0, 0x9) | (0, 0xB) => main_item = true,
            (0, 0xA) => {
                main_item = true;
                concatenate_last_usage_page(&mut usages, global.usage_page);
                if depth == 0 {
                    application_usage = usages.first().map_or(0, |(usage, _)| *usage);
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
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEN: u32 = 0x000D_0002;

    /// Reads the real report descriptors of the owner's pens (sysfs only, no /dev node is opened):
    /// the usage-page handling must still find the pen collection with report id 7.
    #[test]
    #[ignore = "needs the owner's ELAN9008 / ELAN9009 pens"]
    fn real_elan_pens_still_expose_the_pen_collection_with_report_id_7() {
        let mut checked = Vec::new();
        for entry in std::fs::read_dir("/sys/class/hidraw").unwrap().flatten() {
            let device = entry.path().join("device");
            let Ok(uevent) = std::fs::read_to_string(device.join("uevent")) else { continue };
            let name = uevent.lines().find_map(|line| line.strip_prefix("HID_NAME=")).unwrap_or("");
            if !(name.contains("ELAN9008") || name.contains("ELAN9009")) {
                continue;
            }
            let Ok(bytes) = std::fs::read(device.join("report_descriptor")) else { continue };
            let descriptor = parse_report_descriptor(&bytes);
            if !descriptor.application_usages.contains(&PEN) {
                // A node of the same device that carries only other collections (touch).
                continue;
            }
            assert!(
                descriptor.input_items.iter().any(|item| item.application_usage == PEN && item.report_id == 7),
                "{name} ({}): no input item of the pen collection with report id 7: {:?}",
                entry.file_name().to_string_lossy(),
                descriptor.input_items
            );
            checked.push(name.to_owned());
        }
        println!("pen collections checked: {checked:?}");
        assert!(!checked.is_empty(), "no ELAN9008 / ELAN9009 hidraw node with a pen collection found");
    }

    #[test]
    fn usage_page_before_usage_is_the_normal_order() {
        // Usage Page (Digitizers) Usage (Pen) Collection (Application) End Collection
        let d = parse_report_descriptor(&[0x05, 0x0D, 0x09, 0x02, 0xA1, 0x01, 0xC0]);
        assert_eq!(d.application_usages, vec![PEN]);
    }

    #[test]
    fn usage_before_usage_page_gets_the_page_at_the_main_item() {
        // Usage (Pen) Usage Page (Digitizers) Collection (Application): the kernel gives
        // the usage the last declared page at the main item.
        let d = parse_report_descriptor(&[0x09, 0x02, 0x05, 0x0D, 0xA1, 0x01, 0xC0]);
        assert_eq!(d.application_usages, vec![PEN]);
    }

    #[test]
    fn earlier_usage_with_its_own_page_is_kept() {
        // Usage Page (Generic Desktop) Usage (X) Usage Page (Digitizers) Usage (Pen) Input:
        // Walking back from the last usage stops at the first one already on the last page,
        // so X keeps the Generic Desktop page it was declared under.
        let d = parse_report_descriptor(&[0x05, 0x01, 0x09, 0x30, 0x05, 0x0D, 0x09, 0x02, 0x81, 0x02]);
        assert_eq!(d.input_items[0].usages, vec![0x0001_0030, PEN]);
    }

    #[test]
    fn extended_usage_keeps_its_own_page() {
        // Usage Page (Digitizers) Usage (4 bytes: page 1, id 2) Usage Page (Digitizers) Collection
        let d = parse_report_descriptor(&[0x05, 0x01, 0x0B, 0x02, 0x00, 0x01, 0x00, 0x05, 0x0D, 0xA1, 0x01, 0xC0]);
        assert_eq!(d.application_usages, vec![0x0001_0002]);
    }

    #[test]
    fn usage_range_follows_the_page_at_the_main_item() {
        // Usage Minimum (1) Usage Maximum (2) Usage Page (Button) Input
        let d = parse_report_descriptor(&[0x19, 0x01, 0x29, 0x02, 0x05, 0x09, 0x81, 0x02]);
        assert_eq!(d.input_items[0].usages, vec![0x0009_0001, 0x0009_0002]);
    }
}

#[cfg(test)]
mod hid_random {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    const BASE: &[u8] = &[
        0x05, 0x0D, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x07, 0x09, 0x20, 0xA1, 0x00, 0x09, 0x42, 0x09, 0x44, 0x09, 0x5A,
        0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x03, 0x81, 0x02, 0xA4, 0x05, 0x01, 0x09, 0x30, 0x27, 0xFF, 0xFF,
        0xFF, 0xFF, 0x77, 0xFF, 0xFF, 0xFF, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x81, 0x02, 0xB4, 0x1B, 0, 0, 0, 0,
        0x2B, 0xFF, 0xFF, 0xFF, 0xFF, 0x81, 0x02, 0xC0, 0xC0,
    ];
    const SPANS: &[&[u8]] = &[
        &[0x1B, 0xFF, 0xFF, 0xFF, 0xFF], &[0x2B, 0xFF, 0xFF, 0xFF, 0xFF], &[0xB4], &[0xA4], &[0xC0], &[0xA1, 0x01],
        &[0xFE, 0xFF], &[0x19, 0x00], &[0x29, 0xFF], &[0x81, 0x02], &[0x97, 0xFF, 0xFF, 0xFF, 0xFF],
    ];

    fn mutate(rng: &mut Rng) -> Vec<u8> {
        if rng.below(4) == 0 {
            let n = rng.below(4097);
            return (0..n).map(|_| rng.next() as u8).collect();
        }
        let mut d = BASE.to_vec();
        for _ in 0..1 + rng.below(8) {
            let at = rng.below(d.len() + 1);
            let end = (at + rng.below(12)).min(d.len());
            match rng.below(5) {
                0 => d.truncate(at),
                1 if at < d.len() => d[at] ^= 1 << rng.below(8),
                2 => {
                    let span = d[at..end].to_vec();
                    d.splice(at..at, span);
                }
                3 => {
                    d.drain(at..end);
                }
                _ => {
                    let span = SPANS[rng.below(SPANS.len())];
                    for _ in 0..1 + rng.below(20) {
                        d.splice(at..at, span.iter().copied());
                    }
                }
            }
            d.truncate(4096);
        }
        d
    }

    fn check(d: &[u8], label: &str) {
        let r = parse_report_descriptor(d);
        let usages: usize = r.input_items.iter().map(|i| i.usages.len()).sum();
        // 256 usages per two-byte Usage Maximum at the very most.
        assert!(usages <= 128 * d.len(), "{label}: {usages} usages from {} bytes", d.len());
        assert!(r.input_items.len() <= d.len() && r.application_usages.len() <= d.len(), "{label}");
    }

    #[test]
    fn mutated_descriptors_never_panic_or_explode() {
        let start = std::time::Instant::now();
        let mut rng = Rng(0x5EED_0001);
        for case in 0..20_000 {
            let d = mutate(&mut rng);
            check(&d, &format!("seed 5EED0001 case {case} {d:02X?}"));
        }
        // The worst 4096 bytes the kernel would pass on.
        let mut worst = vec![0x19, 0x00];
        while worst.len() + 4 <= 4096 {
            worst.extend([0x29, 0xFF]);
        }
        worst.extend([0x81, 0x02]);
        let r = parse_report_descriptor(&worst);
        println!("worst case usages: {}", r.input_items[0].usages.len());
        check(&worst, "worst");
        assert!(start.elapsed().as_secs() < 60, "slow: {:?}", start.elapsed());
    }
}
