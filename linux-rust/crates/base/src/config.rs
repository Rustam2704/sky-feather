//! Translation of `Config.cs`. The JSON keeps the original's shape (PascalCase
//! keys, enums as strings, unknown fields ignored, every field defaulted), so
//! the compatibility contract in `docs/updates.md` holds here too.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::health::{self, Problem};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Config {
    pub version: i32,
    pub auto_start_enabled: bool,
    /// True when no saved settings existed yet, i.e. the first run after a
    /// fresh install. Used to apply on-by-default preferences exactly once.
    #[serde(skip)]
    pub is_fresh_install: bool,
    /// Set when a settings file existed but could not be read: the file was renamed to
    /// this backup and defaults are in use. NOT a fresh install (`is_fresh_install` stays
    /// false), so on-by-default preferences are not applied again.
    #[serde(skip)]
    pub recovered_from: Option<PathBuf>,
    pub language: String,
    /// Window uses the compositor's own title bar instead of the app's header.
    pub system_title_bar: bool,
    pub pressure_preset: i32,
    /// "Custom" pressure mode (the preset curve is applied) instead of "Default" (linear).
    pub pressure_custom: bool,
    pub lower_button: ButtonBinding,
    pub upper_button: ButtonBinding,
    pub lower_button_hold: ButtonBinding,
    pub upper_button_hold: ButtonBinding,
    pub hold_delay_ms: u32,
    pub radial_center: ButtonBinding,
    pub radial: Vec<RadialBinding>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            auto_start_enabled: true,
            is_fresh_install: false,
            recovered_from: None,
            language: "EN".into(),
            system_title_bar: true,
            pressure_preset: 3,
            pressure_custom: false,
            lower_button: ButtonBinding::new("Undo -", ActionKind::Keys, "CTRL+Z"),
            upper_button: ButtonBinding::new("Radial Menu", ActionKind::RadialMenu, ""),
            lower_button_hold: ButtonBinding::new("Disabled", ActionKind::None, ""),
            upper_button_hold: ButtonBinding::new("Brush size", ActionKind::Keys, "ALT+RMB"),
            hold_delay_ms: 250,
            radial_center: ButtonBinding::new("Right Click", ActionKind::RightClick, ""),
            radial: default_radial(),
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf { crate::app_paths::settings() }

    /// Loads the settings. No file: a fresh install (`is_fresh_install`). A file that cannot be
    /// read or parsed is never lost: it is renamed to `<name>.bad-<YYYYMMDD-HHMMSS>` next to
    /// it, defaults are used, `recovered_from` holds the backup path and `Problem::Config` is
    /// reported (it is not a fresh install).
    pub fn load() -> Config {
        let config = Self::load_from(&Self::config_path());
        match &config.recovered_from {
            Some(backup) => health::report(Problem::Config, backup.display().to_string()),
            None => health::clear(Problem::Config),
        }
        config
    }

    fn load_from(path: &Path) -> Config {
        if !path.exists() {
            return Config { is_fresh_install: true, ..Config::default() };
        }
        match fs::read_to_string(path).map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<Config>(&text).map_err(|e| e.to_string()))
        {
            Ok(mut loaded) => {
                let defaults = default_radial();
                if loaded.radial.len() != defaults.len() {
                    loaded.radial = defaults;
                } else {
                    // A ring entry written without its position takes the default one.
                    for (entry, default) in loaded.radial.iter_mut().zip(&defaults) {
                        if entry.position.is_empty() { entry.position = default.position.clone(); }
                    }
                }
                loaded.hold_delay_ms = loaded.hold_delay_ms.clamp(100, 2000);
                loaded
            }
            Err(error) => {
                crate::log::write_err("CONFIG", "Invalid settings set aside; defaults loaded", &error);
                let backup = backup_path(path, chrono::Local::now());
                match fs::rename(path, &backup) {
                    Ok(()) => Config { recovered_from: Some(backup), ..Config::default() },
                    Err(rename_error) => {
                        // The file stays where it is, so the next save would replace it: say so.
                        crate::log::write_err("CONFIG", "Could not set the bad settings aside", &rename_error);
                        Config { recovered_from: Some(path.to_path_buf()), ..Config::default() }
                    }
                }
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
        let temporary = path.with_extension("json.tmp");
        let mut file = fs::File::create(&temporary)?;
        file.write_all(serde_json::to_string_pretty(self).map_err(std::io::Error::other)?.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &path)
    }

    /// Maps a pressure preset (0 = fast, 3 = linear, 6 = soft) to the gamma
    /// exponent of the settings-window curve preview; the pressure presets of
    /// `sky_feather_input::pressure_curve` are Bezier fits of the same gammas.
    pub fn pressure_gamma(preset: i32) -> f64 {
        match preset { 0 => 2.20, 1 => 1.60, 2 => 1.25, 4 => 0.80, 5 => 0.64, 6 => 0.50, _ => 1.0 }
    }
}

/// `<name>.bad-<YYYYMMDD-HHMMSS>` next to the settings file.
fn backup_path(path: &Path, now: chrono::DateTime<chrono::Local>) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".bad-{}", now.format("%Y%m%d-%H%M%S")));
    path.with_file_name(name)
}

