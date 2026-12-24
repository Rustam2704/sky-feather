//! Translation of `Config.cs`. The JSON keeps the original's shape (PascalCase
//! keys, enums as strings, unknown fields ignored, every field defaulted), so
//! the compatibility contract in `docs/updates.md` holds here too. What this build does not
//! know (a newer build's fields and action names) is kept and written back. A known field
//! with an unusable value costs that field only, which takes its default.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::health::{self, Problem};
use crate::json_file;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Config {
    pub version: i32,
    pub auto_start_enabled: bool,
    /// The settings were first written by a copy that is not the installed one: the autostart default waits for
    /// the installed copy. In the file only while it is owed; a file without it owes nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto_start_default_owed: bool,
    /// True when no saved settings existed yet, i.e. the first run after a
    /// fresh install. Used to apply on-by-default preferences exactly once.
    #[serde(skip)]
    pub is_fresh_install: bool,
    /// Set when a settings file did not parse and was renamed to this backup: defaults are
    /// in use. NOT a fresh install (`is_fresh_install` stays false), so on-by-default
    /// preferences are not applied again.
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
    /// Fields of a newer build, written back as they were read.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, Value>,
}

/// What is still to be kept or named of the settings file of this start. It lasts until a save has succeeded.
/// The paths are named at the load, so that what is told then is what the save does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Keep {
    /// The file could not be read: it is moved aside to here.
    Unread(PathBuf),
    /// The file does not parse and could not be renamed at the load: it is moved aside to here.
    Bad(PathBuf),
    /// Its ring has another number of sectors, which memory does not hold: it is copied to here.
    Ring(PathBuf),
    /// The unread file was moved here by a save that then failed: still to be named.
    MovedTo(PathBuf),
}

/// How a folder that is open for it is synced: a parameter, so that a test can answer for the file system.
type FolderSync<'a> = &'a dyn Fn(&fs::File) -> std::io::Result<()>;

// Linux's numbers; a file system without folder sync answers one of them.
const EINVAL: i32 = 22;
const EOPNOTSUPP: i32 = 95; // the same number as ENOTSUP

/// It belongs to the file, not to a `Config`: those are cloned.
static KEEP: Mutex<Option<Keep>> = Mutex::new(None);

fn keep_state() -> MutexGuard<'static, Option<Keep>> {
    KEEP.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            auto_start_enabled: true,
            auto_start_default_owed: false,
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
            unknown: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf { crate::app_paths::settings() }

    /// Loads the settings. No file: a fresh install (`is_fresh_install`). A file that cannot be
    /// read is left where it is: defaults are used, `Problem::ConfigUnread` is reported and the
    /// first save moves it to `<name>.unread-<YYYYMMDD-HHMMSS>`. A file that is no JSON object
    /// is renamed to `<name>.bad-<YYYYMMDD-HHMMSS>`, defaults are used, `recovered_from` holds
    /// the backup path and `Problem::Config` is reported; if the rename fails,
    /// `Problem::ConfigBad` is reported and the first save moves the file there. None of these
    /// is a fresh install. A known field with an unusable value takes its default. A ring of
    /// another number of sectors (a newer build's) is replaced by the default one in memory
    /// only: `Problem::ConfigRing` is reported and the first save copies the file to
    /// `<name>.ring-<YYYYMMDD-HHMMSS>`. The reported names are those the save uses.
    pub fn load() -> Config {
        let mut keep = keep_state();
        let (config, unread) = Self::load_from(&Self::config_path(), &mut keep);
        match &config.recovered_from {
            Some(backup) => health::report(Problem::Config, backup.display().to_string()),
            None => health::clear(Problem::Config),
        }
        for (problem, detail) in told(keep.as_ref(), unread) {
            match detail {
                Some(detail) => health::report(problem, detail),
                None => health::clear(problem),
            }
        }
        config
    }

    /// The settings at `path`, and why it could not be read if it could not; `keep` is set to match.
    fn load_from(path: &Path, keep: &mut Option<Keep>) -> (Config, Option<String>) {
        *keep = None;
        match fs::read(path) {
            Ok(bytes) => (Self::parse(path, &bytes, keep), None),
            // Not `exists()`: it says "no" for a folder without permission too.
            Err(error) if error.kind() == ErrorKind::NotFound => {
                (Config { is_fresh_install: true, ..Config::default() }, None)
            }
            Err(error) => {
                crate::log::write_err("CONFIG", "Settings could not be read; defaults loaded", &error);
                *keep = Some(Keep::Unread(dated_path(path, "unread", chrono::Local::now())));
                (Config::default(), Some(error.to_string()))
            }
        }
    }

    /// The settings in `bytes`, read from `path`; bytes that are no JSON object are set aside.
    fn parse(path: &Path, bytes: &[u8], keep: &mut Option<Keep>) -> Config {
        let read = serde_json::from_slice::<Map<String, Value>>(json_file::text(bytes)).and_then(|mut file| {
            for field in mend(&mut file) {
                crate::log::write("CONFIG", &format!("{field} has an unusable value; the default is used"));
            }
            serde_json::from_value::<Config>(Value::Object(file))
        });
        match read {
            Ok(mut loaded) => {
                let defaults = default_radial();
                if loaded.radial.len() != defaults.len() {
                    // A file without a ring has the default one here already; an empty one holds nothing.
                    if !loaded.radial.is_empty() {
                        *keep = Some(Keep::Ring(dated_path(path, "ring", chrono::Local::now())));
                    }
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
                        // The file stays where it is: the first save moves it, or fails.
                        crate::log::write_err("CONFIG", "Could not set the bad settings aside", &rename_error);
                        *keep = Some(Keep::Bad(backup));
                        Config::default()
                    }
                }
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        // The lock is held across the reports too: the one health listener only posts to the UI thread.
        self.save_to(&Self::config_path(), &mut keep_state())
    }

    /// `save` at `path`. Once anything is written, what could not be read is no longer what is there.
    fn save_to(&self, path: &Path, keep: &mut Option<Keep>) -> std::io::Result<()> {
        let kept = self.write_to(path, keep)?;
        health::clear(Problem::ConfigUnread);
        health::clear(Problem::ConfigBad);
        health::clear(Problem::ConfigRing);
        if let Some(kept) = kept {
            health::report(Problem::Config, kept.display().to_string());
        }
        health::clear(Problem::ConfigSave);
        Ok(())
    }

    /// Returns where an unread or bad file was moved to, from the one save that succeeded, also when an earlier,
    /// failed one moved it. The new one is complete under its temporary name before the old one is moved or
    /// copied, so a full disk leaves what was there in its place.
    fn write_to(&self, path: &Path, keep: &mut Option<Keep>) -> std::io::Result<Option<PathBuf>> {
        self.write_with(path, keep, &fs::File::sync_all)
    }

    fn write_with(&self, path: &Path, keep: &mut Option<Keep>, sync: FolderSync) -> std::io::Result<Option<PathBuf>> {
        if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
        let temporary = path.with_extension("json.tmp");
        let mut file = fs::File::create(&temporary)?;
        file.write_all(serde_json::to_string_pretty(self).map_err(std::io::Error::other)?.as_bytes())?;
        file.sync_all()?;
        drop(file);
        let moved = keep_old(path, keep, sync)?;
        fs::rename(&temporary, path)?;
        *keep = None;
        Ok(moved)
    }

    /// Maps a pressure preset (0 = fast, 3 = linear, 6 = soft) to the gamma
    /// exponent of the settings-window curve preview; the pressure presets of
    /// `sky_feather_input::pressure_curve` are Bezier fits of the same gammas.
    pub fn pressure_gamma(preset: i32) -> f64 {
        match preset { 0 => 2.20, 1 => 1.60, 2 => 1.25, 4 => 0.80, 5 => 0.64, 6 => 0.50, _ => 1.0 }
    }
}

