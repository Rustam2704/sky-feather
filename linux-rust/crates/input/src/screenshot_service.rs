//! Translation of `ScreenshotService.cs`.

use crate::action_executor;
use sky_feather_base::ActionKind;
use std::process::Command;

/// Starts a screen capture without depending on any third-party tool. Uses
/// KDE's built-in `spectacle --region` (the counterpart of `ms-screenclip:`),
/// and falls back to the Win+Shift+Print shortcut if that cannot be started.
pub fn capture() {
    let mut spectacle = Command::new("spectacle");
    spectacle.arg("--region");
    // The fallback runs on the program's thread; a chord may be sent from any thread.
    action_executor::spawn_detached(spectacle, "spectacle", |_| {
        action_executor::execute(ActionKind::Keys, "WIN+SHIFT+PRINT", None);
    });
}
