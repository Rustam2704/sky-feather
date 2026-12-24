//! Whether the login session may be used: it is the active one and it is not locked. hidraw does
//! not pass through the compositor, so without this the pen would act behind the lock screen and,
//! after "switch user", in another user's session. logind owns both facts and announces changes.

use zbus::blocking::proxy::SignalIterator;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::resume_watch::logind_signals;

const SOURCE: &str = "SESSION";
const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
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

/// What logind says of the session `XDG_SESSION_ID` names: its object, its user, its `Type`,
/// whether it has a seat and whether it is closing.
struct Named {
    path: String,
    uid: u32,
    kind: String,
    seated: bool,
    closing: bool,
}

/// A session's `Type` that says a desktop runs in it.
fn is_desktop(kind: &str) -> bool {
    matches!(kind, "wayland" | "x11")
}

/// The session to watch and, for the log, how it was found.
#[derive(Debug, PartialEq, Eq)]
struct Watched {
    path: String,
    found_by: String,
}

/// The session to watch, in this order:
/// 1. the one `XDG_SESSION_ID` names, if it is ours, not closing, and a desktop (`Type` wayland or
///    x11): the program's own session, as KWin finds it;
/// 2. the user's `Display`, if THAT is a desktop: the program was started from a shell of a text or
///    remote login (an old terminal multiplexer) while the desktop runs in another session;
/// 3. the named session again, if it has a seat: a desktop started by hand on a text console keeps
///    the type `tty` (KWin up to 6.8 does not set it), and `Display` can then be an older text
///    login that is never in front;
/// 4. `Display`, whatever it is.
fn choose(
    variable: Option<&str>,
    own_uid: u32,
    look_up: impl FnOnce(&str) -> Result<Named, String>,
    display: impl FnOnce() -> Result<(String, String), String>,
) -> Result<Watched, String> {
    let (named, unused) = match variable {
        None => (None, "XDG_SESSION_ID is not set".to_string()),
        Some("") => (None, "XDG_SESSION_ID is empty".to_string()),
        Some(id) => match look_up(id) {
            Ok(named) if named.uid != own_uid => (None, format!("XDG_SESSION_ID={id} is a session of user {}", named.uid)),
            Ok(named) if named.closing => (None, format!("XDG_SESSION_ID={id} is a session that is closing")),
            Ok(named) if is_desktop(&named.kind) => {
                return Ok(Watched { path: named.path, found_by: format!("XDG_SESSION_ID={id}") });
            }
            Ok(named) => {
                let unused = format!("XDG_SESSION_ID={id} is a {} session", named.kind);
                (Some((id, named)), unused)
            }
            Err(reason) => (None, format!("XDG_SESSION_ID={id} names no session: {reason}")),
        },
    };
    let shown = display();
    let by_display = |path: String| Watched { path, found_by: format!("the user's display session, because {unused}") };
    match (shown, named) {
        (Ok((path, kind)), _) if is_desktop(&kind) => Ok(by_display(path)),
        (_, Some((id, named))) if named.seated => {
            Ok(Watched { path: named.path, found_by: format!("XDG_SESSION_ID={id}, a {} session on a seat", named.kind) })
        }
        (Ok((path, _)), _) => Ok(by_display(path)),
        (Err(reason), _) => Err(format!("{unused}; {reason}")),
    }
}

