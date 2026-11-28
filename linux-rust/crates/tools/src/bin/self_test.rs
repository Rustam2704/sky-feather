//! Translation of `SkyFeather.SelfTest/Program.cs`.
//!
//! Standalone sanity checks for the parts of Sky Feather that need no hardware:
//! the configuration defaults and the pen profiles loaded from `Profiles/*.json`.
//! Usage: `self_test [profiles-directory]`. Exit code 0 = all checks passed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sky_feather_base::config::{ActionKind, Config};
use sky_feather_base::app_paths;
use sky_feather_pens::device_profile::DeviceProfileDto;
use sky_feather_pens::{PenCapabilities, PenProfileSource};

struct Checks {
    failures: u32,
}

impl Checks {
    fn check(&mut self, name: &str, ok: bool, detail: Option<String>) {
        if ok {
            println!("PASS  {name}");
        } else {
            match detail {
                Some(detail) => println!("FAIL  {name} — {detail}"),
                None => println!("FAIL  {name}"),
            }
            self.failures += 1;
        }
    }
}

fn main() -> ExitCode {
    let mut c = Checks { failures: 0 };

    // --- configuration defaults -------------------------------------------------

    let config = Config::default();
    c.check("radial menu has 8 sectors", config.radial.len() == 8, Some(format!("got {}", config.radial.len())));
    let positions: HashSet<&str> = config.radial.iter().map(|sector| sector.position.as_str()).collect();
    c.check("radial sector positions are unique", positions.len() == config.radial.len(), None);
    c.check("upper side button opens the radial menu", config.upper_button.kind == ActionKind::RadialMenu, None);
    c.check("radial centre is a right click", config.radial_center.kind == ActionKind::RightClick, None);

    // --- pen profiles read from disk --------------------------------------------

    let directories: Vec<PathBuf> = match std::env::args().nth(1) {
        Some(directory) => vec![PathBuf::from(directory)],
        None => vec![app_paths::profiles_directory(), app_paths::user_profiles_directory()],
    };
    let profiles = load_profiles(&directories);
    c.check(
        "at least one pen profile loaded",
        !profiles.is_empty(),
        Some("Profiles/*.json must sit next to the executable".to_string()),
    );

    for profile in &profiles {
        let keyword = &profile.path_keyword;
        let r = &profile.report;
        c.check(&format!("[{keyword}] report id is set"), r.report_id != 0, None);
        c.check(
            &format!("[{keyword}] coordinate range is positive"),
            profile.max_x > 0 && profile.max_y > 0,
            Some(format!("maxX={} maxY={}", profile.max_x, profile.max_y)),
        );
        c.check(&format!("[{keyword}] tip mask is set"), r.tip_mask != 0, None);
        c.check(
            &format!("[{keyword}] the two side buttons use different bits"),
            r.button0_mask != r.button1_mask,
            Some(format!("button0=0x{:02X} button1=0x{:02X}", r.button0_mask, r.button1_mask)),
        );
        c.check(
            &format!("[{keyword}] tip and side-button bits do not overlap"),
            (r.tip_mask & r.button0_mask) == 0
                && (r.tip_mask & r.button1_mask) == 0
                && (r.button0_mask & r.button1_mask) == 0,
            None,
        );
        // The in-range bit is optional, but when present it must be its own bit —
        // sharing it with tip or a button would make hover indistinguishable.
        c.check(
            &format!("[{keyword}] in-range bit is distinct when present"),
            r.in_range_mask == 0
                || ((r.in_range_mask & r.tip_mask) == 0
                    && (r.in_range_mask & r.button0_mask) == 0
                    && (r.in_range_mask & r.button1_mask) == 0),
            Some(format!("inRange=0x{:02X}", r.in_range_mask)),
        );
        c.check(
            &format!("[{keyword}] byte offsets are non-negative"),
            r.status_byte_offset >= 0 && r.x_offset >= 0 && r.y_offset >= 0,
            None,
        );
    }

    for profile in &profiles {
        let keyword = &profile.path_keyword;
        let capabilities = PenCapabilities::new(
            profile.name.clone(),
            profile.button_count,
            profile.max_x,
            profile.max_y,
            profile.max_pressure,
            PenProfileSource::Builtin,
        );
        c.check(
            &format!("[{keyword}] declares at least one side button"),
            capabilities.button_count >= 1,
            Some(format!("got {}", capabilities.button_count)),
        );
        c.check(
            &format!("[{keyword}] full-scale pressure is positive"),
            capabilities.max_pressure > 0,
            Some(format!("got {}", capabilities.max_pressure)),
        );
        c.check(
            &format!("[{keyword}] resolves as a built-in profile"),
            capabilities.source == PenProfileSource::Builtin,
            None,
        );
    }

    if c.failures == 0 {
        println!("SELF_TEST_OK");
        ExitCode::SUCCESS
    } else {
        println!("SELF_TEST_FAILED ({})", c.failures);
        ExitCode::FAILURE
    }
}

/// Same rules as `KnownPenProfiles`: files in name order, later profiles with the
/// same keyword (case-insensitive) replace earlier ones and keep their position.
fn load_profiles(directories: &[PathBuf]) -> Vec<DeviceProfileDto> {
    let mut result: Vec<DeviceProfileDto> = Vec::new();
    for directory in directories {
        for profile in load_directory(directory) {
            let lowered = profile.path_keyword.to_lowercase();
            match result.iter_mut().find(|existing| existing.path_keyword.to_lowercase() == lowered) {
                Some(slot) => *slot = profile,
                None => result.push(profile),
            }
        }
    }
    result
}

fn load_directory(directory: &Path) -> Vec<DeviceProfileDto> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    let mut profiles = Vec::new();
    for file in files {
        let loaded = std::fs::read_to_string(&file)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<DeviceProfileDto>(&text).map_err(|e| e.to_string()));
        match loaded {
            Ok(profile) => profiles.push(profile),
            Err(err) => println!("FAIL  profile {} cannot be loaded — {err}", file.display()),
        }
    }
    profiles
}
