//! The settings window's side of the shared update engine.
use std::ffi::OsString;
use std::path::Path;

use rustam_build::Build;
use rustam_update::command;
use rustam_update::feed::{self, Check, Trouble, Why};
use rustam_update::layout::{self, Dirs};
use rustam_update::net::Net;

use crate::updater;

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    NotInstalled,
    UpToDate,
    /// A developer build with nothing newer published: its version and the release it is ahead of.
    Ahead { version: String, release: String },
    /// `failed`: this version was tried here, did not start and was taken back.
    Available { version: String, failed: bool },
    NoBuild(String),
    /// The feed address answered 404: the latest release carries no update list for this platform.
    NoLinuxRelease,
    Failed(String),
}

impl UpdateCheck {
    pub fn failed(error: String) -> Self { Self::Failed(error) }
}

/// The new build waits for the previous instance's single-instance lock.
pub const POST_UPDATE_ARGUMENT: &str = "--post-update";

pub fn current_version() -> &'static str { env!("CARGO_PKG_VERSION") }

pub fn check() -> UpdateCheck {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return UpdateCheck::Failed(error.to_string()),
    };
    check_with(&|name| std::env::var_os(name), &exe)
}

fn check_with(env: &dyn Fn(&str) -> Option<OsString>, exe: &Path) -> UpdateCheck {
    let dirs = match Dirs::from_env(&updater::APP, env) {
        Ok(dirs) => dirs,
        Err(error) => return UpdateCheck::Failed(error.to_string()),
    };
    if command::updates_itself(&updater::APP, &layout::origin(&dirs, exe)).is_err() {
        return UpdateCheck::NotInstalled;
    }

    let net = Net::new(&updater::APP.user_agent(&updater::own()));
    answer(feed::check(&net, &feed::address(&updater::APP, env), &updater::APP.keys(), &updater::own(), feed::platform()), &dirs)
}

/// What the window is told of what the feed said, against what this install remembers.
pub(crate) fn answer(found: Check, dirs: &Dirs) -> UpdateCheck {
    match found {
        Check::UpToDate { published } => newest(&updater::own(), published.as_deref()),
        Check::Available(release) => {
            // The engine keeps the record of a release it took back, so that it is not offered as a fresh one.
            let failed = layout::failed(dirs).is_some_and(|record| record.release && record.version == release.version);
            UpdateCheck::Available { version: release.version, failed }
        }
        Check::NoBuildForThisPlatform { version } => UpdateCheck::NoBuild(version),
        Check::Failed(why) => failure(why, &updater::APP),
    }
}

/// A feed that answers 404 means the latest release has no update list yet; every other failure is reported as is.
fn failure(why: Why, app: &rustam_update::app::App) -> UpdateCheck {
    match why {
        Why::Transport(Trouble::Refused(404)) => UpdateCheck::NoLinuxRelease,
        other => UpdateCheck::Failed(other.text(app)),
    }
}

/// Nothing newer is published: a developer build says it is ahead of the release, a release that it is current.
fn newest(own: &Build, published: Option<&str>) -> UpdateCheck {
    match published {
        Some(release) if !own.release => UpdateCheck::Ahead { version: own.version.clone(), release: release.to_owned() },
        _ => UpdateCheck::UpToDate,
    }
}

pub fn previous() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    previous_with(&|name| std::env::var_os(name), &exe)
}

pub(crate) fn previous_with(env: &dyn Fn(&str) -> Option<OsString>, exe: &Path) -> Option<String> {
    let dirs = Dirs::from_env(&updater::APP, env).ok()?;
    let origin = layout::origin(&dirs, exe);
    if command::updates_itself(&updater::APP, &origin).is_err() {
        return None;
    }
    let id = layout::previous(&dirs)?;
    // An install beside a running copy makes that copy's build the "previous" one: going there would undo the install.
    if matches!(&origin, layout::Origin::Managed { id: runs, .. } if *runs == id) {
        return None;
    }
    layout::build_of(&dirs, &id).map(|build| build.version)
}

pub fn start_update() -> Result<(), String> { updater::start_detached(&["update"]) }

pub fn start_back() -> Result<(), String> { updater::start_detached(&["update", "--back"]) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_developer_build_says_it_is_ahead_of_the_release() {
        let build = |release| Build { version: "0.1.6".into(), release, commit: None, commit_time: None, dirty: false };
        assert_eq!(newest(&build(false), Some("0.1.5")), UpdateCheck::Ahead { version: "0.1.6".into(), release: "0.1.5".into() });
        assert_eq!(newest(&build(true), Some("0.1.5")), UpdateCheck::UpToDate);
        assert_eq!(newest(&build(false), None), UpdateCheck::UpToDate);
    }

    #[test]
    fn a_missing_feed_is_no_linux_release_and_other_failures_stay_failures() {
        assert_eq!(failure(Why::Transport(Trouble::Refused(404)), &updater::APP), UpdateCheck::NoLinuxRelease);
        assert_eq!(failure(Why::Transport(Trouble::Refused(500)), &updater::APP), UpdateCheck::Failed("GitHub answered 500".into()));
        assert_eq!(failure(Why::Transport(Trouble::Slow), &updater::APP), UpdateCheck::Failed(Trouble::Slow.text()));
    }

    #[test]
    fn outside_copy_does_not_fetch() {
        let exe = std::env::current_exe().unwrap();
        let env = |name: &str| {
            match name {
                "XDG_DATA_HOME" => Some(OsString::from("/nonexistent/sky-feather-update-test/data")),
                "XDG_BIN_HOME" => Some(OsString::from("/nonexistent/sky-feather-update-test/bin")),
                _ => std::env::var_os(name),
            }
        };
        assert_eq!(check_with(&env, &exe), UpdateCheck::NotInstalled);
    }
}
