//! Translation of `Pens/PenProfileResolver.cs`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use sky_feather_base::localization::t;
use sky_feather_base::pens::tablet_instance::{instances, physical_device};

use crate::generic_digitizer_probe;
use crate::hid::{get_hid_devices, HidDevice};
use crate::known_pen_profiles::KnownPenProfiles;
use crate::otd_profile_index::OtdProfileIndex;
use crate::{PenCapabilities, PenInputBinding, PenProfileSource, PenReportLayout, TabletId};

/// Resolves the connected pens into `PenCapabilities` (and the digitizers we
/// can read into `PenInputBinding`s) through the
/// agreed fallback chain: our built-in profile → synced OTD metadata → a "bold"
/// default for anything unidentified so it still works at all. (Live descriptor
/// discovery — the Generic level — plugs in here.)
pub struct PenProfileResolver {
    otd: Arc<OtdProfileIndex>,
    devices: OnceLock<Vec<HidDevice>>,
}

/// Usage page of Digitizers.
const PAGE_DIGITIZER: u32 = 0x0D;

impl PenProfileResolver {
    pub fn new(otd: Arc<OtdProfileIndex>) -> Self {
        Self { otd, devices: OnceLock::new() }
    }

    /// The HID devices, enumerated once per resolver instance. A single rescan
    /// asks this resolver for the pen list, the active capabilities and the input
    /// binding, so all three read the same snapshot instead of walking every HID
    /// device on the machine three times over.
    fn devices(&self) -> &[HidDevice] {
        self.devices.get_or_init(get_hid_devices)
    }

    pub fn resolve(&self, vendor_id: i32, product_id: i32, device_name: Option<&str>) -> PenCapabilities {
        if let Some(builtin) = KnownPenProfiles::profiles().get(&(vendor_id, product_id)) {
            return builtin.clone();
        }

        if let Some(otd) = self.otd.find(vendor_id, product_id) {
            return PenCapabilities::new(
                otd.name.clone(),
                otd.button_count,
                otd.max_x,
                otd.max_y,
                otd.max_pressure,
                PenProfileSource::Otd,
            );
        }

        // Unidentified: assume the common two-button layout so nothing is wrongly
        // greyed out, and let the pen work as far as the OS drives it.
        PenCapabilities::new(
            device_name.map_or_else(|| t("UnknownStylus"), str::to_string),
            2,
            0,
            0,
            0,
            PenProfileSource::Unknown,
        )
    }

    /// Finds the connected pen and resolves it. Prefers a device we recognise
    /// (built-in or OTD) over an arbitrary digitizer; the arbitrary one must be a pen
    /// (a Pen collection), never a touch screen or touchpad.
    pub fn resolve_connected(&self) -> PenCapabilities {
        for device in self.devices() {
            // Path-keyword profiles first: integrated AES/I2C pens (WACF2200) have
            // no normal VID/PID, so they are recognised by their device path.
            for (keyword, caps) in KnownPenProfiles::by_path_keyword() {
                if path_contains(device, keyword) {
                    return caps.clone();
                }
            }

            let (vid, pid) = (device.vendor_id, device.product_id);
            if KnownPenProfiles::profiles().contains_key(&(vid, pid)) || self.otd.find(vid, pid).is_some() {
                return self.resolve(vid, pid, Some(&safe_name(device)));
            }
        }

        if let Some(pen) = first_pen(self.devices(), generic_digitizer_probe::probe) {
            return pen;
        }

        PenCapabilities::new(t("PenNotFound"), 0, 0, 0, 0, PenProfileSource::Unknown)
    }

