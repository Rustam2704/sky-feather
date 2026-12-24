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
/// as the returned handle; dropping it removes the icon from the tray. Call it only while a
/// StatusNotifier watcher runs (`follow_watcher`): Slint registers the icon later, once, and
/// without a watcher it only prints that it failed.
pub fn create() -> Option<AppTray> {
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

/// Follows for the whole run whether the StatusNotifier watcher has an owner — the one truth about
/// a tray host, which may start after this application, restart or leave. `changed` is called on a
/// thread of its own: once with the state now (asked after subscribing, so no change is missed),
/// then on every `NameOwnerChanged` of the watcher. KDE's watcher never announces a host
/// (`StatusNotifierHostRegistered`), so the name's owner is the event.
/// When the watch cannot start, `changed` is never called.
pub fn follow_watcher(changed: impl Fn(bool) + Send + 'static) {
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
    let spawned = std::thread::Builder::new().name("SkyFeather.TrayWatch".to_string()).spawn(move || {
        changed(has_owner(&connection));
        for signal in signals {
            let owner = signal.ok().and_then(|signal| signal.body().deserialize::<(String, String, String)>().ok());
            if let Some(there) = owner.and_then(|(name, _, new_owner)| watcher_state(&name, &new_owner)) {
                changed(there);
            }
        }
        // Without the bus there is no tray either.
        log::write("TRAY", "The session bus ended: the tray host is no longer watched");
        changed(false);
    });
    if let Err(err) = spawned {
        log::write_err("TRAY", "Cannot watch for a tray host", &err);
    }
}

/// What a `NameOwnerChanged` says about the watcher: `None` when it is about another name.
fn watcher_state(name: &str, new_owner: &str) -> Option<bool> {
    (name == WATCHER).then_some(!new_owner.is_empty())
}

fn has_owner(connection: &Connection) -> bool {
    connection
        .call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "NameHasOwner", &(WATCHER,))
        .and_then(|reply| reply.body().deserialize::<bool>())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaving_watcher_is_reported_as_well_as_a_coming_one() {
        assert_eq!(watcher_state(WATCHER, ":1.7"), Some(true));
        assert_eq!(watcher_state(WATCHER, ""), Some(false));
        assert_eq!(watcher_state("org.example.Other", ":1.7"), None);
    }
}
