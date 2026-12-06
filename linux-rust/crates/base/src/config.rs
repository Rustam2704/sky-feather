//! Translation of `Config.cs`. The JSON keeps the original's shape (PascalCase
//! keys, enums as strings, unknown fields ignored, every field defaulted), so
//! the compatibility contract in `docs/updates.md` holds here too.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Config {
    pub version: i32,
    pub auto_start_enabled: bool,
    /// True when no saved settings existed yet, i.e. the first run after a
    /// fresh install. Used to apply on-by-default preferences exactly once.
    #[serde(skip)]
    pub is_fresh_install: bool,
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

    pub fn load() -> Config {
        let path = Self::config_path();
        if path.exists() {
            match fs::read_to_string(&path).map_err(|e| e.to_string())
                .and_then(|text| serde_json::from_str::<Config>(&text).map_err(|e| e.to_string()))
            {
                Ok(mut loaded) => {
                    if loaded.radial.len() != 8 { loaded.radial = default_radial(); }
                    loaded.hold_delay_ms = loaded.hold_delay_ms.clamp(100, 2000);
                    return loaded;
                }
                Err(error) => crate::log::write_err("CONFIG", "Invalid settings ignored; defaults loaded", &error),
            }
        }
        Config { is_fresh_install: true, ..Config::default() }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_string_pretty(self).map_err(std::io::Error::other)?)?;
        fs::rename(&temporary, &path)
    }

    /// Maps a pressure preset (0 = fast, 3 = linear, 6 = soft) to the gamma
    /// exponent of the settings-window curve preview; the pressure presets of
    /// `sky_feather_input::pressure_curve` are Bezier fits of the same gammas.
    pub fn pressure_gamma(preset: i32) -> f64 {
        match preset { 0 => 2.20, 1 => 1.60, 2 => 1.25, 4 => 0.80, 5 => 0.64, 6 => 0.50, _ => 1.0 }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionKind { None, Keys, ScreenClip, RadialMenu, RightClick }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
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