    /// Lists the recognised pens currently connected — one entry per logical
    /// device (a pen exposing several HID collections is collapsed to one). Pens
    /// we can identify (built-in or OTD) are listed, plus unknown digitizers that
    /// the descriptor probe classifies as pens.
    pub fn scan_connected(&self) -> Vec<PenCapabilities> {
        // Insertion-ordered, case-insensitive keys.
        let mut found: Vec<(String, PenCapabilities)> = Vec::new();
        let mut try_add = |key: String, caps: PenCapabilities| {
            let lowered = key.to_lowercase();
            if !found.iter().any(|(existing, _)| *existing == lowered) {
                found.push((lowered, caps));
            }
        };

        for device in self.devices() {
            if let Some((keyword, caps)) = KnownPenProfiles::by_path_keyword()
                .iter()
                .find(|(keyword, _)| path_contains(device, keyword))
            {
                try_add(keyword.clone(), caps.clone());
                continue;
            }

            let (vid, pid) = (device.vendor_id, device.product_id);
            if KnownPenProfiles::profiles().contains_key(&(vid, pid)) || self.otd.find(vid, pid).is_some() {
                try_add(format!("{vid:04X}:{pid:04X}"), self.resolve(vid, pid, Some(&safe_name(device))));
                continue;
            }

            // Unrecognised but looks like a pen: probe its descriptor so it still
            // appears with a real button count.
            if looks_like_digitizer(device) {
                if let Some(probed) = generic_digitizer_probe::probe(device) {
                    try_add(format!("gen:{}:{}", probed.name, probed.button_count), probed);
                }
            }
        }
        found.into_iter().map(|(_, caps)| caps).collect()
    }

    /// The input bindings of the connected digitizers we know how to parse, one
    /// per matching profile keyword in profile order (empty if none is
    /// connected). Only devices with a layout in
    /// `KnownPenProfiles::layout_by_path_keyword` can have their buttons
    /// captured today.
    pub fn resolve_active_inputs(&self) -> Vec<PenInputBinding> {
        bindings_from(self.devices(), KnownPenProfiles::layout_by_path_keyword(), KnownPenProfiles::by_path_keyword())
    }
}

/// One binding per `(keyword, layout)` and physical device: the devices a keyword matches
/// are grouped by the physical device they belong to (a pen exposing several HID
/// collections stays one binding with all its nodes; two identical panels are two). A
/// device is claimed by the first keyword that matches it; a binding's ids are those of its
/// first matched device, its nodes those of all of its group. Identical twins (same
/// vendor:product) get the instances 0, 1, ... in the order of their sysfs paths, the rule
/// the compositor side uses too (`sky_feather_base::pens::tablet_instance`).
fn bindings_from(
    devices: &[HidDevice],
    layouts: &[(String, PenReportLayout)],
    caps: &[(String, PenCapabilities)],
) -> Vec<PenInputBinding> {
    let mut claimed = vec![false; devices.len()];
    let mut bindings = Vec::new();
    // The physical device of every binding, in the same order, to number the twins.
    let mut physical: Vec<Option<PathBuf>> = Vec::new();
    for (keyword, layout) in layouts {
        let matched: Vec<usize> =
            (0..devices.len()).filter(|&i| !claimed[i] && path_contains(&devices[i], keyword)).collect();
        for &i in &matched {
            claimed[i] = true;
        }
        let capabilities = caps
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(keyword))
            .map(|(_, c)| c.clone())
            .unwrap_or_else(|| PenCapabilities::new(keyword.clone(), 2, 0, 0, 0, PenProfileSource::Builtin));
        // Groups in the order of their first device; devices without a known physical device
        // (no HID directory in their path) stay together as before.
        let mut groups: Vec<(Option<PathBuf>, Vec<usize>)> = Vec::new();
        for &i in &matched {
            let device = physical_device(&devices[i].sysfs_path);
            match groups.iter_mut().find(|(key, _)| *key == device) {
                Some((_, members)) => members.push(i),
                None => groups.push((device, vec![i])),
            }
        }
        for (device, members) in groups {
            let first = members[0];
            bindings.push(PenInputBinding {
                device_keyword: keyword.clone(),
                id: TabletId::new(devices[first].vendor_id, devices[first].product_id),
                capabilities: capabilities.clone(),
                layout: *layout,
                nodes: members.iter().map(|&i| devices[i].hidraw_path.clone()).collect(),
            });
            physical.push(device);
        }
    }
    let keys: Vec<(i32, i32, Option<&Path>)> =
        bindings.iter().zip(&physical).map(|(b, p)| (b.id.vendor_id, b.id.product_id, p.as_deref())).collect();
    for (binding, instance) in bindings.iter_mut().zip(instances(&keys)) {
        binding.id.instance = instance;
    }
    bindings
}