/// What the load says of a file that is still to be kept: for each problem its detail, `None` to clear it.
fn told(keep: Option<&Keep>, unread: Option<String>) -> [(Problem, Option<String>); 3] {
    let (mut not_read, mut bad, mut ring) = (None, None, None);
    match keep {
        Some(Keep::Unread(name)) => not_read = unread.map(|error| format!("{}; {error}", name.display())),
        Some(Keep::Bad(name)) => bad = Some(name.display().to_string()),
        Some(Keep::Ring(name)) => ring = Some(name.display().to_string()),
        Some(Keep::MovedTo(_)) | None => {}
    }
    [(Problem::ConfigUnread, not_read), (Problem::ConfigBad, bad), (Problem::ConfigRing, ring)]
}

/// Before a write over a file of which something must be kept: moves an unread or bad file aside and returns
/// where to (again if an earlier save moved it and then failed), or copies one with another ring. A move or
/// copy that fails fails the save, so the file is never written over. A file that is gone needs neither.
fn keep_old(path: &Path, keep: &mut Option<Keep>, sync: FolderSync) -> std::io::Result<Option<PathBuf>> {
    let done = match keep {
        None => return Ok(None),
        Some(Keep::MovedTo(aside)) => return Ok(Some(aside.clone())),
        Some(Keep::Unread(aside) | Keep::Bad(aside)) => {
            fs::rename(path, aside.as_path()).map(|()| Some(aside.clone()))
        }
        Some(Keep::Ring(copy)) => {
            match fs::copy(path, copy.as_path()) {
                Ok(_) => {
                    // On the disk before the rename over the original: a power cut must not leave an empty copy
                    // next to the new file. Its errors never mean "the original is gone", so they leave here.
                    // A retry after a failure here writes the same name again, so there is never a second copy.
                    sync_with_folder(copy, sync)?;
                    let message = format!("The ring of another length is kept in {}", copy.display());
                    crate::log::write("CONFIG", &message);
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        }
    };
    let moved = match done {
        Ok(moved) => moved,
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    *keep = moved.clone().map(Keep::MovedTo);
    Ok(moved)
}

/// Syncs the file and the folder that names it.
fn sync_with_folder(file: &Path, sync: FolderSync) -> std::io::Result<()> {
    fs::File::open(file)?.sync_all()?;
    if let Some(parent) = file.parent() { sync_folder(parent, sync)?; }
    Ok(())
}

/// A folder that may not be opened, or that its file system cannot sync, is logged and passed: otherwise no save
/// would ever succeed there. A real I/O error is returned.
fn sync_folder(folder: &Path, sync: FolderSync) -> std::io::Result<()> {
    let error = match fs::File::open(folder) {
        Ok(opened) => match sync(&opened) {
            Err(error) if matches!(error.raw_os_error(), Some(EINVAL | EOPNOTSUPP)) => error,
            done => return done,
        },
        Err(error) if error.kind() == ErrorKind::PermissionDenied => error,
        Err(error) => return Err(error),
    };
    crate::log::write_err("CONFIG", "The settings folder could not be synced", &error);
    Ok(())
}

/// `<name>.bad-<YYYYMMDD-HHMMSS>` next to the settings file.
fn backup_path(path: &Path, now: chrono::DateTime<chrono::Local>) -> PathBuf {
    dated_path(path, "bad", now)
}

fn dated_path(path: &Path, mark: &str, now: chrono::DateTime<chrono::Local>) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".{mark}-{}", now.format("%Y%m%d-%H%M%S")));
    path.with_file_name(name)
}

