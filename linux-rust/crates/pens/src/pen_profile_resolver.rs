//! Translation of `Pens/PenProfileResolver.cs`.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use sky_feather_base::localization::t;

use crate::generic_digitizer_probe;
use crate::hid::{get_hid_devices, HidDevice};
use crate::known_pen_profiles::KnownPenProfiles;
use crate::otd_profile_index::OtdProfileIndex;
use crate::{PenCapabilities, PenInputBinding, PenProfileSource};

/// Resolves the connected pen into `PenCapabilities` through the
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

    /// Finds the input binding (device-match keyword + report layout) for the
    /// connected pen we know how to parse, or `None` if none is connected. Only
    /// devices with a layout in `KnownPenProfiles::layout_by_path_keyword`
    /// can have their buttons captured today.
    pub fn resolve_active_input(&self) -> Option<PenInputBinding> {
        for device in self.devices() {
            for (keyword, layout) in KnownPenProfiles::layout_by_path_keyword() {
                if path_contains(device, keyword) {
                    return Some(PenInputBinding {
                        device_keyword: keyword.clone(),
                        layout: *layout,
                        vendor_id: device.vendor_id,
                        product_id: device.product_id,
                    });
                }
            }
        }
        None
    }

    /// `hidraw_path` of every device whose `device_path` contains the keyword
    /// (case-insensitive).
    pub fn active_input_nodes(&self, keyword: &str) -> Vec<PathBuf> {
        self.devices()
            .iter()
            .filter(|device| path_contains(device, keyword))
            .map(|device| device.hidraw_path.clone())
            .collect()
    }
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
