//! Translation of `Pens/DeviceProfile.cs`.

use serde::Deserialize;

/// A built-in pen profile as loaded from a bundled JSON file under
/// `Profiles/`. Adding support for another stylus is a new JSON file — no
/// code change. Mirrors the JSON shape one-to-one.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceProfileDto {
    pub name: String,
    pub path_keyword: String,
    pub button_count: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub max_pressure: i32,
    pub report: DeviceReportDto,
}

/// Byte layout of the device's input report (see `PenReportLayout`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceReportDto {
    pub report_id: u8,
    pub status_byte_offset: i32,
    pub button0_mask: u8,
    pub button1_mask: u8,
    pub tip_mask: u8,
    pub x_offset: i32,
    pub y_offset: i32,
    /// `-1` means the report carries no pressure.
    pub pressure_offset: i32,
    #[serde(default)]
    pub in_range_mask: u8,
}
