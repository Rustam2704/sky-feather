//! The machine woke up from suspend: logind sends `PrepareForSleep(false)` on the
//! system bus. A digitizer can lose its device or its pen state across a suspend
//! without any udev event, so the readers start again on this event (not on a timer).

use zbus::blocking::{Connection, MessageIterator};
use zbus::MatchRule;

const SOURCE: &str = "RESUME";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SIGNAL: &str = "PrepareForSleep";

fn match_rule() -> Result<MatchRule<'static>, String> {
    Ok(MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(LOGIND)
        .and_then(|b| b.path(LOGIND_PATH))
        .and_then(|b| b.interface(MANAGER))
        .and_then(|b| b.member(SIGNAL))
        .map_err(|e| format!("match rule: {e}"))?
        .build())
}

/// `PrepareForSleep` carries true just before the machine sleeps and false when it is awake again.
fn is_resume(going_to_sleep: bool) -> bool {
    !going_to_sleep
}

/// Calls `on_resume` on a background thread after every resume from suspend. The
/// subscription exists when this returns; the thread then lives as long as the process.
pub fn watch(on_resume: impl Fn() + Send + 'static) -> Result<(), String> {
    let connection = Connection::system().map_err(|e| format!("system bus: {e}"))?;
    let signals =
        MessageIterator::for_match_rule(match_rule()?, &connection, Some(4)).map_err(|e| format!("subscribe: {e}"))?;
    std::thread::Builder::new()
        .name("resume-watch".into())
        .spawn(move || {
            let _connection = connection;
            for message in signals.flatten() {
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

    #[test]
    fn the_subscription_names_logind_prepare_for_sleep() {
        let rule = match_rule().unwrap();
        assert_eq!(rule.interface().map(|i| i.as_str()), Some(MANAGER));
        assert_eq!(rule.member().map(|m| m.as_str()), Some(SIGNAL));
    }
}
