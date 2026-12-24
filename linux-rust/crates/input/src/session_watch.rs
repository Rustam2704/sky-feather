//! Whether the login session may be used: it is the active one and it is not locked. hidraw does
//! not pass through the compositor, so without this the pen would act behind the lock screen and,
//! after "switch user", in another user's session. logind owns both facts and announces changes.

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use crate::resume_watch::logind_signals;

const SOURCE: &str = "SESSION";
const USER_PATH: &str = "/org/freedesktop/login1/user/self";
const USER: &str = "org.freedesktop.login1.User";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

fn usable(active: bool, locked: bool) -> bool {
    active && !locked
}

/// What was last reported, so a change is reported once and a failure logged once.
#[derive(Default)]
struct Reported {
    usable: Option<bool>,
    failure_logged: bool,
}

impl Reported {
    /// The value to report, if it differs from the last one, and the line to log. An answer that
    /// cannot be had counts as usable: a pen that works is better than one that silently does not.
    fn next(&mut self, answer: Result<bool, String>) -> (Option<bool>, Option<String>) {
        let (now, line) = match answer {
            Ok(now) => (now, None),
            Err(reason) => {
                let line = (!std::mem::replace(&mut self.failure_logged, true)).then(|| {
                    format!("The pen will work also behind a lock screen because the session's state cannot be read: {reason}")
                });
                (true, line)
            }
        };
        (self.usable.replace(now).is_none_or(|before| before != now).then_some(now), line)
    }
}

/// Calls `on_change` on a thread of its own with whether the session is usable, first as it is
/// now and then at every change. Everything, connecting included, happens on that thread, so a
/// silent logind holds up nothing.
pub fn watch(on_change: impl Fn(bool) + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("session-watch".into())
        .spawn(move || {
            let mut reported = Reported::default();
            let mut tell = |answer: Result<bool, String>| {
                let (change, line) = reported.next(answer);
                if let Some(line) = line {
                    sky_feather_base::log::write(SOURCE, &line);
                }
                if let Some(usable) = change {
                    on_change(usable);
                }
            };
            let reason = follow(&mut tell);
            tell(Err(reason));
        })
        .map(|_| ())
}

/// Tells the session's state until it cannot be followed any more; returns why.
fn follow(tell: &mut impl FnMut(Result<bool, String>)) -> String {
    let subscribed = Connection::system().map_err(|e| format!("system bus: {e}")).and_then(|connection| {
        let path = display_session(&connection)?;
        // Subscribed before the first read, so a change in between is not lost.
        logind_signals(&connection, path, PROPERTIES, "PropertiesChanged")
    });
    let (session, changes) = match subscribed {
        Ok(subscribed) => subscribed,
        Err(reason) => return reason,
    };
    tell(read(&session));
    for _ in changes {
        // The properties are the one source of truth; what the signal carries is not merged.
        tell(read(&session));
    }
    sky_feather_base::log::write(SOURCE, "session watcher ended");
    "the signal stream ended".into()
}

/// The object path of the user's graphical session.
fn display_session(connection: &Connection) -> Result<String, String> {
    let user = Proxy::new(connection, "org.freedesktop.login1", USER_PATH, PROPERTIES).map_err(|e| format!("user proxy: {e}"))?;
    let display = get(&user, USER, "Display")?;
    let (id, path) = <(String, ObjectPath<'_>)>::try_from(Value::from(display)).map_err(|e| format!("Display: {e}"))?;
    if id.is_empty() || path.as_str() == "/" {
        return Err("the user has no graphical session".into());
    }
    Ok(path.as_str().to_string())
}

/// A plain `Properties.Get`: never a proxy's cached value.
fn get(properties: &Proxy<'_>, interface: &str, name: &str) -> Result<OwnedValue, String> {
    properties.call("Get", &(interface, name)).map_err(|e| format!("{name}: {e}"))
}

fn read(session: &Proxy<'_>) -> Result<bool, String> {
    let flag = |name: &str| bool::try_from(get(session, SESSION, name)?).map_err(|e| format!("{name}: {e}"));
    Ok(usable(flag("Active")?, flag("LockedHint")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_only_when_active_and_not_locked() {
        assert!(usable(true, false));
        assert!(!usable(true, true));
        assert!(!usable(false, false));
        assert!(!usable(false, true));
    }

    #[test]
    fn the_first_value_is_reported_and_repeats_are_not() {
        let mut reported = Reported::default();
        assert_eq!(reported.next(Ok(true)), (Some(true), None));
        assert_eq!(reported.next(Ok(true)), (None, None));
        assert_eq!(reported.next(Ok(false)), (Some(false), None));
        assert_eq!(reported.next(Ok(false)), (None, None));
    }

    #[test]
    fn an_error_means_usable_and_is_logged_once() {
        let mut reported = Reported::default();
        assert_eq!(reported.next(Ok(false)), (Some(false), None));
        let (change, line) = reported.next(Err("gone".into()));
        assert_eq!(change, Some(true));
        assert!(line.is_some_and(|line| line.contains("gone")));
        assert_eq!(reported.next(Err("gone".into())), (None, None));
    }
}
