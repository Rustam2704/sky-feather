//! Translation of `Pens/PenReportLayout.cs`.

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

/// Pairs a device keyword (which HID device to accept) with the report layout
/// to parse it by.
#[derive(Debug, Clone, PartialEq)]
pub struct PenInputBinding {
    pub device_keyword: String,
    pub layout: PenReportLayout,
    /// HID ids of the matched device; the compositor's per-device settings (the
    /// output the pen is bound to) are keyed by them.
    pub vendor_id: i32,
    pub product_id: i32,
}