/// Makes every known field of the file one the program can take: a number is rounded, an unusable value is
/// removed, so that its default applies. Returns the names of those removed or replaced. Unknown fields stay.
fn mend(file: &mut Map<String, Value>) -> Vec<String> {
    let mut mended = Vec::new();
    for key in ["AutoStartEnabled", "AutoStartDefaultOwed", "SystemTitleBar", "PressureCustom"] {
        mend_field(file, "", key, usable_switch, &mut mended);
    }
    for key in ["Version", "PressurePreset"] {
        mend_field(file, "", key, usable_i32, &mut mended);
    }
    mend_field(file, "", "Language", usable_text, &mut mended);
    mend_field(file, "", "HoldDelayMs", usable_delay, &mut mended);
    for key in ["LowerButton", "UpperButton", "LowerButtonHold", "UpperButtonHold", "RadialCenter"] {
        mend_field(file, "", key, usable_object, &mut mended);
        if let Some(Value::Object(binding)) = file.get_mut(key) {
            mend_binding(binding, &format!("{key}."), &mut mended);
        }
    }
    mend_field(file, "", "Radial", usable_array, &mut mended);
    let Some(Value::Array(ring)) = file.get_mut("Radial") else { return mended };
    let defaults = default_radial();
    if ring.len() != defaults.len() {
        // Replaced as a whole and kept in its copy: only its length counts.
        ring.fill(Value::Object(Map::new()));
        return mended;
    }
    for (index, (sector, default)) in ring.iter_mut().zip(defaults).enumerate() {
        if let Value::Object(fields) = sector {
            let at = format!("Radial[{index}].");
            mend_field(fields, &at, "Position", usable_text, &mut mended);
            mend_binding(fields, &at, &mut mended);
        } else {
            *sector = serde_json::json!({
                "Position": default.position, "Name": default.name,
                "Kind": default.kind.name(), "Value": default.value,
            });
            mended.push(format!("Radial[{index}]"));
        }
    }
    mended
}

fn mend_binding(binding: &mut Map<String, Value>, at: &str, mended: &mut Vec<String>) {
    mend_field(binding, at, "Name", usable_text, mended);
    mend_field(binding, at, "Kind", usable_kind, mended);
    mend_field(binding, at, "Value", usable_text, mended);
}

/// `usable` gives the value to read for the one in the file, or `None` if there is none.
fn mend_field(
    object: &mut Map<String, Value>,
    at: &str,
    key: &str,
    usable: fn(&Value) -> Option<Value>,
    mended: &mut Vec<String>,
) {
    let Some(value) = object.get_mut(key) else { return };
    match usable(value) {
        Some(read) => *value = read,
        None => {
            object.remove(key);
            mended.push(format!("{at}{key}"));
        }
    }
}

fn usable_switch(value: &Value) -> Option<Value> { value.is_boolean().then(|| value.clone()) }

fn usable_text(value: &Value) -> Option<Value> { value.is_string().then(|| value.clone()) }

fn usable_object(value: &Value) -> Option<Value> { value.is_object().then(|| value.clone()) }

fn usable_array(value: &Value) -> Option<Value> { value.is_array().then(|| value.clone()) }

/// A name, or a whole number as the Windows program's enum counts.
fn usable_kind(value: &Value) -> Option<Value> {
    (value.is_string() || value.as_f64().is_some_and(|n| n.fract() == 0.0)).then(|| value.clone())
}

fn usable_i32(value: &Value) -> Option<Value> {
    let number = value.as_f64()?.round();
    (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number).then(|| Value::from(number as i32))
}

/// Any number: the clamp of the load bounds it.
fn usable_delay(value: &Value) -> Option<Value> {
    value.as_f64().map(|n| Value::from(n.round().clamp(0.0, f64::from(u32::MAX)) as u32))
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

/// An action this build does not know (written by a newer build) reads as `None`, so one new
/// action does not make the whole file unreadable. A binding keeps the name or number it did not know.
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
        Self::named(&name).unwrap_or_default()
    }
}

impl ActionKind {
    /// In the order of the Windows program's enum: a number in the file is an index here.
    const ALL: [Self; 5] = [Self::None, Self::Keys, Self::ScreenClip, Self::RadialMenu, Self::RightClick];

    /// The action of a name, in any ASCII case.
    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name().eq_ignore_ascii_case(name))
    }

    fn numbered(number: f64) -> Option<Self> {
        Self::ALL.into_iter().zip(0_u8..).find(|(_, index)| f64::from(*index) == number).map(|(kind, _)| kind)
    }

    /// The name in the file.
    fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Keys => "Keys",
            Self::ScreenClip => "ScreenClip",
            Self::RadialMenu => "RadialMenu",
            Self::RightClick => "RightClick",
        }
    }
}

/// What a binding holds of a newer build: an action name or number this one does not know, and fields.
#[derive(Debug, Clone, PartialEq, Default)]
struct Kept {
    kind: Option<Value>,
    fields: BTreeMap<String, Value>,
}

impl Kept {
    fn read(kind: Value, fields: BTreeMap<String, Value>) -> (ActionKind, Self) {
        let (known, holds_a_name) = match &kind {
            Value::String(name) => (ActionKind::named(name), !name.is_empty()),
            Value::Number(number) => (number.as_f64().and_then(ActionKind::numbered), true),
            _ => (None, false),
        };
        let unknown = (known.is_none() && holds_a_name).then_some(kind);
        (known.unwrap_or_default(), Self { kind: unknown, fields })
    }

    /// The action to write for a binding that acts as `kind`.
    fn written_kind(&self, kind: ActionKind) -> Value {
        match &self.kind {
            Some(unknown) if kind == ActionKind::None => unknown.clone(),
            _ => kind.name().into(),
        }
    }
}

