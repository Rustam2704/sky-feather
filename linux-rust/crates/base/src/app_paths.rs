//! Translation of `AppPaths.cs`: every on-disk location the app uses, in one
//! place. `%LOCALAPPDATA%\SkyFeather` becomes `$XDG_DATA_HOME/SkyFeather`
//! (`~/.local/share/SkyFeather`).

use std::path::PathBuf;

pub fn root() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/share"));
    data.join("SkyFeather")
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
}

pub fn settings() -> PathBuf { root().join("settings.json") }
pub fn log_directory() -> PathBuf { root().join("logs") }
pub fn pens_directory() -> PathBuf { root().join("pens") }

/// Per-model pen profiles shipped next to the executable; loaded from disk at
/// runtime, so adding or tuning a stylus is a JSON edit — no rebuild.
pub fn profiles_directory() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("Profiles")))
        .unwrap_or_else(|| PathBuf::from("Profiles"))
}

/// Profiles added by the user. Lives outside the installation folder so an
/// update cannot lose them; they win over shipped ones with the same keyword.
pub fn user_profiles_directory() -> PathBuf { root().join("Profiles") }
