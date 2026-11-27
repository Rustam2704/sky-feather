// The NotifyIcon of MainWindow.xaml.cs: a StatusNotifierItem built from the Slint
// `SystemTrayIcon` element (see ui/tray.slint).
use sky_feather_base::log;

use crate::main_window;
use crate::AppTray;

/// Creates the tray icon with its "Settings" / "Exit" menu. The icon lives as long
/// as the returned handle; dropping it removes the icon from the tray.
pub fn create() -> Option<AppTray> {
    let tray = match AppTray::new() {
        Ok(tray) => tray,
        Err(err) => {
            log::write_err("TRAY", "Tray icon creation failed", &err);
            return None;
        }
    };
    // Dispatcher.BeginInvoke(...): the actions are queued onto the UI loop and run
    // after the tray callback has returned, because CloseApplication drops the tray itself.
    tray.on_settings_clicked(|| main_window::post(|logic| logic.show_settings()));
    tray.on_exit_clicked(|| main_window::post(|logic| logic.close_application()));
    Some(tray)
}