// A missing field of a binding reads as empty / no action: its own meaningful default.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(from = "ButtonShape", into = "ButtonShape")]
pub struct ButtonBinding {
    pub name: String,
    pub kind: ActionKind,
    pub value: String,
    kept: Kept,
}

impl ButtonBinding {
    pub fn new(name: &str, kind: ActionKind, value: &str) -> Self {
        Self { name: name.into(), kind, value: value.into(), kept: Kept::default() }
    }

    /// What the person saved in the editor. Nothing changed: the unknown action stays.
    pub fn edit(&mut self, name: &str, kind: ActionKind, value: &str) {
        if self.name == name && self.kind == kind && self.value == value {
            return;
        }
        self.name = name.into();
        self.kind = kind;
        self.value = value.into();
        self.kept.kind = None;
    }
}

/// `ButtonBinding` as it is in the file.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct ButtonShape {
    name: String,
    kind: Value,
    value: String,
    #[serde(flatten)]
    fields: BTreeMap<String, Value>,
}

impl From<ButtonShape> for ButtonBinding {
    fn from(shape: ButtonShape) -> Self {
        let (kind, kept) = Kept::read(shape.kind, shape.fields);
        Self { name: shape.name, kind, value: shape.value, kept }
    }
}

impl From<ButtonBinding> for ButtonShape {
    fn from(binding: ButtonBinding) -> Self {
        let kind = binding.kept.written_kind(binding.kind);
        Self { name: binding.name, kind, value: binding.value, fields: binding.kept.fields }
    }
}

// A missing position is filled from the default ring at load; the rest as for `ButtonBinding`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(from = "RadialShape", into = "RadialShape")]
pub struct RadialBinding {
    pub position: String,
    pub name: String,
    pub kind: ActionKind,
    pub value: String,
    kept: Kept,
}

impl RadialBinding {
    pub fn new(position: &str, name: &str, kind: ActionKind, value: &str) -> Self {
        Self { position: position.into(), name: name.into(), kind, value: value.into(), kept: Kept::default() }
    }

    /// As `ButtonBinding::edit`; the position stays.
    pub fn edit(&mut self, name: &str, kind: ActionKind, value: &str) {
        if self.name == name && self.kind == kind && self.value == value {
            return;
        }
        self.name = name.into();
        self.kind = kind;
        self.value = value.into();
        self.kept.kind = None;
    }
}

/// `RadialBinding` as it is in the file.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct RadialShape {
    position: String,
    name: String,
    kind: Value,
    value: String,
    #[serde(flatten)]
    fields: BTreeMap<String, Value>,
}

impl From<RadialShape> for RadialBinding {
    fn from(shape: RadialShape) -> Self {
        let (kind, kept) = Kept::read(shape.kind, shape.fields);
        Self { position: shape.position, name: shape.name, kind, value: shape.value, kept }
    }
}

