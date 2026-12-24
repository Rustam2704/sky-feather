//! The session watch against a stand-in logind on a private bus. One test in this file: it sets
//! environment variables, which needs a process of its own.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Message, Type};
use zbus::zvariant::{ObjectPath, Structure, Value};

const LOGIND: &str = "org.freedesktop.login1";
const USER: &str = "org.freedesktop.login1.User";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OWN: &str = "/org/freedesktop/login1/session/own";
const OTHER: &str = "/org/freedesktop/login1/session/other";
/// More than zbus queues for one subscription (64).
const BURST: usize = 200;

/// A `dbus-daemon` of the test's own, killed on drop.
struct Bus(Child);

impl Bus {
    fn start() -> (Self, String) {
        let child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("this test needs the program `dbus-daemon`");
        let mut bus = Bus(child);
        let mut address = String::new();
        let stdout = bus.0.stdout.as_mut().expect("piped stdout");
        BufReader::new(stdout).read_line(&mut address).expect("the bus address");
        (bus, address.trim().to_string())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct State {
    active: AtomicBool,
    locked: AtomicBool,
}

fn changed(connection: &Connection) {
    let body = (SESSION, HashMap::<&str, Value<'_>>::new(), Vec::<String>::new());
    connection.emit_signal(None::<&str>, OWN, PROPERTIES, "PropertiesChanged", &body).expect("signal");
}

/// Answers one call made to the stand-in logind.
fn answer(connection: &Connection, message: &Message, state: &State, burst_sent: &mut bool) -> zbus::Result<()> {
    let header = message.header();
    let member = header.member().map(|m| m.as_str().to_string()).unwrap_or_default();
    let path = header.path().map(|p| p.as_str().to_string()).unwrap_or_default();
    let object = |path: &'static str| ObjectPath::from_static_str_unchecked(path);
    // SAFETY: getuid takes no arguments, touches no memory of ours and cannot fail.
    let uid = unsafe { libc::getuid() };
    let value = match member.as_str() {
        "GetSession" if message.body().deserialize::<String>()? == "own" => {
            return connection.reply(&header, &object(OWN));
        }
        "Get" => {
            let (interface, name) = message.body().deserialize::<(String, String)>()?;
            match (path.as_str(), interface.as_str(), name.as_str()) {
                (_, USER, "Display") => Some(Value::from(Structure::from(("other", object(OTHER))))),
                (OWN, SESSION, "User") => {
                    let user = object("/org/freedesktop/login1/user/own");
                    Some(Value::from(Structure::from((uid, user))))
                }
                (OWN, SESSION, "Type") => Some(Value::from("wayland")),
                (OWN, SESSION, "State") => Some(Value::from("active")),
                (OWN, SESSION, "Seat") => {
                    let seat = object("/org/freedesktop/login1/seat/seat0");
                    Some(Value::from(Structure::from(("seat0", seat))))
                }
                (OTHER, SESSION, "Type") => Some(Value::from("tty")),
                (OWN, SESSION, "Active") => {
                    // The burst stands on the socket before the answer: one sender, so the bus
                    // keeps the order.
                    if !std::mem::replace(burst_sent, true) {
                        (0..BURST).for_each(|_| changed(connection));
                    }
                    Some(Value::from(state.active.load(Ordering::SeqCst)))
                }
                (OWN, SESSION, "LockedHint") => Some(Value::from(state.locked.load(Ordering::SeqCst))),
                (OTHER, SESSION, "Active" | "LockedHint") => Some(Value::from(false)),
                _ => None,
            }
        }
        _ => None,
    };
    match value {
        Some(value) => connection.reply(&header, &value),
        None => connection.reply_error(&header, "org.freedesktop.DBus.Error.Failed", &("no such thing",)),
    }
}

/// Takes logind's name on the bus at `address` and answers on a thread of its own.
fn stand_in_logind(address: &str, state: Arc<State>) -> Connection {
    let connection = Builder::address(address).expect("address").build().expect("the private bus");
    // Before the name is taken: a call that arrives without a receiver is lost.
    let messages = MessageIterator::from(connection.clone());
    // A plain call, not `request_name`: that may start zbus's object server, which would answer
    // in our place.
    connection
        .call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"),
            "RequestName", &(LOGIND, 0u32))
        .expect("logind's name");
    let server = connection.clone();
    std::thread::spawn(move || {
        let mut burst_sent = false;
        for message in messages.map_while(Result::ok) {
            if message.message_type() == Type::MethodCall
                && answer(&server, &message, &state, &mut burst_sent).is_err()
            {
                break;
            }
        }
    });
    connection
}

#[test]
fn the_programs_own_session_is_followed_through_a_burst_of_signals() {
    let (_bus, address) = Bus::start();
    // Before any thread of ours or of zbus exists.
    std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &address);
    std::env::set_var("XDG_SESSION_ID", "own");
    let state = Arc::new(State::default());
    state.active.store(true, Ordering::SeqCst);
    let logind = stand_in_logind(&address, state.clone());

    let (sender, told) = mpsc::channel();
    sky_feather_input::session_watch::watch(move |usable| {
        let _ = sender.send(usable);
    })
    .expect("the watch thread");
    let next = || told.recv_timeout(Duration::from_secs(10));

    assert_eq!(next(), Ok(true), "the own session is active, the display session is not");
    state.active.store(false, Ordering::SeqCst);
    changed(&logind);
    assert_eq!(next(), Ok(false));
    state.active.store(true, Ordering::SeqCst);
    changed(&logind);
    assert_eq!(next(), Ok(true));
}
