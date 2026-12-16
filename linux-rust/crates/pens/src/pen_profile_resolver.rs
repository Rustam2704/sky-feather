//! Translation of `Pens/PenProfileResolver.cs`.

use std::sync::{Arc, OnceLock};

use sky_feather_base::localization::t;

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
    /// (built-in or OTD) over an arbitrary digitizer.
    pub fn resolve_connected(&self) -> PenCapabilities {
        let mut fallback: Option<&HidDevice> = None;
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

            // Remember a plausible digitizer as a last resort.
            if fallback.is_none() && looks_like_digitizer(device) {
                fallback = Some(device);
            }
        }

        if let Some(device) = fallback {
            return generic_digitizer_probe::probe(device)
                .unwrap_or_else(|| self.resolve(device.vendor_id, device.product_id, Some(&safe_name(device))));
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

/// One binding per `(keyword, layout)` that matches at least one device. A
/// device is claimed by the first keyword that matches it; the binding's ids
/// are those of its first matched device, its nodes those of all of them.
fn bindings_from(
    devices: &[HidDevice],
    layouts: &[(String, PenReportLayout)],
    caps: &[(String, PenCapabilities)],
) -> Vec<PenInputBinding> {
    let mut claimed = vec![false; devices.len()];
    let mut bindings = Vec::new();
    for (keyword, layout) in layouts {
        let matched: Vec<usize> =
            (0..devices.len()).filter(|&i| !claimed[i] && path_contains(&devices[i], keyword)).collect();
        let Some(&first) = matched.first() else { continue };
        for &i in &matched {
            claimed[i] = true;
        }
        let capabilities = caps
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(keyword))
            .map(|(_, c)| c.clone())
            .unwrap_or_else(|| PenCapabilities::new(keyword.clone(), 2, 0, 0, 0, PenProfileSource::Builtin));
        bindings.push(PenInputBinding {
            device_keyword: keyword.clone(),
            id: TabletId { vendor_id: devices[first].vendor_id, product_id: devices[first].product_id },
            capabilities,
            layout: *layout,
            nodes: matched.iter().map(|&i| devices[i].hidraw_path.clone()).collect(),
        });
    }
    bindings
}

fn path_contains(device: &HidDevice, keyword: &str) -> bool {
    device.device_path.to_lowercase().contains(&keyword.to_lowercase())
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
    use std::path::PathBuf;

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
            x_offset: 2,
            y_offset: 4,
            max_x: 20000.0,
            max_y,
            pressure_offset: None,
            max_pressure: 0,
            in_range_mask: 0x20,
        }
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
        assert_eq!(bindings[0].id, TabletId { vendor_id: 0x04F3, product_id: 0x4063 });
        assert_eq!(bindings[0].capabilities.name, "main pen");
        assert_eq!(bindings[0].layout.max_y, 12032.0);
        assert_eq!(bindings[1].nodes, vec![PathBuf::from("/dev/hidraw1")]);
        assert_eq!(bindings[1].id, TabletId { vendor_id: 0x04F3, product_id: 0x4068 });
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
}
