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
    pub x_offset: usize,
    pub y_offset: usize,
    pub max_x: f64,
    pub max_y: f64,
    /// `None` is the original's `-1`: the report carries no pressure.
    pub pressure_offset: Option<usize>,
    pub max_pressure: i32,
    pub in_range_mask: u8,
}

/// HID ids of one digitizer; the compositor's per-device settings (the output
/// the pen is bound to) are keyed by them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabletId {
    pub vendor_id: i32,
    pub product_id: i32,
}

impl std::fmt::Display for TabletId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04X}:{:04X}", self.vendor_id, self.product_id)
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
