//! Translation of `Pens/GenericDigitizerProbe.cs`.

use std::collections::HashSet;

use sky_feather_base::localization::t;

use crate::hid::HidDevice;
use crate::{PenCapabilities, PenProfileSource};

const USAGE_X: u32 = 0x0001_0030;
const USAGE_Y: u32 = 0x0001_0031;
const USAGE_TIP_PRESSURE: u32 = 0x000D_0030;
const USAGE_BARREL: u32 = 0x000D_0044;
const USAGE_SECONDARY_BARREL: u32 = 0x000D_005A;
// Multi-touch markers: present on touch screens and touchpads, never on a pen.
const USAGE_CONTACT_IDENTIFIER: u32 = 0x000D_0051;
const USAGE_CONTACT_COUNT: u32 = 0x000D_0054;
const USAGE_CONTACT_COUNT_MAXIMUM: u32 = 0x000D_0055;
const USAGE_PEN_COLLECTION: u32 = 0x000D_0002;

/// Reads a device's HID report descriptor and,
/// if it looks like a pen, derives its capabilities: how many standard side
/// buttons it declares and the X/Y/pressure ranges. This is the "Generic" level
/// of the resolver — it lets an unrecognised digitizer show up with real numbers
/// instead of a blind default.
///
/// Note it counts *standard* barrel usages. A device whose button hides behind a
/// non-standard bit (like the WACF2200's lower button on the Invert usage) still
/// needs a hand profile for capture; that is why built-in profiles win.
pub fn probe(device: &HidDevice) -> Option<PenCapabilities> {
    let descriptor = device.get_report_descriptor().ok()?;

    // Only a real pen counts. Require a top-level Pen collection
    // (Digitizer/Pen = 0x000D0002); this rejects touch screens (0x04),
    // touchpads (0x05) and vendor digitizers that merely report X/Y.
    if !descriptor.application_usages.contains(&USAGE_PEN_COLLECTION) {
        return None;
    }

    let mut buttons: HashSet<u32> = HashSet::new();
    let (mut max_x, mut max_y, mut max_pressure) = (0i32, 0i32, 0i32);

    // Only the Pen collection's own items: the node may also carry a touch screen's
    // collection, whose ranges and contact usages say nothing about the pen.
    for item in descriptor.input_items.iter().filter(|item| item.application_usage == USAGE_PEN_COLLECTION) {
        for &usage in &item.usages {
            match usage {
                USAGE_BARREL | USAGE_SECONDARY_BARREL => {
                    buttons.insert(usage);
                }
                USAGE_X => max_x = max_x.max(item.logical_maximum),
                USAGE_Y => max_y = max_y.max(item.logical_maximum),
                USAGE_TIP_PRESSURE => max_pressure = max_pressure.max(item.logical_maximum),
                // A touch screen / touchpad posing as a pen — reject the device.
                USAGE_CONTACT_IDENTIFIER | USAGE_CONTACT_COUNT | USAGE_CONTACT_COUNT_MAXIMUM => return None,
                _ => {}
            }
        }
    }

    if max_x == 0 && max_y == 0 && buttons.is_empty() {
        return None; // not a pen
    }
    Some(PenCapabilities::new(
        safe_name(device),
        buttons.len() as i32,
        max_x,
        max_y,
        max_pressure,
        PenProfileSource::Generic,
    ))
}

fn safe_name(device: &HidDevice) -> String {
    let name = device.get_product_name();
    if name.trim().is_empty() { t("Stylus") } else { name }
}