/// Tells the session's state until it cannot be followed any more; returns why.
fn follow(tell: &mut impl FnMut(Result<bool, String>)) -> String {
    let (session, _signals, changes) = match subscribe() {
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

/// The watched session for calls, the connection that brings its signals, and those signals.
type Subscribed = (Proxy<'static>, Connection, SignalIterator<'static>);

fn subscribe() -> Result<Subscribed, String> {
    let system_bus = || Connection::system().map_err(|e| format!("system bus: {e}"));
    // Calls have a connection of their own, without a subscription. A subscription's queue is
    // bounded and only this thread empties it; one reader takes signals and answers from the
    // socket, so while the queue is full an answer behind it is never read. Any local user can
    // send us signals. A connection without a subscription queues none.
    let calls = system_bus()?;
    let variable = std::env::var("XDG_SESSION_ID").ok();
    // SAFETY: getuid takes no arguments, touches no memory of ours and cannot fail.
    let own_uid = unsafe { libc::getuid() };
    let watched = choose(variable.as_deref(), own_uid, |id| named_session(&calls, id), || display_session(&calls))?;
    sky_feather_base::log::write(SOURCE, &format!("The session {} is watched: {}", watched.path, watched.found_by));
    let session = Proxy::new(&calls, LOGIND, watched.path.clone(), PROPERTIES).map_err(|e| format!("session proxy: {e}"))?;
    let signals = system_bus()?;
    // Subscribed before the first read, so a change in between is not lost.
    let changes = logind_signals(&signals, watched.path, PROPERTIES, "PropertiesChanged")?;
    Ok((session, signals, changes))
}

/// The session logind knows by `id`.
fn named_session(connection: &Connection, id: &str) -> Result<Named, String> {
    let manager = Proxy::new(connection, LOGIND, MANAGER_PATH, MANAGER).map_err(|e| format!("manager proxy: {e}"))?;
    let path: OwnedObjectPath = manager.call("GetSession", &(id,)).map_err(|e| format!("GetSession: {e}"))?;
    let session = Proxy::new(connection, LOGIND, path.as_str(), PROPERTIES).map_err(|e| format!("session proxy: {e}"))?;
    let user = get(&session, SESSION, "User")?;
    let (uid, _) = <(u32, ObjectPath<'_>)>::try_from(Value::from(user)).map_err(|e| format!("User: {e}"))?;
    let text = |name: &str| String::try_from(get(&session, SESSION, name)?).map_err(|e| format!("{name}: {e}"));
    let (seat, _) = <(String, ObjectPath<'_>)>::try_from(Value::from(get(&session, SESSION, "Seat")?))
        .map_err(|e| format!("Seat: {e}"))?;
    Ok(Named {
        path: path.as_str().to_string(),
        uid,
        kind: text("Type")?,
        seated: !seat.is_empty(),
        closing: text("State")? == "closing",
    })
}

/// The object path of the user's display session and its `Type`.
fn display_session(connection: &Connection) -> Result<(String, String), String> {
    let user = Proxy::new(connection, LOGIND, USER_PATH, PROPERTIES).map_err(|e| format!("user proxy: {e}"))?;
    let display = get(&user, USER, "Display")?;
    let (id, path) = <(String, ObjectPath<'_>)>::try_from(Value::from(display)).map_err(|e| format!("Display: {e}"))?;
    if id.is_empty() || path.as_str() == "/" {
        return Err("the user has no graphical session".into());
    }
    let session = Proxy::new(connection, LOGIND, path.as_str(), PROPERTIES).map_err(|e| format!("session proxy: {e}"))?;
    let kind = String::try_from(get(&session, SESSION, "Type")?).map_err(|e| format!("Type: {e}"))?;
    Ok((path.as_str().to_string(), kind))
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

    fn named(uid: u32) -> Result<Named, String> {
        Ok(Named { path: "/own".into(), uid, kind: "wayland".into(), seated: true, closing: false })
    }

    /// One of our own sessions that is no desktop by its type.
    fn text_login(seated: bool) -> impl FnOnce(&str) -> Result<Named, String> {
        move |_| Ok(Named { path: "/own".into(), uid: 1000, kind: "tty".into(), seated, closing: false })
    }

    fn display() -> Result<(String, String), String> {
        Ok(("/display".into(), "wayland".into()))
    }

    fn text_display() -> Result<(String, String), String> {
        Ok(("/display".into(), "tty".into()))
    }

    #[test]
    fn the_variables_own_session_is_watched_and_display_is_not_asked() {
        let watched = choose(Some("2"), 1000, |id| {
            assert_eq!(id, "2");
            named(1000)
        }, || panic!("Display asked"));
        assert_eq!(watched, Ok(Watched { path: "/own".into(), found_by: "XDG_SESSION_ID=2".into() }));
    }

    #[test]
    fn a_missing_variable_means_the_display_session() {
        let watched = choose(None, 1000, |_| panic!("looked up"), display);
        assert!(watched.is_ok_and(|w| w.path == "/display" && w.found_by.contains("not set")));
    }

    #[test]
    fn an_empty_variable_means_the_display_session() {
        let watched = choose(Some(""), 1000, |_| panic!("looked up"), display);
        assert!(watched.is_ok_and(|w| w.path == "/display" && w.found_by.contains("empty")));
    }

    #[test]
    fn an_unknown_session_means_the_display_session() {
        let watched = choose(Some("9"), 1000, |_| Err("no such session".into()), display);
        assert!(watched.is_ok_and(|w| w.path == "/display" && w.found_by.contains("no such session")));
    }

    #[test]
    fn another_users_session_means_the_display_session() {
        let watched = choose(Some("3"), 1000, |_| named(1001), display);
        assert!(watched.is_ok_and(|w| w.path == "/display" && w.found_by.contains("user 1001")));
    }

    #[test]
    fn started_from_a_text_login_beside_a_desktop_the_desktop_is_watched() {
        let watched = choose(Some("4"), 1000, text_login(true), display);
        assert!(watched.is_ok_and(|w| w.path == "/display" && w.found_by.contains("a tty session")));
    }

    #[test]
    fn a_desktop_started_by_hand_on_a_text_console_is_watched_not_the_older_text_login() {
        let watched = choose(Some("4"), 1000, text_login(true), text_display);
        assert!(watched.is_ok_and(|w| w.path == "/own" && w.found_by.contains("on a seat")));
    }

    #[test]
    fn a_remote_login_without_a_seat_means_the_display_session() {
        let watched = choose(Some("4"), 1000, text_login(false), text_display);
        assert!(watched.is_ok_and(|w| w.path == "/display"));
    }

    #[test]
    fn a_closing_session_means_the_display_session() {
        let closing = |_: &str| Ok(Named { path: "/own".into(), uid: 1000, kind: "wayland".into(), seated: true, closing: true });
        let watched = choose(Some("2"), 1000, closing, text_display);
        assert!(watched.is_ok_and(|w| w.path == "/display" && w.found_by.contains("closing")));
    }

    #[test]
    fn a_text_login_of_ours_is_watched_when_there_is_no_display_session() {
        let watched = choose(Some("4"), 1000, text_login(true), || Err("no graphical session".into()));
        assert!(watched.is_ok_and(|w| w.path == "/own"));
    }

    #[test]
    fn without_any_session_the_error_gives_both_reasons() {
        let watched = choose(Some("9"), 1000, |_| Err("no such session".into()), || Err("no graphical session".into()));
        assert!(watched.is_err_and(|e| e.contains("no such session") && e.contains("no graphical session")));
    }
}
