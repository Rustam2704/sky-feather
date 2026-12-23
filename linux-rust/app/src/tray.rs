// The NotifyIcon of MainWindow.xaml.cs: a StatusNotifierItem built from the Slint
// `SystemTrayIcon` element (see ui/tray.slint).
use sky_feather_base::localization::t;
use sky_feather_base::log;
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};

use crate::main_window;
use crate::AppTray;

/// The bus name of the StatusNotifier watcher that the tray icon registers with.
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// Creates the tray icon with its "Settings" / "Exit" menu. The icon lives as long
/// as the returned handle; dropping it removes the icon from the tray. `None` without a
/// StatusNotifier watcher: the element is created then too, but its icon never appears (Slint
/// registers it later, once, and only prints that it failed).
pub fn create() -> Option<AppTray> {
    if !Connection::session().is_ok_and(|connection| has_owner(&connection)) {
        return None;
    }
    let tray = match AppTray::new() {
        Ok(tray) => tray,
        Err(err) => {
            log::write_err("TRAY", "Tray icon creation failed", &err);
            return None;
        }
    };
    localize(&tray);
    // Dispatcher.BeginInvoke(...): the actions are queued onto the UI loop and run
    // after the tray callback has returned, because CloseApplication drops the tray itself.
    tray.on_settings_clicked(|| main_window::post(|logic| logic.show_settings()));
    tray.on_exit_clicked(|| main_window::post(|logic| logic.close_application()));
    Some(tray)
}

/// The menu texts in the current language.
pub fn localize(tray: &AppTray) {
    tray.set_settings_text(t("Settings").into());
    tray.set_exit_text(t("ExitApp").into());
}

/// Calls `appeared` once, on the session bus's `NameOwnerChanged` that gives the
/// StatusNotifier watcher an owner — a tray host that starts after this application
/// (autostart before the panel). With `check_now` it is also called at once when the
/// watcher already has an owner (checked after subscribing, so no appearance is missed).
pub fn wait_for_watcher(check_now: bool, appeared: impl FnOnce() + Send + 'static) {
    let subscribed = Connection::session().map_err(|err| err.to_string()).and_then(|connection| {
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|builder| builder.path("/org/freedesktop/DBus"))
            .and_then(|builder| builder.interface("org.freedesktop.DBus"))
            .and_then(|builder| builder.member("NameOwnerChanged"))
            .and_then(|builder| builder.arg(0, WATCHER))
            .map_err(|err| err.to_string())?
            .build();
        let signals = MessageIterator::for_match_rule(rule, &connection, Some(8)).map_err(|err| err.to_string())?;
        Ok((connection, signals))
    });
    let (connection, signals) = match subscribed {
        Ok(subscribed) => subscribed,
        Err(err) => {
            log::write_err("TRAY", "Cannot watch for a tray host", &err);
            return;
        }
    };
    if check_now && has_owner(&connection) {
        appeared();
        return;
    }
    let spawned = std::thread::Builder::new().name("SkyFeather.TrayWatch".to_string()).spawn(move || {
        let _connection = connection;
        for signal in signals {
            let owner = signal.ok().and_then(|signal| signal.body().deserialize::<(String, String, String)>().ok());
            if owner.is_some_and(|(name, _, new_owner)| name == WATCHER && !new_owner.is_empty()) {
                appeared();
                return;
            }
        }
    });
    if let Err(err) = spawned {
        log::write_err("TRAY", "Cannot watch for a tray host", &err);
    }
}

fn has_owner(connection: &Connection) -> bool {
    connection
        .call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "NameHasOwner", &(WATCHER,))
        .and_then(|reply| reply.body().deserialize::<bool>())
        .unwrap_or(false)
}
