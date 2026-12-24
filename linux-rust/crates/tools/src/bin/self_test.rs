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
use sky_feather_pens::known_pen_profiles::KnownPenProfiles;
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

    // With a directory: the profile files in it. Without: the profiles the application
    // uses — the built-in ones and the user's overrides — and every override file must load.
    let profiles: Vec<(String, PenCapabilities)> = match std::env::args().nth(1) {
        Some(directory) => {
            let directory = PathBuf::from(directory);
            let loaded = load_profiles(std::slice::from_ref(&directory), &mut c);
            c.check(
                "at least one pen profile loaded",
                !loaded.is_empty(),
                Some(format!("no profile *.json in {}", directory.display())),
            );
            loaded.iter().map(|profile| (profile.path_keyword.clone(), capabilities_of(profile))).collect()
        }
        None => {
            load_profiles(&[app_paths::user_profiles_directory()], &mut c);
            let known = KnownPenProfiles::by_path_keyword().to_vec();
            c.check("at least one pen profile loaded", !known.is_empty(), Some("no built-in or user profiles".to_string()));
            known
        }
    };

    for (keyword, capabilities) in &profiles {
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
    }

    // The profile loading above logs.
    sky_feather_base::log::flush();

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
fn capabilities_of(profile: &DeviceProfileDto) -> PenCapabilities {
    PenCapabilities::new(
        profile.name.clone(),
        profile.button_count,
        profile.max_x,
        profile.max_y,
        profile.max_pressure,
        PenProfileSource::Builtin,
    )
}

fn load_profiles(directories: &[PathBuf], c: &mut Checks) -> Vec<DeviceProfileDto> {
    let mut result: Vec<DeviceProfileDto> = Vec::new();
    for directory in directories {
        for profile in load_directory(directory, c) {
            let lowered = profile.path_keyword.to_lowercase();
            match result.iter_mut().find(|existing| existing.path_keyword.to_lowercase() == lowered) {
                Some(slot) => *slot = profile,
                None => result.push(profile),
            }
        }
    }
    result
}

fn load_directory(directory: &Path, c: &mut Checks) -> Vec<DeviceProfileDto> {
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
            Err(err) => c.check(&format!("profile {} loads", file.display()), false, Some(err)),
        }
    }
    profiles
}
