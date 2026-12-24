//! Translation of `Pens/KnownPenProfiles.cs`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use sky_feather_base::{app_paths, log};

use crate::device_profile::DeviceProfileDto;
use crate::{PenCapabilities, PenProfileSource, PenReportLayout};

/// Our own hand-tuned pen profiles, taking priority over the OTD database.
/// Built-in JSON files are compiled into the program; user profiles load from disk.
///
/// Integrated AES/I2C pens (like the WACF2200) are not enumerated with a normal
/// VID/PID — their hardware id is a bare name — so profiles are matched by a
/// substring of the device path. That also lets one profile pin a device quirk:
/// the WACF2200's lower button rides the Invert bit, which generic discovery
/// would misread as "pen inverted".
pub struct KnownPenProfiles {
    profiles: HashMap<(i32, i32), PenCapabilities>,
    by_path_keyword: Vec<(String, PenCapabilities)>,
    layout_by_path_keyword: Vec<(String, PenReportLayout)>,
    default_layout: PenReportLayout,
}

static INSTANCE: LazyLock<KnownPenProfiles> = LazyLock::new(KnownPenProfiles::load);

impl KnownPenProfiles {
    /// Hand-tuned profiles keyed by VID/PID, for USB pens that expose them.
    pub fn profiles() -> &'static HashMap<(i32, i32), PenCapabilities> {
        &INSTANCE.profiles
    }

    /// Capabilities keyed by a substring of the device path (keywords compare
    /// case-insensitively; load order is preserved).
    pub fn by_path_keyword() -> &'static [(String, PenCapabilities)] {
        &INSTANCE.by_path_keyword
    }

    /// Input report layouts keyed by device-path keyword. Only devices
    /// with an entry here can have their buttons captured.
    pub fn layout_by_path_keyword() -> &'static [(String, PenReportLayout)] {
        &INSTANCE.layout_by_path_keyword
    }

    /// A layout to start the reader with before the active pen is
    /// resolved. Just needs to be non-null; the real one is set on connect.
    pub fn default_layout() -> &'static PenReportLayout {
        &INSTANCE.default_layout
    }

    fn load() -> Self {
        let mut caps: Vec<(String, PenCapabilities)> = Vec::new();
        let mut layouts: Vec<(String, PenReportLayout)> = Vec::new();

        for profile in load_profiles() {
            set_by_keyword(
                &mut caps,
                &profile.path_keyword,
                PenCapabilities::new(
                    profile.name.clone(),
                    profile.button_count,
                    profile.max_x,
                    profile.max_y,
                    profile.max_pressure,
                    PenProfileSource::Builtin,
                ),
            );

            let r = &profile.report;
            set_by_keyword(
                &mut layouts,
                &profile.path_keyword,
                PenReportLayout {
                    report_id: r.report_id,
                    status_byte_offset: r.status_byte_offset.max(0) as usize,
                    button0_mask: r.button0_mask,
                    button1_mask: r.button1_mask,
                    tip_mask: r.tip_mask,
                    eraser_mask: r.eraser_mask,
                    x_offset: r.x_offset.max(0) as usize,
                    y_offset: r.y_offset.max(0) as usize,
                    max_x: f64::from(profile.max_x),
                    max_y: f64::from(profile.max_y),
                    pressure_offset: usize::try_from(r.pressure_offset).ok(),
                    max_pressure: profile.max_pressure,
                    in_range_mask: r.in_range_mask,
                },
            );
        }

        let default_layout = layouts.first().map(|(_, layout)| *layout).unwrap_or(PenReportLayout {
            report_id: 0,
            status_byte_offset: 1,
            button0_mask: 0,
            button1_mask: 0,
            tip_mask: 0,
            eraser_mask: 0,
            x_offset: 2,
            y_offset: 4,
            max_x: 1.0,
            max_y: 1.0,
            pressure_offset: None,
            max_pressure: 0,
            in_range_mask: 0,
        });

        Self {
            profiles: HashMap::new(),
            by_path_keyword: caps,
            layout_by_path_keyword: layouts,
            default_layout,
        }
    }
}

