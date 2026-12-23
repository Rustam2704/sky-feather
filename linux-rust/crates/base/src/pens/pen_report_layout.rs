//! Translation of `Pens/PenReportLayout.cs`.

use super::pen_capabilities::PenCapabilities;

/// How to read one digitizer input report: which report id carries the pen
/// state, where the status/button byte and X/Y live, which bits are the two
/// side buttons and the tip, and the logical X/Y range for screen mapping.
/// Offsets count from the start of the report, where byte 0 is the report id
/// (the same framing Linux hidraw delivers for numbered reports). Report id 0
/// means the device does not number its reports: hidraw then delivers no id
/// byte, and the reader shifts the offsets by one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenReportLayout {
    pub report_id: u8,
    pub status_byte_offset: usize,
    pub button0_mask: u8,
    pub button1_mask: u8,
    pub tip_mask: u8,
    /// The pen touches the screen as an eraser: while the button that turns it into one is held,
    /// a HID pen reports the touch in the Eraser bit and leaves the tip bit clear. 0 when the
    /// report has no such bit.
    pub eraser_mask: u8,
    pub x_offset: usize,
    pub y_offset: usize,
    pub max_x: f64,
    pub max_y: f64,
    /// `None` is the original's `-1`: the report carries no pressure.
    pub pressure_offset: Option<usize>,
    pub max_pressure: i32,
    pub in_range_mask: u8,
}

/// Identity of one digitizer: its HID ids plus an ordinal among the digitizers with the
/// same ids; the compositor's per-device settings (the output the pen is bound to) are
/// keyed by it.
///
/// `instance` is 0 for the first (usually the only) device of a vendor:product and 1, 2, ...
/// for identical twins, numbered by the sysfs path of the physical device (see
/// [`super::tablet_instance`]) the same way on the hidraw side and on the compositor side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabletId {
    pub vendor_id: i32,
    pub product_id: i32,
    pub instance: u16,
}

impl TabletId {
    /// The first (or only) device with these ids.
    pub const fn new(vendor_id: i32, product_id: i32) -> Self {
        Self { vendor_id, product_id, instance: 0 }
    }
}

impl std::fmt::Display for TabletId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04X}:{:04X}", self.vendor_id, self.product_id)?;
        if self.instance != 0 {
            write!(f, "#{}", self.instance)?;
        }
        Ok(())
    }
}

/// One digitizer to read: the device keyword (which HID devices to accept),
/// its HID ids, its capabilities, the report layout to parse it by and the
/// hidraw nodes of the matched devices.
#[derive(Debug, Clone, PartialEq)]
pub struct PenInputBinding {
    pub device_keyword: String,
    pub id: TabletId,
    pub capabilities: PenCapabilities,
    pub layout: PenReportLayout,
    pub nodes: Vec<std::path::PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_device_prints_as_before_and_a_twin_has_a_suffix() {
        assert_eq!(TabletId::new(0x04F3, 0x4063).to_string(), "04F3:4063");
        assert_eq!(TabletId { instance: 1, ..TabletId::new(0x04F3, 0x4063) }.to_string(), "04F3:4063#1");
    }

    #[test]
    fn twins_are_different_ids() {
        let first = TabletId::new(0x04F3, 0x4063);
        assert_ne!(first, TabletId { instance: 1, ..first });
    }
}
