// Linux addition, not in the original (which exits silently on a second launch): the
// running copy serves the standard `org.freedesktop.Application` interface on the session
// bus, and a second launch asks it to show its settings window instead of doing nothing.
use std::collections::HashMap;
use std::sync::{mpsc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sky_feather_base::log;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

use crate::{main_window, updater};

pub(crate) const BUS_NAME: &str = "org.skyfeather.SkyFeather";
pub(crate) const OBJECT_PATH: &str = "/org/skyfeather/SkyFeather";
const INTERFACE: &str = "org.freedesktop.Application";
/// The `platform_data` key that carries the launcher's Wayland activation token.
const ACTIVATION_TOKEN_KEY: &str = "activation-token";
/// The variable a launcher hands its activation token to the started program in.
const ACTIVATION_TOKEN_VAR: &str = "XDG_ACTIVATION_TOKEN";

struct Application;

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    /// Answered by the UI thread, once it has acted: a copy whose window cannot open must not say it did.
    /// Waiting holds a pool thread, not the bus: other calls are served meanwhile.
    async fn activate(&self, platform_data: HashMap<String, OwnedValue>) -> zbus::fdo::Result<()> {
        let token = activation_token(&platform_data);
        let (done, acted) = mpsc::channel();
        main_window::post(move |logic| {
            logic.activate(token);
            let _ = done.send(());
        });
        // A request the loop drops (the program is closing) drops `done` with it.
        blocking::unblock(move || acted.recv())
            .await
            .map_err(|_| zbus::fdo::Error::Failed("the window could not be asked to open".into()))
    }

    fn activate_action(&self, action_name: &str, _parameter: Vec<OwnedValue>, _platform_data: HashMap<String, OwnedValue>) {
        if action_name == "quit" {
            main_window::post(|logic| logic.close_application());
        } else {
            log::write("APP", &format!("Ignored application action: {action_name}"));
        }
    }
}

fn activation_token(platform_data: &HashMap<String, OwnedValue>) -> Option<String> {
    platform_data
        .get(ACTIVATION_TOKEN_KEY)
        .and_then(|value| <&str>::try_from(&**value).ok())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
}

/// The connection that serves the name. It lives until the process ends: dropping it earlier could cut
/// off the answer to the `quit` call that made the program close.
static SERVING: Mutex<Option<Connection>> = Mutex::new(None);

/// A connection that owns `name` and serves [`Application`], or `NameTaken` when another one owns it.
fn own_name(name: &str) -> zbus::Result<Connection> {
    // zbus's default flags let every further copy take the name from the running one, which is
    // never told so: the owner keeps it and a later request is refused.
    zbus::blocking::connection::Builder::session()?
        .name(name)?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(OBJECT_PATH, Application)?
        .build()
}

/// Owns the bus name and serves `Activate` until [`give_up_name`].
/// Called between `MainWindowLogic::new` and `start_input`. The updater takes "the name has an
/// owner" for "the new copy is up", so what can fail a start comes before it: the window, the
/// settings, the first read of the pens. A second copy must learn that it is one before it can act
/// on a press, so what acts (the virtual device, the readers, the tray) starts only after this; a
/// panic or a hang there is not rolled back by the updater.
/// Calls that arrive before the event loop runs wait in its queue (`main_window::post`). A second
/// launch that finds the single-instance lock held before the name is owned waits for the name in
/// [`activate_running`].
pub fn serve() -> Result<(), zbus::Error> {
    let connection = own_name(BUS_NAME)?;
    *SERVING.lock().unwrap_or_else(PoisonError::into_inner) = Some(connection);
    Ok(())
}

/// The first step of closing: from here a second launch does not take this copy for a running one.
/// Calling it again, or without `serve`, does nothing.
pub fn give_up_name() {
    // Cloned out, so that the lock is not held while the bus answers.
    let connection = SERVING.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(Err(err)) = connection.map(|connection| connection.release_name(BUS_NAME)) {
        log::write_err("APP", "The bus name could not be released", &err);
    }
}

/// Whether `serve` failed because another copy of the program owns the name.
pub fn is_name_taken(err: &zbus::Error) -> bool {
    matches!(err, zbus::Error::NameTaken)
}

/// How long a second launch waits for a copy that holds the lock but has not taken the name yet
/// (the same limit the updater gives a new copy to come up).
const NAME_WAIT: Duration = Duration::from_secs(20);