/// Insert-or-replace by keyword, case-insensitively; a replaced entry keeps its position.
fn set_by_keyword<T>(list: &mut Vec<(String, T)>, keyword: &str, value: T) {
    let lowered = keyword.to_lowercase();
    match list.iter_mut().find(|(existing, _)| existing.to_lowercase() == lowered) {
        Some(slot) => slot.1 = value,
        None => list.push((keyword.to_string(), value)),
    }
}

// Built-in profiles first, then the user's. A user profile with the same
// keyword overwrites the bundled one, and because it lives outside the
// installation folder it also survives an update.
fn load_profiles() -> Vec<DeviceProfileDto> {
    // Keep the file-name order used by the former directory loader.
    const BUILTIN: &[(&str, &str)] = &[
        ("elan2513.json", include_str!("../../../Profiles/elan2513.json")),
        ("elan9008.json", include_str!("../../../Profiles/elan9008.json")),
        ("elan9009.json", include_str!("../../../Profiles/elan9009.json")),
        ("wacf2200.json", include_str!("../../../Profiles/wacf2200.json")),
    ];
    let mut all = Vec::new();
    for (name, text) in BUILTIN {
        match parse_profile(text) {
            Ok(dto) => all.push(dto),
            Err(err) => log::write_err("PROFILE", &format!("Failed to load profile {name}"), &err),
        }
    }
    all.extend(load_profiles_from(&app_paths::user_profiles_directory()));
    all
}

fn parse_profile(text: &str) -> Result<DeviceProfileDto, String> {
    DeviceProfileDto::from_json(text).and_then(|dto| validate(&dto).map(|()| dto))
}

fn load_profiles_from(directory: &Path) -> Vec<DeviceProfileDto> {
    let mut result = Vec::new();
    if !directory.is_dir() {
        return result;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return result;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    for file in files {
        let loaded = std::fs::read_to_string(&file)
            .map_err(|e| e.to_string())
            .and_then(|text| parse_profile(&text));
        match loaded {
            Ok(dto) => result.push(dto),
            Err(err) => log::write_err("PROFILE", &format!("Failed to load profile {}", file.display()), &err),
        }
    }
    result
}

/// A profile's numbers become report indexes, bit masks and divisors, and its keyword
/// selects which devices are opened — so a profile that cannot be right is refused
/// here, with the reason in the log, and never reaches the reader.
fn validate(profile: &DeviceProfileDto) -> Result<(), String> {
    /// No HID report is longer than this many bytes on hidraw.
    const MAX_OFFSET: i32 = 4096;
    if profile.path_keyword.trim().len() < 3 {
        return Err("pathKeyword must be at least 3 characters (an empty one would match every device)".into());
    }
    if profile.max_x <= 0 || profile.max_y <= 0 || profile.max_pressure < 0 {
        return Err("maxX and maxY must be positive, maxPressure not negative".into());
    }
    let report = &profile.report;
    for (name, offset) in [
        ("statusByteOffset", report.status_byte_offset),
        ("xOffset", report.x_offset),
        ("yOffset", report.y_offset),
    ] {
        // Byte 0 is the report id, so data starts at 1.
        if !(1..MAX_OFFSET).contains(&offset) {
            return Err(format!("{name} {offset} is outside 1..{MAX_OFFSET}"));
        }
    }
    if report.tip_mask == 0 {
        return Err("tipMask is 0: the menu must know when the pen touches the screen".into());
    }
    if !(-1..MAX_OFFSET).contains(&report.pressure_offset) || report.pressure_offset == 0 {
        return Err(format!("pressureOffset {} is neither -1 nor inside 1..{MAX_OFFSET}", report.pressure_offset));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user profile replaces the shipped one of the same pen: one without the tip bit would
    /// open the menu while the pen touches the screen, one without a field would silence the pen.
    #[test]
    fn a_profile_that_cannot_be_right_is_refused() {
        let good = include_str!("../../../Profiles/elan9008.json");
        assert!(parse_profile(good).is_ok());
        for (from, to) in [
            ("\"tipMask\": 2", "\"tipMask\": 0"),
            ("\"tipMask\"", "\"tipMsk\""),
            ("\"reportId\"", "\"reportld\""),
            ("\"button1Mask\"", "\"button1\""),
            ("\"xOffset\": 2", "\"xOffset\": 0"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good, "{from} is not in the profile");
            assert!(parse_profile(&bad).is_err(), "accepted with {to}");
        }
    }
}
