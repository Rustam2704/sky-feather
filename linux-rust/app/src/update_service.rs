// UpdateService.cs
use sky_feather_base::log;

/// How an update check ended, so the UI can say exactly what happened
/// instead of failing silently.
// NOT TRANSLATED: only `NotInstalled` is produced on Linux (no release channel exists
// yet); the other states are kept so the UI state machine is complete.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    NotInstalled,
    UpToDate,
    Available,
    Failed,
}

/// The release a check found (Velopack's `UpdateInfo`).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct UpdateCheck {
    pub state: UpdateState,
    pub version: Option<String>,
    pub info: Option<UpdateInfo>,
    pub error: Option<String>,
}

impl UpdateCheck {
    fn of(state: UpdateState) -> Self {
        Self { state, version: None, info: None, error: None }
    }

    /// The check could not complete (e.g. its worker panicked).
    pub fn failed(error: String) -> Self {
        Self { error: Some(error), ..Self::of(UpdateState::Failed) }
    }
}

/// Passed to the newly installed build when the updater restarts us,
/// so it knows the previous instance may still be releasing its single-instance
/// lock and should wait rather than exit immediately.
pub const POST_UPDATE_ARGUMENT: &str = "--post-update";

#[allow(dead_code)]
const REPOSITORY_URL: &str = "https://github.com/Rustam2704/sky-feather";

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Checks for a new release.
///
/// NOT TRANSLATED: the original delegates to Velopack and GitHub Releases. No Linux
/// release channel exists yet, so a copy is always "not a managed install": the
/// download / apply path is absent and this reports `UpdateState::NotInstalled`.
pub fn check() -> UpdateCheck {
    UpdateCheck::of(UpdateState::NotInstalled)
}

/// Downloads the update and hands control to the updater, which restarts the
/// app. `before_restart` runs once the download succeeded and the process is about
/// to be replaced. Returns an error message, or `None` when the restart was handed over.
///
/// NOT TRANSLATED: there is no updater on Linux yet, so this always fails.
pub fn download_and_restart(
    _info: &UpdateInfo,
    _progress: &dyn Fn(i32),
    _before_restart: Box<dyn FnOnce()>,
) -> Option<String> {
    let message = "not available on Linux yet".to_string();
    log::write("UPDATE", &format!("Update download or apply failed: {message}"));
    Some(message)
}