/// The limit on the running copy's answer: of a whole second start that waits for it, and of the
/// `Activate` call itself. Longer than [`NAME_WAIT`], so a copy that takes the name late can still answer.
pub const ANSWER_WAIT: Duration = Duration::from_secs(25);

/// Asks the running copy to show its settings window, handing over the launcher's
/// activation token so the compositor lets that window come to the front. A copy that holds
/// the lock but is still starting has no name yet: this waits for it (the bus's
/// `NameOwnerChanged` signal, not polling) for up to [`NAME_WAIT`].
///
/// `taken_over` is set once this process has become the running copy itself: nothing is called then
/// (it would be our own name). The gate is held through the call, so the caller, which sets it before
/// it takes the name, cannot slip in between the look and the call.
pub fn activate_running(taken_over: &Mutex<bool>) -> Result<(), String> {
    let mut platform_data: HashMap<&str, Value> = HashMap::new();
    if let Some(token) = std::env::var(ACTIVATION_TOKEN_VAR).ok().filter(|token| !token.is_empty()) {
        platform_data.insert(ACTIVATION_TOKEN_KEY, Value::from(token));
    }
    let connected = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.method_timeout(ANSWER_WAIT).build());
    let called = connected.map_err(|err| err.to_string()).and_then(|connection| {
        let owner = updater::watch_owner(&connection, true)?;
        updater::wait_owner(&connection, owner, true, Instant::now() + NAME_WAIT, "the running copy did not take the bus name")?;
        let taken_over = taken_over.lock().unwrap_or_else(PoisonError::into_inner);
        if *taken_over {
            return Ok(());
        }
        connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), "Activate", &(platform_data,))
            .map(drop)
            .map_err(|err| err.to_string())
    });
    if let Err(err) = &called {
        log::write_err("APP", "The running instance could not be asked to show its window", err);
    }
    called
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(pairs: &[(&str, Value<'static>)]) -> HashMap<String, OwnedValue> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), OwnedValue::try_from(value.clone()).unwrap()))
            .collect()
    }

    #[test]
    #[ignore = "needs a session bus"]
    fn a_second_copy_is_refused_and_the_first_keeps_the_name() {
        // zbus's own flags, as a copy older than `own_name` asks.
        let with_default_flags = |name: &str| {
            zbus::blocking::connection::Builder::session().and_then(|builder| builder.name(name)?.build())
        };
        let owner_of = |connection: &Connection, name: &str| {
            let bus = zbus::blocking::fdo::DBusProxy::new(connection).unwrap();
            bus.get_name_owner(name.try_into().unwrap()).unwrap()
        };
        // Throw-away names: the program's own may be in use.
        let name = format!("org.skyfeather.Test.p{}", std::process::id());
        let first = own_name(&name).unwrap();
        assert!(matches!(&own_name(&name), Err(err) if is_name_taken(err)));
        assert!(matches!(&with_default_flags(&name), Err(err) if is_name_taken(err)));
        assert_eq!(first.unique_name(), Some(&owner_of(&first, &name)));

        // An older copy allows a replacement: it is not asked for.
        let name = format!("{name}.older");
        let older = with_default_flags(&name).unwrap();
        assert!(matches!(&own_name(&name), Err(err) if is_name_taken(err)));
        assert_eq!(older.unique_name(), Some(&owner_of(&older, &name)));
    }

    #[test]
    fn activate_is_not_answered_with_success_when_the_window_was_not_asked() {
        // No event loop here: the request is dropped, as by a copy that is closing.
        assert!(zbus::block_on(Application.activate(HashMap::new())).is_err());
    }

    #[test]
    fn only_a_taken_name_means_another_copy_runs() {
        assert!(is_name_taken(&zbus::Error::NameTaken));
        assert!(!is_name_taken(&zbus::Error::Unsupported));
    }

    #[test]
    fn token_is_taken_from_platform_data() {
        let platform_data = data(&[(ACTIVATION_TOKEN_KEY, Value::from("kwin-1-2"))]);
        assert_eq!(activation_token(&platform_data).as_deref(), Some("kwin-1-2"));
    }

    #[test]
    fn missing_empty_or_foreign_token_is_none() {
        assert_eq!(activation_token(&data(&[])), None);
        assert_eq!(activation_token(&data(&[(ACTIVATION_TOKEN_KEY, Value::from(""))])), None);
        assert_eq!(activation_token(&data(&[(ACTIVATION_TOKEN_KEY, Value::from(7u32))])), None);
    }
}