fn default_radial() -> Vec<RadialBinding> {
    vec![
        RadialBinding::new("North", "Screenshot", ActionKind::ScreenClip, ""),
        RadialBinding::new("NorthEast", "Redo +", ActionKind::Keys, "CTRL+Y"),
        RadialBinding::new("East", "PASTE", ActionKind::Keys, "CTRL+V"),
        RadialBinding::new("SouthEast", "Esc", ActionKind::Keys, "ESC"),
        RadialBinding::new("South", "DELETE", ActionKind::Keys, "DELETE"),
        RadialBinding::new("SouthWest", "Undo -", ActionKind::Keys, "CTRL+Z"),
        RadialBinding::new("West", "COPY", ActionKind::Keys, "CTRL+C"),
        RadialBinding::new("NorthWest", "Backspace", ActionKind::Keys, "BACKSPACE"),
    ]
}

/// An action name this build does not know (written by a newer build) reads as `None`, so one
/// new action does not make the whole file unreadable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "String")]
pub enum ActionKind {
    #[default]
    None,
    Keys,
    ScreenClip,
    RadialMenu,
    RightClick,
}

impl From<String> for ActionKind {
    fn from(name: String) -> Self {
        match name.as_str() {
            "Keys" => Self::Keys,
            "ScreenClip" => Self::ScreenClip,
            "RadialMenu" => Self::RadialMenu,
            "RightClick" => Self::RightClick,
            _ => Self::None,
        }
    }
}

// A missing field of a binding reads as empty / no action: its own meaningful default.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ButtonBinding {
    pub name: String,
    pub kind: ActionKind,
    pub value: String,
}

impl ButtonBinding {
    pub fn new(name: &str, kind: ActionKind, value: &str) -> Self {
        Self { name: name.into(), kind, value: value.into() }
    }
}

// A missing position is filled from the default ring at load; the rest as for `ButtonBinding`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct RadialBinding {
    pub position: String,
    pub name: String,
    pub kind: ActionKind,
    pub value: String,
}

impl RadialBinding {
    pub fn new(position: &str, name: &str, kind: ActionKind, value: &str) -> Self {
        Self { position: position.into(), name: name.into(), kind, value: value.into() }
    }
}

/// The original's `System.Drawing.Point`: a screen position. On Linux it is in
/// the compositor's global logical coordinates (what Wayland outputs report),
/// not physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Point { pub x: i32, pub y: i32 }

impl Point {
    pub fn new(x: i32, y: i32) -> Self { Self { x, y } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenSample {
    pub x: i32,
    pub y: i32,
    pub pressure: i32,
    pub tip: bool,
    pub barrel: bool,
    pub eraser: bool,
    pub barrel2: bool,
    pub invert: bool,
    pub in_range: bool,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub scan_time: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sf-config-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_file_is_a_fresh_install() {
        let dir = dir("fresh");
        let config = Config::load_from(&dir.join("settings.json"));
        assert!(config.is_fresh_install);
        assert!(config.recovered_from.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unparsable_file_is_set_aside_not_lost_and_not_fresh() {
        let dir = dir("bad");
        let path = dir.join("settings.json");
        fs::write(&path, "{ not json").unwrap();
        let config = Config::load_from(&path);
        assert!(!config.is_fresh_install);
        let backup = config.recovered_from.expect("recovery reported");
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with("settings.json.bad-"));
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{ not json");
        assert!(!path.exists());
        assert_eq!(config.language, "EN");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_name_has_the_timestamp() {
        use chrono::TimeZone;
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 17, 9, 5, 7).unwrap();
        assert_eq!(
            backup_path(Path::new("/a/b/settings.json"), now),
            PathBuf::from("/a/b/settings.json.bad-20261217-090507")
        );
    }

    #[test]
    fn a_missing_binding_field_does_not_discard_the_file() {
        let dir = dir("partial");
        let path = dir.join("settings.json");
        fs::write(
            &path,
            r#"{"Language":"DE","LowerButton":{"Name":"X","Kind":"Keys"},
                "UpperButton":{"Name":"Y","Kind":"FutureAction","Value":"V"}}"#,
        )
        .unwrap();
        let config = Config::load_from(&path);
        assert!(config.recovered_from.is_none() && !config.is_fresh_install);
        assert_eq!(config.language, "DE");
        assert_eq!(config.lower_button, ButtonBinding::new("X", ActionKind::Keys, ""));
        assert_eq!(config.upper_button, ButtonBinding::new("Y", ActionKind::None, "V"));
        assert!(path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn radial_entry_without_position_takes_the_default_one() {
        let dir = dir("radial");
        let path = dir.join("settings.json");
        let entries = [r#"{"Name":"n","Kind":"Keys","Value":"A"}"#; 8].join(",");
        fs::write(&path, format!(r#"{{"Radial":[{entries}]}}"#)).unwrap();
        let config = Config::load_from(&path);
        let positions: Vec<_> = config.radial.iter().map(|r| r.position.clone()).collect();
        let expected: Vec<_> = default_radial().into_iter().map(|r| r.position).collect();
        assert_eq!(positions, expected);
        assert_eq!(config.radial[0].value, "A");
        let _ = fs::remove_dir_all(dir);
    }
}