/// The first device the descriptor probe accepts as a pen. A touch screen or touchpad that
/// sorts earlier is skipped: `probe` answers `None` for it.
fn first_pen(devices: &[HidDevice], probe: impl Fn(&HidDevice) -> Option<PenCapabilities>) -> Option<PenCapabilities> {
    devices.iter().find_map(probe)
}

/// A profile keyword names the device itself: it must be inside the device's own name
/// components (see `HidDevice::name_components`), never anywhere in the whole sysfs path.
fn path_contains(device: &HidDevice, keyword: &str) -> bool {
    let keyword = keyword.to_lowercase();
    device.name_components().iter().any(|component| component.to_lowercase().contains(&keyword))
}

/// A top-level collection on the Digitizers usage page.
fn looks_like_digitizer(device: &HidDevice) -> bool {
    device
        .get_report_descriptor()
        .map(|d| d.application_usages.iter().any(|usage| usage >> 16 == PAGE_DIGITIZER))
        .unwrap_or(false)
}

fn safe_name(device: &HidDevice) -> String {
    let name = device.get_product_name();
    if name.trim().is_empty() { t("Stylus") } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device(node: &str, name: &str, vendor_id: i32, product_id: i32) -> HidDevice {
        HidDevice {
            hidraw_path: PathBuf::from(format!("/dev/{node}")),
            sysfs_path: PathBuf::from(format!("/sys/devices/{node}")),
            name: name.into(),
            vendor_id,
            product_id,
            device_path: format!("/sys/devices/{node} {name}"),
        }
    }

    fn layout(max_y: f64) -> PenReportLayout {
        PenReportLayout {
            report_id: 7,
            status_byte_offset: 1,
            button0_mask: 0x02,
            button1_mask: 0x04,
            tip_mask: 0x01,
            eraser_mask: 0,
            x_offset: 2,
            y_offset: 4,
            max_x: 20000.0,
            max_y,
            pressure_offset: None,
            max_pressure: 0,
            in_range_mask: 0x20,
        }
    }

    #[test]
    fn keyword_matches_only_the_devices_own_name() {
        let mut touchpad = device("hidraw3", "Touchpad", 0x1234, 0x0001);
        // An ancestor and the phys string carry the ACPI name, the device itself does not.
        touchpad.sysfs_path = PathBuf::from("/sys/devices/i2c-ELAN9008:00/i2c-5/0018:1234:0001.0003");
        touchpad.device_path = "/sys/devices/i2c-ELAN9008:00/i2c-5/0018:1234:0001.0003 Touchpad i2c-ELAN9008:00 x".into();
        assert!(!path_contains(&touchpad, "ELAN9008"));

        let mut pen = device("hidraw0", "ELAN9008:00 04F3:4063", 0x04F3, 0x4063);
        pen.sysfs_path = PathBuf::from("/sys/devices/i2c-1/i2c-ELAN9008:00/0018:04F3:4063.0001");
        assert!(path_contains(&pen, "elan9008"));
        // The parent bus node names the ACPI device even when HID_NAME differs.
        pen.name = "Stylus".into();
        assert!(path_contains(&pen, "ELAN9008"));
    }

    #[test]
    fn a_touchpad_sorting_first_is_not_the_pen() {
        let devices = vec![
            device("hidraw0", "A Touchpad", 0x1234, 0x0001),
            device("hidraw1", "B Pen", 0x1234, 0x0002),
        ];
        let probe = |d: &HidDevice| (d.name == "B Pen").then(|| caps("B Pen"));
        assert_eq!(first_pen(&devices, probe).map(|c| c.name), Some("B Pen".to_string()));
        assert!(first_pen(&devices[..1], probe).is_none());
    }

    fn caps(name: &str) -> PenCapabilities {
        PenCapabilities::new(name, 2, 0, 0, 0, PenProfileSource::Builtin)
    }

    #[test]
    fn one_binding_per_matching_profile() {
        let devices = vec![
            device("hidraw0", "ELAN9008:00 04F3:4063", 0x04F3, 0x4063),
            device("hidraw1", "ELAN9009:00 04F3:4068", 0x04F3, 0x4068),
            device("hidraw2", "Some Keyboard", 0x1234, 0x5678),
        ];
        let layouts = vec![("ELAN9008".to_string(), layout(12032.0)), ("ELAN9009".to_string(), layout(6144.0))];
        let caps = vec![("elan9008".to_string(), caps("main pen")), ("ELAN9009".to_string(), caps("lower pen"))];
        let bindings = bindings_from(&devices, &layouts, &caps);
        assert_eq!(bindings.len(), 2);
        assert_eq!(bindings[0].device_keyword, "ELAN9008");
        assert_eq!(bindings[0].nodes, vec![PathBuf::from("/dev/hidraw0")]);
        assert_eq!(bindings[0].id, TabletId::new(0x04F3, 0x4063));
        assert_eq!(bindings[0].capabilities.name, "main pen");
        assert_eq!(bindings[0].layout.max_y, 12032.0);
        assert_eq!(bindings[1].nodes, vec![PathBuf::from("/dev/hidraw1")]);
        assert_eq!(bindings[1].id, TabletId::new(0x04F3, 0x4068));
        assert_eq!(bindings[1].capabilities.name, "lower pen");
        assert_eq!(bindings[1].layout.max_y, 6144.0);
        assert!(bindings_from(&devices[2..], &layouts, &caps).is_empty());
    }

    #[test]
    fn device_is_claimed_by_one_profile_only() {
        let devices = vec![device("hidraw0", "ELAN9008:00 04F3:4063", 0x04F3, 0x4063)];
        let layouts = vec![("ELAN9008".to_string(), layout(12032.0)), ("04F3:4063".to_string(), layout(12032.0))];
        let bindings = bindings_from(&devices, &layouts, &[]);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].nodes, vec![PathBuf::from("/dev/hidraw0")]);
        assert_eq!(bindings[0].capabilities.name, "ELAN9008");
    }

    /// A device of one physical pen panel under `parent`, numbered like the kernel does.
    fn panel_node(node: &str, parent: &str, number: u32, vendor_id: i32, product_id: i32) -> HidDevice {
        let hid = format!("0018:{vendor_id:04X}:{product_id:04X}.{number:04X}");
        let sysfs = format!("/sys/devices/{parent}/{hid}");
        HidDevice {
            hidraw_path: PathBuf::from(format!("/dev/{node}")),
            sysfs_path: PathBuf::from(&sysfs),
            name: format!("ELAN9008:00 {vendor_id:04X}:{product_id:04X}"),
            vendor_id,
            product_id,
            device_path: format!("{sysfs} ELAN9008:00"),
        }
    }

    #[test]
    fn two_identical_panels_are_two_digitizers_with_stable_instances() {
        // Listed in an arbitrary order (hidraw numbers change after a resume): the instance follows the path.
        let devices = vec![
            panel_node("hidraw4", "i2c-5/i2c-ELAN9008:01", 6, 0x04F3, 0x4063),
            panel_node("hidraw1", "i2c-1/i2c-ELAN9008:00", 2, 0x04F3, 0x4063),
            panel_node("hidraw2", "i2c-1/i2c-ELAN9008:00", 3, 0x04F3, 0x4063),
        ];
        let layouts = vec![("ELAN9008".to_string(), layout(12032.0))];
        let bindings = bindings_from(&devices, &layouts, &[]);
        assert_eq!(bindings.len(), 2);
        // The first panel keeps both of its collections as nodes of one digitizer.
        assert_eq!(bindings[0].nodes, vec![PathBuf::from("/dev/hidraw4")]);
        assert_eq!(bindings[0].id, TabletId { instance: 1, ..TabletId::new(0x04F3, 0x4063) });
        assert_eq!(bindings[1].nodes, vec![PathBuf::from("/dev/hidraw1"), PathBuf::from("/dev/hidraw2")]);
        assert_eq!(bindings[1].id, TabletId::new(0x04F3, 0x4063));
        let reversed: Vec<HidDevice> = devices.into_iter().rev().collect();
        let again = bindings_from(&reversed, &layouts, &[]);
        let instance_of = |bindings: &[PenInputBinding], node: &str| {
            bindings.iter().find(|b| b.nodes.contains(&PathBuf::from(node))).map(|b| b.id.instance)
        };
        assert_eq!(instance_of(&again, "/dev/hidraw4"), Some(1));
        assert_eq!(instance_of(&again, "/dev/hidraw1"), Some(0));
    }

    #[test]
    fn the_owners_two_panels_and_a_pen_with_two_collections_stay_instance_zero() {
        let devices = vec![
            panel_node("hidraw0", "i2c-1/i2c-ELAN9008:00", 1, 0x04F3, 0x4063),
            panel_node("hidraw1", "i2c-1/i2c-ELAN9008:00", 2, 0x04F3, 0x4063),
            panel_node("hidraw2", "i2c-2/i2c-ELAN9009:00", 3, 0x04F3, 0x4068),
        ];
        let layouts = vec![("ELAN9008".to_string(), layout(12032.0)), ("ELAN9009".to_string(), layout(6144.0))];
        let bindings = bindings_from(&devices, &layouts, &[]);
        assert_eq!(bindings.len(), 2);
        assert_eq!(bindings[0].nodes.len(), 2);
        assert_eq!(bindings[0].id, TabletId::new(0x04F3, 0x4063));
        assert_eq!(bindings[1].id, TabletId::new(0x04F3, 0x4068));
    }

    /// RB-3 measurement on the real machine (sysfs and files only, no /dev node is opened):
    /// `cargo test -p sky-feather-pens --release -- --ignored --nocapture rescan_timing`.
    #[test]
    #[ignore = "reads this machine's sysfs and OTD index; prints timings"]
    fn rescan_timing() {
        use std::time::Instant;
        for round in 0..5 {
            let start = Instant::now();
            let index = Arc::new(OtdProfileIndex::load());
            let load = start.elapsed();
            let resolver = PenProfileResolver::new(index);
            let start = Instant::now();
            let bindings = resolver.resolve_active_inputs();
            let active = start.elapsed();
            let start = Instant::now();
            let pens = resolver.scan_connected();
            let scan = start.elapsed();
            let start = Instant::now();
            let connected = resolver.resolve_connected();
            let one = start.elapsed();
            println!(
                "round {round}: OtdProfileIndex::load {load:?} ({} profiles) | resolve_active_inputs {active:?} ({} bindings, {} hid devices) | scan_connected {scan:?} ({} pens) | resolve_connected {one:?} ({})",
                resolver.otd.profiles.len(), bindings.len(), resolver.devices().len(), pens.len(), connected.name
            );
        }
        // The owner's index is not synced (0 profiles); a synced one holds ~350 OTD configurations.
        // `load` is a read plus this parse, so time the parse of a synthetic index of 500.
        let mut synced = OtdProfileIndex::default();
        for i in 0..500 {
            synced.profiles.push(crate::otd_profile_index::OtdPenProfile {
                vendor_id: 0x056A, product_id: i, name: format!("Synthetic Tablet Model {i}"),
                button_count: 2, max_x: 31_920, max_y: 19_950, max_pressure: 8191,
            });
        }
        let text = serde_json::to_string_pretty(&synced).unwrap();
        let start = Instant::now();
        let parsed: OtdProfileIndex = serde_json::from_str(&text).unwrap();
        println!("synthetic index: {} bytes, {} profiles parsed in {:?}", text.len(), parsed.profiles.len(), start.elapsed());
    }
}
