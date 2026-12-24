//! Translation of `Pens/GenericDigitizerProbe.cs`.

use std::collections::HashSet;

use sky_feather_base::localization::t;

use crate::hid::{HidDevice, ReportDescriptor};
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

/// What a device's report descriptor declares as its logical maxima; 0 = it declares none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredRange {
    pub max_x: i32,
    pub max_y: i32,
    pub max_pressure: i32,
}

/// The X, Y and tip-pressure maxima the Pen collection declares for the input report with this id;
/// `None` when it has no such report.
pub fn range_of(descriptor: &ReportDescriptor, report_id: u8) -> Option<DeclaredRange> {
    let mut range = None;
    // A touch screen on the same node may use the same report id: only the Pen collection speaks for the pen.
    for item in descriptor
        .input_items
        .iter()
        .filter(|item| item.application_usage == USAGE_PEN_COLLECTION && item.report_id == report_id)
    {
        let range = range.get_or_insert(DeclaredRange { max_x: 0, max_y: 0, max_pressure: 0 });
        for &usage in &item.usages {
            let slot = match usage {
                USAGE_X => &mut range.max_x,
                USAGE_Y => &mut range.max_y,
                USAGE_TIP_PRESSURE => &mut range.max_pressure,
                _ => continue,
            };
            // Starting from 0 also turns a negative maximum into "declares none".
            *slot = (*slot).max(item.logical_maximum);
        }
    }
    range
}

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
