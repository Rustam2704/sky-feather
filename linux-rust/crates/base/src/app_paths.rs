//! Translation of `AppPaths.cs`: every on-disk location the app uses, in one
//! place. `%LOCALAPPDATA%\SkyFeather` becomes `$XDG_DATA_HOME/SkyFeather`
//! (`~/.local/share/SkyFeather`).

use std::ffi::OsString;
use std::path::PathBuf;

/// An absolute folder here replaces the log folder. Set by `linux-rust/.cargo/config.toml` for every
/// process cargo starts (tests, `cargo run`), so they do not write into the installed app's log; the
/// installed app is started without cargo's environment and keeps `<root>/logs`.
pub const LOG_DIR_VARIABLE: &str = "SKY_FEATHER_LOG_DIR";

pub fn root() -> PathBuf { root_with(&|name| std::env::var_os(name)) }

fn root_with(env: &dyn Fn(&str) -> Option<OsString>) -> PathBuf {
    let data = env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_with(env).join(".local/share"));
    data.join("SkyFeather")
}

pub fn home() -> PathBuf { home_with(&|name| std::env::var_os(name)) }

fn home_with(env: &dyn Fn(&str) -> Option<OsString>) -> PathBuf {
    PathBuf::from(env("HOME").unwrap_or_else(|| "/".into()))
}

pub fn settings() -> PathBuf { root().join("settings.json") }
pub fn log_directory() -> PathBuf { log_directory_with(&|name| std::env::var_os(name)) }

fn log_directory_with(env: &dyn Fn(&str) -> Option<OsString>) -> PathBuf {
    env(LOG_DIR_VARIABLE)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| root_with(env).join("logs"))
}
pub fn pens_directory() -> PathBuf { root().join("pens") }

/// Profiles added by the user. Lives outside the installation folder so an
/// update cannot lose them; they win over shipped ones with the same keyword.
pub fn user_profiles_directory() -> PathBuf { root().join("Profiles") }

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| OsString::from(value))
    }

    #[test]
    fn log_dir_variable_moves_the_log_folder() {
        let env = env_of(&[(LOG_DIR_VARIABLE, "/tmp/sf-test-logs"), ("HOME", "/home/u")]);
        assert_eq!(log_directory_with(&env), PathBuf::from("/tmp/sf-test-logs"));
    }

    #[test]
    fn without_the_variable_the_log_stays_under_the_data_folder() {
        assert_eq!(log_directory_with(&env_of(&[("HOME", "/home/u")])), PathBuf::from("/home/u/.local/share/SkyFeather/logs"));
        let xdg = env_of(&[("HOME", "/home/u"), ("XDG_DATA_HOME", "/data")]);
        assert_eq!(log_directory_with(&xdg), PathBuf::from("/data/SkyFeather/logs"));
    }

    #[test]
    fn a_relative_log_dir_is_ignored() {
        let env = env_of(&[(LOG_DIR_VARIABLE, "target/logs"), ("HOME", "/home/u")]);
        assert_eq!(log_directory_with(&env), PathBuf::from("/home/u/.local/share/SkyFeather/logs"));
    }

    /// Under cargo, `.cargo/config.toml` points the log away from the owner's real log.
    #[test]
    fn cargo_started_tests_do_not_log_into_the_installed_apps_log() {
        let installed = root().join("logs");
        assert_ne!(log_directory(), installed, "{LOG_DIR_VARIABLE} is not set: run cargo from linux-rust/");
    }
}