impl From<RadialBinding> for RadialShape {
    fn from(binding: RadialBinding) -> Self {
        let kind = binding.kept.written_kind(binding.kind);
        Self { position: binding.position, name: binding.name, kind, value: binding.value, fields: binding.kept.fields }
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
        let (config, unread) = Config::load_from(&dir.join("settings.json"), &mut None);
        assert!(config.is_fresh_install && unread.is_none());
        assert!(config.recovered_from.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unparsable_file_is_set_aside_not_lost_and_not_fresh() {
        let dir = dir("bad");
        let path = dir.join("settings.json");
        fs::write(&path, "{ not json").unwrap();
        let (config, _) = Config::load_from(&path, &mut None);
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
        let (config, _) = Config::load_from(&path, &mut None);
        assert!(config.recovered_from.is_none() && !config.is_fresh_install);
        assert_eq!(config.language, "DE");
        assert_eq!(config.lower_button, ButtonBinding::new("X", ActionKind::Keys, ""));
        let upper = &config.upper_button;
        assert_eq!((upper.name.as_str(), upper.kind, upper.value.as_str()), ("Y", ActionKind::None, "V"));
        assert!(path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn radial_entry_without_position_takes_the_default_one() {
        let dir = dir("radial");
        let path = dir.join("settings.json");
        let entries = [r#"{"Name":"n","Kind":"Keys","Value":"A"}"#; 8].join(",");
        fs::write(&path, format!(r#"{{"Radial":[{entries}]}}"#)).unwrap();
        let (config, _) = Config::load_from(&path, &mut None);
        let positions: Vec<_> = config.radial.iter().map(|r| r.position.clone()).collect();
        let expected: Vec<_> = default_radial().into_iter().map(|r| r.position).collect();
        assert_eq!(positions, expected);
        assert_eq!(config.radial[0].value, "A");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unreadable_file_is_kept_by_the_first_save_only() {
        let dir = dir("unread");
        let path = dir.join("settings.json");
        // A directory at the path cannot be read by anyone, root included.
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside"), "old").unwrap();
        let mut keep = None;
        let (config, error) = Config::load_from(&path, &mut keep);
        assert!(matches!(keep, Some(Keep::Unread(_))) && error.is_some());
        assert!(!config.is_fresh_install && config.recovered_from.is_none());
        assert!(path.is_dir(), "not set aside at load");

        let kept = config.write_to(&path, &mut keep).unwrap().expect("moved aside");
        assert!(kept.file_name().unwrap().to_string_lossy().starts_with("settings.json.unread-"));
        assert_eq!(fs::read_to_string(kept.join("inside")).unwrap(), "old");
        assert!(path.is_file());

        assert_eq!(config.write_to(&path, &mut keep).unwrap(), None);
        assert!(path.is_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_that_cannot_write_leaves_the_unread_file_in_its_place() {
        let dir = dir("full");
        let path = dir.join("settings.json");
        fs::write(&path, "old").unwrap();
        // The temporary file cannot be created, as on a full disk.
        fs::create_dir(dir.join("settings.json.tmp")).unwrap();
        let mut keep = Some(Keep::Unread(dir.join("aside")));
        assert!(Config::default().write_to(&path, &mut keep).is_err());
        assert_eq!(keep, Some(Keep::Unread(dir.join("aside"))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_move_that_fails_fails_the_save() {
        let dir = dir("stuck");
        fs::write(dir.join("file"), "").unwrap();
        let path = dir.join("file").join("settings.json");
        for before in [Keep::Unread(dir.join("aside")), Keep::Bad(dir.join("aside"))] {
            let mut keep = Some(before.clone());
            assert!(keep_old(&path, &mut keep, &fs::File::sync_all).is_err());
            assert_eq!(keep, Some(before));
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_ring_of_another_length_is_copied_by_the_first_save_only() {
        let dir = dir("ring");
        let path = dir.join("settings.json");
        let entries: Vec<String> =
            (0..7).map(|n| format!(r#"{{"Name":"own {n}","Kind":"Keys","Value":"A"}}"#)).collect();
        let old = format!(r#"{{"Radial":[{}]}}"#, entries.join(","));
        fs::write(&path, &old).unwrap();
        let copies = || -> Vec<PathBuf> {
            fs::read_dir(&dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("settings.json.ring-"))
                .collect()
        };
        let mut keep = None;
        let (config, _) = Config::load_from(&path, &mut keep);
        assert_eq!(config.radial, default_radial());
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        assert!(copies().is_empty());

        assert_eq!(config.write_to(&path, &mut keep).unwrap(), None);
        let kept = copies();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read_to_string(&kept[0]).unwrap(), old);
        let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["Radial"].as_array().unwrap().len(), 8);

        // Removed, so that a second copy of the same second would show.
        fs::remove_file(&kept[0]).unwrap();
        config.write_to(&path, &mut keep).unwrap();
        assert!(copies().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A settings file with a ring of seven, its text, and the state of a load with a name no clock gives.
    fn other_ring(dir: &Path) -> (PathBuf, String, Option<Keep>) {
        let path = dir.join("settings.json");
        let old = format!(r#"{{"Radial":[{}]}}"#, ["{}"; 7].join(","));
        fs::write(&path, &old).unwrap();
        (path, old, Some(Keep::Ring(dir.join("settings.json.ring-20000101-000000"))))
    }

    fn ring_copies(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("settings.json.ring-"))
            .collect()
    }

    #[test]
    fn a_folder_that_cannot_be_synced_does_not_fail_the_save() {
        for code in [EINVAL, EOPNOTSUPP] {
            let dir = dir(&format!("nosync-{code}"));
            let (path, old, mut keep) = other_ring(&dir);
            let refuses = |_: &fs::File| Err(std::io::Error::from_raw_os_error(code));
            Config::default().write_with(&path, &mut keep, &refuses).unwrap();
            assert_ne!(fs::read_to_string(&path).unwrap(), old);
            let kept = ring_copies(&dir);
            assert_eq!(kept.len(), 1);
            assert_eq!(fs::read_to_string(&kept[0]).unwrap(), old);
            assert_eq!(keep, None);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_folder_that_may_not_be_opened_does_not_fail_the_save() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir("noopen");
        let (path, old, mut keep) = other_ring(&dir);
        // May be entered and written, not read. Root opens it all the same and then this shows nothing.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
        let saved = Config::default().write_to(&path, &mut keep);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        saved.unwrap();
        assert_ne!(fs::read_to_string(&path).unwrap(), old);
        assert_eq!(ring_copies(&dir).len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_io_error_of_the_folder_fails_the_save_and_retries_keep_one_copy() {
        let dir = dir("eio");
        let (path, old, mut keep) = other_ring(&dir);
        let before = keep.clone();
        let broken = |_: &fs::File| Err(std::io::Error::from_raw_os_error(5));
        for _ in 0..2 {
            assert!(Config::default().write_with(&path, &mut keep, &broken).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), old);
            assert_eq!(ring_copies(&dir).len(), 1);
            assert_eq!(keep, before);
        }
        Config::default().write_to(&path, &mut keep).unwrap();
        let kept = ring_copies(&dir);
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read_to_string(&kept[0]).unwrap(), old);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_that_fails_after_the_copy_does_not_copy_again() {
        let dir = dir("aftercopy");
        let (path, old, mut keep) = other_ring(&dir);
        // The new file is gone by the time it is to be renamed over the old one.
        let loses = |_: &fs::File| fs::remove_file(dir.join("settings.json.tmp"));
        assert!(Config::default().write_with(&path, &mut keep, &loses).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        let kept = ring_copies(&dir);
        assert_eq!(kept.len(), 1);
        // Removed, so that another copy would show.
        fs::remove_file(&kept[0]).unwrap();
        Config::default().write_to(&path, &mut keep).unwrap();
        assert!(ring_copies(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_without_ring_entries_is_not_copied() {
        let dir = dir("noring");
        let path = dir.join("settings.json");
        for text in ["{}", r#"{"Radial":[]}"#] {
            fs::write(&path, text).unwrap();
            let mut keep = Some(Keep::Ring(dir.join("stale")));
            let (config, _) = Config::load_from(&path, &mut keep);
            assert_eq!(config.radial, default_radial());
            assert_eq!(keep, None, "{text}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_owed_autostart_default_is_in_the_file_only_while_it_is_owed() {
        let dir = dir("owed");
        let path = dir.join("settings.json");
        for owed in [true, false] {
            let config = Config { auto_start_default_owed: owed, ..Config::default() };
            config.write_to(&path, &mut None).unwrap();
            let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(written.get("AutoStartDefaultOwed").is_some(), owed);
            let (loaded, _) = Config::load_from(&path, &mut None);
            assert_eq!(loaded.auto_start_default_owed, owed);
            assert!(loaded.unknown.is_empty());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn any_successful_save_ends_the_unread_state_and_names_a_file_moved_earlier() {
        // The problems are process-wide and `health`'s own test counts every change: a process of its own.
        const CHILD: &str = "SKY_FEATHER_TEST_CONFIG_HEALTH";
        if std::env::var_os(CHILD).is_none() {
            let module = module_path!().split_once("::").unwrap().1;
            let name = format!("{module}::any_successful_save_ends_the_unread_state_and_names_a_file_moved_earlier");
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name.as_str()])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && out.contains("1 passed"), "{out}");
            return;
        }
        let dir = dir("ended");
        let path = dir.join("settings.json");
        let config = Config::default();
        let unread = || health::active().iter().any(|(problem, _)| *problem == Problem::ConfigUnread);
        let named = |file: &Path| health::active().contains(&(Problem::Config, file.display().to_string()));

        // The person removed the file that could not be read.
        let mut keep = Some(Keep::Unread(dir.join("gone")));
        health::report(Problem::ConfigUnread, "denied");
        health::report(Problem::ConfigBad, "name");
        health::report(Problem::ConfigRing, "name");
        config.save_to(&path, &mut keep).unwrap();
        assert!(!unread());
        let ended = [Problem::ConfigBad, Problem::ConfigRing];
        assert!(health::active().iter().all(|(problem, _)| !ended.contains(problem)));
        assert_eq!(keep, None);

        // An earlier save moved the file and then failed at its last rename.
        fs::write(&path, "old").unwrap();
        keep = Some(Keep::Unread(dir.join("moved")));
        health::report(Problem::ConfigUnread, "denied");
        let aside = keep_old(&path, &mut keep, &fs::File::sync_all).unwrap().expect("moved aside");
        assert!(!path.exists());
        config.save_to(&path, &mut keep).unwrap();
        assert!(!unread());
        assert!(named(&aside));
        // The next one has nothing left to move.
        config.save_to(&path, &mut keep).unwrap();
        assert_eq!(keep, None);
        assert_eq!(fs::read_to_string(&aside).unwrap(), "old");

        health::clear(Problem::Config);
        let _ = fs::remove_dir_all(dir);
    }

    fn loaded(name: &str, text: &str) -> Config {
        let dir = dir(name);
        let path = dir.join("settings.json");
        fs::write(&path, text).unwrap();
        let (config, _) = Config::load_from(&path, &mut None);
        let _ = fs::remove_dir_all(dir);
        config
    }

    fn mended(file: &Value) -> Vec<String> {
        mend(&mut file.as_object().unwrap().clone())
    }

    #[test]
    fn a_wrong_type_costs_only_that_field() {
        let own = Config {
            version: 7,
            auto_start_enabled: false,
            auto_start_default_owed: true,
            language: "DE".into(),
            system_title_bar: false,
            pressure_preset: 5,
            pressure_custom: true,
            lower_button: ButtonBinding::new("a", ActionKind::Keys, "A"),
            upper_button: ButtonBinding::new("b", ActionKind::Keys, "B"),
            lower_button_hold: ButtonBinding::new("c", ActionKind::Keys, "C"),
            upper_button_hold: ButtonBinding::new("d", ActionKind::Keys, "D"),
            hold_delay_ms: 700,
            radial_center: ButtonBinding::new("e", ActionKind::Keys, "E"),
            radial: default_radial().into_iter().map(|d| RadialBinding { name: "own".into(), ..d }).collect(),
            ..Config::default()
        };
        let own = serde_json::to_value(own).unwrap();
        let default = serde_json::to_value(Config::default()).unwrap();
        let cases = [
            ("Version", "\"1\""), ("Version", "3000000000"), ("AutoStartEnabled", "1"),
            ("AutoStartDefaultOwed", "null"), ("Language", "null"), ("Language", "3"), ("SystemTitleBar", "\"true\""),
            ("PressurePreset", "null"), ("PressurePreset", "1e300"), ("PressureCustom", "[]"), ("LowerButton", "null"),
            ("UpperButton", "3"), ("LowerButtonHold", "[]"), ("UpperButtonHold", "\"x\""), ("HoldDelayMs", "\"250\""),
            ("RadialCenter", "null"), ("Radial", "null"), ("Radial", "{}"),
        ];
        for (key, wrong) in cases {
            let mut file = own.clone();
            file[key] = serde_json::from_str(wrong).unwrap();
            assert_eq!(mended(&file), [key], "{key}: {wrong}");
            let config = loaded("wrong", &file.to_string());
            assert!(config.recovered_from.is_none(), "{key}: {wrong}");
            let mut expected = own.clone();
            match default.get(key) {
                Some(value) => expected[key] = value.clone(),
                // In the file only while it is owed.
                None => drop(expected.as_object_mut().unwrap().remove(key)),
            }
            assert_eq!(serde_json::to_value(&config).unwrap(), expected, "{key}: {wrong}");
        }
    }

    #[test]
    fn a_wrong_field_of_a_binding_and_a_null_sector_cost_only_themselves() {
        let mut file = serde_json::to_value(Config::default()).unwrap();
        file["LowerButton"] = serde_json::json!({ "Name": null, "Kind": true, "Value": 5, "Own": null });
        file["Radial"][1] = Value::Null;
        file["Radial"][2]["Position"] = serde_json::json!(4);
        file["Radial"][3]["Value"] = Value::Null;
        file["Radial"][4] = serde_json::json!("x");
        assert_eq!(
            mended(&file),
            [
                "LowerButton.Name", "LowerButton.Kind", "LowerButton.Value", "Radial[1]", "Radial[2].Position",
                "Radial[3].Value", "Radial[4]",
            ]
        );
        let config = loaded("sector", &file.to_string());
        assert!(config.recovered_from.is_none());
        let mut expected = Config::default();
        expected.radial[3].value.clear();
        assert_eq!(config.radial, expected.radial);
        let lower = serde_json::to_value(&config.lower_button).unwrap();
        assert_eq!(lower, serde_json::json!({ "Name": "", "Kind": "None", "Value": "", "Own": null }));
    }

    #[test]
    fn any_number_is_a_hold_delay_and_a_fraction_is_rounded() {
        for (written, read) in [("-1", 100), ("250.5", 251), ("1e12", 2000)] {
            assert_eq!(loaded("delay", &format!(r#"{{"HoldDelayMs":{written}}}"#)).hold_delay_ms, read, "{written}");
        }
        let config = loaded("rounded", r#"{"Version":1.6,"PressurePreset":4.4}"#);
        assert_eq!((config.version, config.pressure_preset), (2, 4));
    }

    #[test]
    fn a_kind_is_read_in_any_case_and_as_the_windows_number() {
        let read = |kind: Value| {
            let file = serde_json::json!({ "LowerButton": { "Kind": kind } });
            let config = loaded("kind", &file.to_string());
            let written = serde_json::to_value(&config).unwrap()["LowerButton"]["Kind"].clone();
            (config.lower_button.kind, written)
        };
        assert_eq!(read("keys".into()), (ActionKind::Keys, "Keys".into()));
        assert_eq!(read("SCREENCLIP".into()), (ActionKind::ScreenClip, "ScreenClip".into()));
        for (number, kind) in ActionKind::ALL.into_iter().enumerate() {
            assert_eq!(read(number.into()), (kind, kind.name().into()));
        }
        for unknown in [Value::from(9), Value::from(-1), Value::from("FutureAction")] {
            assert_eq!(read(unknown.clone()), (ActionKind::None, unknown));
        }
    }

    #[test]
    fn a_file_that_is_no_object_is_set_aside() {
        for text in ["[]", r#""text""#, "3", "null"] {
            let config = loaded("notobject", text);
            assert!(config.recovered_from.is_some(), "{text}");
        }
    }

    #[test]
    fn a_bad_file_that_stays_is_not_named_as_kept_and_the_first_save_moves_it() {
        let dir = dir("badstays");
        let path = dir.join("settings.json");
        let mut keep = None;
        // Nothing at the path, so the rename of the load fails.
        let config = Config::parse(&path, b"{ not json", &mut keep);
        assert!(config.recovered_from.is_none() && !config.is_fresh_install);
        let Some(Keep::Bad(name)) = keep.clone() else { panic!("{keep:?}") };
        assert_eq!(told(keep.as_ref(), None)[1], (Problem::ConfigBad, Some(name.display().to_string())));

        fs::write(&path, "{ not json").unwrap();
        assert_eq!(config.write_to(&path, &mut keep).unwrap(), Some(name.clone()));
        assert_eq!(fs::read_to_string(name).unwrap(), "{ not json");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_name_told_at_the_load_is_the_name_the_file_has_after_the_save() {
        let dir = dir("told");
        let ring = dir.join("ring.json");
        fs::write(&ring, r#"{"Radial":[null,3]}"#).unwrap();
        let unread = dir.join("unread.json");
        fs::create_dir(&unread).unwrap();
        for (path, which) in [(&ring, 2), (&unread, 0)] {
            let mut keep = None;
            let (config, error) = Config::load_from(path, &mut keep);
            assert!(config.recovered_from.is_none());
            let detail = told(keep.as_ref(), error.clone())[which].1.clone().expect("told");
            let name = match &error {
                Some(error) => detail.strip_suffix(&format!("; {error}")).expect("the read error"),
                None => detail.as_str(),
            };
            config.write_to(path, &mut keep).unwrap();
            assert!(Path::new(name).exists(), "{detail}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    fn newer_file() -> Value {
        let mut file = serde_json::to_value(Config::default()).unwrap();
        file["FutureSetting"] = serde_json::json!({ "Deep": [1, 2] });
        file["LowerButton"]["FutureField"] = serde_json::json!(true);
        file["LowerButton"]["Kind"] = serde_json::json!("FutureAction");
        file["Radial"][2]["FutureField"] = serde_json::json!("x");
        file["Radial"][2]["Kind"] = serde_json::json!("FutureAction");
        file
    }

    #[test]
    fn what_a_newer_build_wrote_survives_load_and_save() {
        let dir = dir("newer");
        let path = dir.join("settings.json");
        fs::write(&path, newer_file().to_string()).unwrap();
        let (config, _) = Config::load_from(&path, &mut None);
        assert!(config.recovered_from.is_none());
        assert_eq!(config.lower_button.kind, ActionKind::None);
        assert_eq!(config.radial[2].kind, ActionKind::None);
        config.write_to(&path, &mut None).unwrap();
        let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(written, newer_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_edit_without_a_change_keeps_the_unknown_action_and_a_change_drops_it() {
        let mut config: Config = serde_json::from_value(newer_file()).unwrap();
        let (button, sector) = (config.lower_button.clone(), config.radial[2].clone());
        config.lower_button.edit(&button.name, button.kind, &button.value);
        config.radial[2].edit(&sector.name, sector.kind, &sector.value);
        assert_eq!(serde_json::to_value(&config).unwrap(), newer_file());

        config.lower_button.edit("Other", ActionKind::None, "");
        config.radial[2].edit("Other", ActionKind::None, "");
        let written = serde_json::to_value(&config).unwrap();
        assert_eq!(written["LowerButton"]["Kind"], "None");
        assert_eq!(written["Radial"][2]["Kind"], "None");
        assert_eq!(written["LowerButton"]["FutureField"], true);
        assert_eq!(written["Radial"][2]["FutureField"], "x");
    }
}

#[cfg(test)]
mod config_random {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
        fn text(&mut self) -> String {
            const CHARS: &[char] =
                &['a', 'Z', '+', '"', '\\', '\n', '\r', '\t', '\0', '\u{1}', 'é', 'ї', '☃', '\u{2028}', '😀', ' ', '\u{feff}'];
            (0..self.below(7)).map(|_| CHARS[self.below(CHARS.len())]).collect()
        }
        fn kind(&mut self) -> ActionKind {
            [ActionKind::None, ActionKind::Keys, ActionKind::ScreenClip, ActionKind::RadialMenu, ActionKind::RightClick]
                [self.below(5)]
        }
        fn binding(&mut self) -> ButtonBinding {
            let (name, value) = (self.text(), self.text());
            ButtonBinding::new(&name, self.kind(), &value)
        }
    }

    fn random_config(rng: &mut Rng) -> Config {
        let radial = default_radial()
            .into_iter()
            .map(|d| {
                let b = rng.binding();
                RadialBinding::new(&d.position, &b.name, b.kind, &b.value)
            })
            .collect();
        Config {
            version: rng.next() as i32,
            auto_start_enabled: rng.below(2) == 0,
            language: rng.text(),
            system_title_bar: rng.below(2) == 0,
            pressure_preset: rng.next() as i32,
            pressure_custom: rng.below(2) == 0,
            lower_button: rng.binding(),
            upper_button: rng.binding(),
            lower_button_hold: rng.binding(),
            upper_button_hold: rng.binding(),
            hold_delay_ms: 100 + rng.below(1901) as u32,
            radial_center: rng.binding(),
            radial,
            ..Config::default()
        }
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sf-config-random-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn text_of(c: &Config) -> String {
        serde_json::to_string_pretty(c).unwrap()
    }

    #[test]
    fn a_saved_config_loads_the_same() {
        let dir = dir("roundtrip");
        let path = dir.join("settings.json");
        let mut rng = Rng(0x5EED_0005);
        for case in 0..400 {
            let config = random_config(&mut rng);
            let text = text_of(&config);
            config.write_to(&path, &mut None).unwrap();
            let (loaded, _) = Config::load_from(&path, &mut None);
            assert!(loaded.recovered_from.is_none(), "seed 5EED0005 case {case}: {text}");
            assert_eq!(text_of(&loaded), text, "seed 5EED0005 case {case}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mutated_file_loads_into_values_the_program_accepts() {
        const ATOMS: &[&str] = &[
            "0", "-1", "99", "4294967295", "9007199254740993", "1e308", "-0.0", "250.0", "\"7\"", "null", "[[[[]]]]",
            "{}", "[]", ",", "}", "{", "\"Radial\": [],", "\"HoldDelayMs\": 5,",
        ];
        let dir = dir("mutated");
        let path = dir.join("settings.json");
        let mut rng = Rng(0x5EED_0006);
        let (mut kept, mut set_aside) = (0, 0);
        for case in 0..1_500 {
            let mut t: Vec<char> = text_of(&random_config(&mut rng)).chars().collect();
            for _ in 0..1 + rng.below(3) {
                let at = rng.below(t.len() + 1);
                let end = (at + rng.below(40)).min(t.len());
                match rng.below(4) {
                    0 => t.truncate(at),
                    1 => {
                        let span = t[at..end].to_vec();
                        t.splice(at..at, span);
                    }
                    2 => {
                        t.drain(at..end);
                    }
                    _ => {
                        t.splice(at..end, ATOMS[rng.below(ATOMS.len())].chars());
                    }
                }
            }
            let text: String = t.into_iter().collect();
            fs::write(&path, &text).unwrap();
            let (c, _) = Config::load_from(&path, &mut None);
            assert!(c.radial.len() == 8 && (100..=2000).contains(&c.hold_delay_ms), "case {case}: {text}");
            let object = serde_json::from_slice::<Map<String, Value>>(json_file::text(text.as_bytes())).is_ok();
            assert_eq!(c.recovered_from.is_none(), object, "only what is no object is set aside, case {case}: {text}");
            match &c.recovered_from {
                Some(backup) => {
                    set_aside += 1;
                    assert_eq!(fs::read_to_string(backup).unwrap(), text, "case {case}");
                    let _ = fs::remove_file(backup);
                }
                None => kept += 1,
            }
        }
        println!("kept {kept} set aside {set_aside}");
        fs::write(&path, [0xFF, 0xFE, 0x00]).unwrap();
        assert!(Config::load_from(&path, &mut None).0.recovered_from.is_some());
        let _ = fs::remove_dir_all(dir);
    }

    /// Windows' File.ReadAllText, which the original used, drops a byte order mark.
    #[test]
    fn a_settings_file_with_a_byte_order_mark_is_read() {
        let dir = dir("bom");
        let path = dir.join("settings.json");
        fs::write(&path, format!("\u{feff}{}", text_of(&Config { language: "RU".into(), ..Config::default() }))).unwrap();
        let (c, _) = Config::load_from(&path, &mut None);
        let _ = fs::remove_dir_all(dir);
        assert!(c.recovered_from.is_none(), "a valid file with the mark was set aside: {:?}", c.recovered_from);
        assert_eq!(c.language, "RU");
    }
}
