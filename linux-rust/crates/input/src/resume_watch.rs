//! The machine goes to sleep or woke up from suspend: logind sends `PrepareForSleep` on the
//! system bus. A digitizer can lose its device or its pen state across a suspend
//! without any udev event, so the readers start again at waking (not on a timer).

use sky_feather_base::health::{self, Problem};
use zbus::blocking::proxy::SignalIterator;
use zbus::blocking::{Connection, Proxy};

const SOURCE: &str = "RESUME";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SIGNAL: &str = "PrepareForSleep";

/// A subscription to `signal` of logind's object at `path`. The proxy is not handed out: a call
/// on this connection could wait behind the undrained queue of the subscription, for ever.
///
/// Only a signal sent by the current owner of logind's name counts, so the subscription is a
/// proxy's: the bus delivers a signal addressed to us from any local user, and a match rule
/// does not compare a well-known sender. The proxy's stream compares it, and follows the owner
/// when logind restarts.
pub(crate) fn logind_signals(
    connection: &Connection,
    path: String,
    interface: &'static str,
    signal: &'static str,
) -> Result<SignalIterator<'static>, String> {
    let logind = Proxy::new(connection, LOGIND, path, interface).map_err(|e| format!("logind proxy: {e}"))?;
    logind.receive_signal(signal).map_err(|e| format!("subscribe: {e}"))
}

/// Calls `on_sleep` on a background thread with what `PrepareForSleep` carries: true just before
/// the machine sleeps (it may be frozen before this is heard), false when it is awake again. The
/// subscription exists when this returns; the thread then lives as long as the process.
/// When resumes are not watched (no subscription, or it ended later), `Problem::ResumeWatch` says so.
pub fn watch(on_sleep: impl Fn(bool) + Send + 'static) -> Result<(), String> {
    let started = start(on_sleep);
    if let Err(error) = &started {
        health::report(Problem::ResumeWatch, error.clone());
    }
    started
}

fn start(on_sleep: impl Fn(bool) + Send + 'static) -> Result<(), String> {
    let connection = Connection::system().map_err(|e| format!("system bus: {e}"))?;
    let signals = logind_signals(&connection, LOGIND_PATH.to_string(), MANAGER, SIGNAL)?;
    // Before the thread exists: it may report the end of the signals at once.
    health::clear(Problem::ResumeWatch);
    std::thread::Builder::new()
        .name("resume-watch".into())
        .spawn(move || {
            let _connection = connection;
            let sleeps = signals.filter_map(|message| message.body().deserialize::<bool>().ok());
            follow(sleeps, on_sleep);
        })
        .map(|_| ())
        .map_err(|e| format!("thread: {e}"))
}

/// Calls `on_sleep` for every signal in `sleeps`. They end only when the subscription is lost:
/// a normal exit ends the process with this thread still waiting.
fn follow(sleeps: impl Iterator<Item = bool>, on_sleep: impl Fn(bool)) {
    for going_to_sleep in sleeps {
        on_sleep(going_to_sleep);
    }
    sky_feather_base::log::write(SOURCE, "resume watcher ended");
    health::report(Problem::ResumeWatch, "resume watcher ended");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_signals_are_passed_on_and_their_end_is_told_to_the_person() {
        let heard = std::cell::RefCell::new(Vec::new());
        follow([true, false].into_iter(), |going_to_sleep| heard.borrow_mut().push(going_to_sleep));
        assert_eq!(*heard.borrow(), [true, false]);
        assert!(health::active().contains(&(Problem::ResumeWatch, "resume watcher ended".to_owned())));
        health::clear(Problem::ResumeWatch);
    }
}
