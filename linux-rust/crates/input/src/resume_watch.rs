//! The machine woke up from suspend: logind sends `PrepareForSleep(false)` on the
//! system bus. A digitizer can lose its device or its pen state across a suspend
//! without any udev event, so the readers start again on this event (not on a timer).

use zbus::blocking::{Connection, Proxy};

const SOURCE: &str = "RESUME";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SIGNAL: &str = "PrepareForSleep";

/// `PrepareForSleep` carries true just before the machine sleeps and false when it is awake again.
fn is_resume(going_to_sleep: bool) -> bool {
    !going_to_sleep
}

/// Calls `on_resume` on a background thread after every resume from suspend. The
/// subscription exists when this returns; the thread then lives as long as the process.
///
/// Only a signal sent by the current owner of logind's name counts, so the subscription is a
/// proxy's: the bus delivers a signal addressed to us from any local user, and a match rule
/// does not compare a well-known sender. The proxy's stream compares it, and follows the owner
/// when logind restarts.
pub fn watch(on_resume: impl Fn() + Send + 'static) -> Result<(), String> {
    let connection = Connection::system().map_err(|e| format!("system bus: {e}"))?;
    let logind = Proxy::new(&connection, LOGIND, LOGIND_PATH, MANAGER).map_err(|e| format!("logind proxy: {e}"))?;
    let signals = logind.receive_signal(SIGNAL).map_err(|e| format!("subscribe: {e}"))?;
    std::thread::Builder::new()
        .name("resume-watch".into())
        .spawn(move || {
            let _connection = connection;
            for message in signals {
                if message.body().deserialize::<bool>().is_ok_and(is_resume) {
                    on_resume();
                }
            }
            sky_feather_base::log::write(SOURCE, "resume watcher ended");
        })
        .map(|_| ())
        .map_err(|e| format!("thread: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_waking_up_is_a_resume() {
        assert!(!is_resume(true));
        assert!(is_resume(false));
    }
}
