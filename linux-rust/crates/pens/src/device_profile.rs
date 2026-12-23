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

/// Every JSON key of a profile, in the spelling the structs below expect.
const KEYS: [&str; 17] = [
    "name", "pathKeyword", "buttonCount", "maxX", "maxY", "maxPressure", "report",
    "reportId", "statusByteOffset", "button0Mask", "button1Mask", "tipMask", "eraserMask",
    "xOffset", "yOffset", "pressureOffset", "inRangeMask",
];

impl DeviceProfileDto {
    /// Parses a profile file. Keys match in any letter case, as with the original's
    /// `PropertyNameCaseInsensitive = true`.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let mut value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        canonical_keys(&mut value);
        serde_json::from_value(value).map_err(|e| e.to_string())
    }
}

fn canonical_keys(value: &mut serde_json::Value) {
    if let serde_json::Value::Object(map) = value {
        let entries = std::mem::take(map);
        for (key, mut item) in entries {
            canonical_keys(&mut item);
            let key = KEYS.iter().find(|known| known.eq_ignore_ascii_case(&key)).map_or(key, |known| (*known).to_string());
            map.insert(key, item);
        }
    }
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
    #[serde(default)]
    pub eraser_mask: u8,
    pub x_offset: i32,
    pub y_offset: i32,
    /// `-1` means the report carries no pressure.
    pub pressure_offset: i32,
    #[serde(default)]
    pub in_range_mask: u8,
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_match_in_any_case() {
        let text = r#"{"NAME":"P","PathKeyword":"abcd","buttoncount":2,"MaxX":10,"maxy":10,"MaxPressure":0,
            "Report":{"ReportID":2,"StatusByteOffset":1,"Button0Mask":1,"BUTTON1MASK":2,"tipmask":4,
            "XOffset":2,"YOffset":4,"PressureOffset":-1}}"#;
        let dto = super::DeviceProfileDto::from_json(text).unwrap();
        assert_eq!((dto.path_keyword.as_str(), dto.button_count, dto.report.report_id, dto.report.button1_mask), ("abcd", 2, 2, 2));
    }
}
