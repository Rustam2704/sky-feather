//! Update checks and launches from the settings window.
use std::rc::Rc;

use sky_feather_base::localization::t;

use std::collections::HashMap;

use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::OwnedValue;

use super::{MainWindowLogic, confirm, run_worker};
use crate::update_service::{self, UpdateCheck};

/// The transient user unit `updater::start_detached` runs the update in (with `--collect`,
/// so it is unloaded when it ends, whatever its result).
const UPDATE_UNIT: &str = "sky-feather-update.service";
const UPDATE_UNIT_PATH: &str = "/org/freedesktop/systemd1/unit/sky_2dfeather_2dupdate_2eservice";
const SYSTEMD: &str = "org.freedesktop.systemd1";

/// How an update's unit ended while this copy kept running.
#[derive(Debug, PartialEq, Eq)]
enum UpdateEnd {
    Failed,
    Done,
    /// The update was started, but its end cannot be followed (the reason): no session bus,
    /// or systemd refused the signal subscription.
    Untracked(String),
}

/// Whether a `PropertiesChanged` of the update unit says that it failed: the unit's
/// `ActiveState` became `failed`, or the service's `Result` is not `success`.
fn reports_failure(interface: &str, changed: &HashMap<String, String>) -> bool {
    match interface {
        "org.freedesktop.systemd1.Unit" => changed.get("ActiveState").is_some_and(|state| state == "failed"),
        "org.freedesktop.systemd1.Service" => changed.get("Result").is_some_and(|result| result != "success"),
        _ => false,
    }
}

/// Subscribes to systemd's unit signals on the session bus, so the update's end can be seen.
fn unit_signals() -> Result<MessageIterator, String> {
    let connection = Connection::session().map_err(|error| format!("session bus: {error}"))?;
    // The service manager sends unit signals only to subscribed clients.
    connection
        .call_method(Some(SYSTEMD), "/org/freedesktop/systemd1", Some("org.freedesktop.systemd1.Manager"), "Subscribe", &())
        .map_err(|error| format!("systemd Subscribe: {error}"))?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD)
        .map_err(|error| format!("match rule: {error}"))?
        .build();
    MessageIterator::for_match_rule(rule, &connection, Some(256)).map_err(|error| format!("subscribe: {error}"))
}

/// Starts the update (or the step back) and waits, on systemd's signals, for its unit to be
/// removed. Subscribing comes first, so even an update that fails at once is seen. The update
/// needs only `systemd-run --user`, not the session bus: when the subscription fails it still
/// starts, and only its end goes unreported.
fn run_update(back: bool) -> Result<UpdateEnd, String> {
    let signals = unit_signals();
    if back { update_service::start_back() } else { update_service::start_update() }?;
    let signals = match signals {
        Ok(signals) => signals,
        Err(reason) => return Ok(UpdateEnd::Untracked(reason)),
    };
    let mut failed = false;
    for signal in signals {
        let signal = signal.map_err(|error| format!("systemd signal: {error}"))?;
        let header = signal.header();
        match header.member().map(|member| member.as_str()) {
            Some("UnitRemoved") => {
                if signal.body().deserialize::<(String, zbus::zvariant::OwnedObjectPath)>().is_ok_and(|(name, _)| name == UPDATE_UNIT) {
                    return Ok(if failed { UpdateEnd::Failed } else { UpdateEnd::Done });
                }
            }
            Some("PropertiesChanged") if header.path().is_some_and(|path| path.as_str() == UPDATE_UNIT_PATH) => {
                if let Ok((interface, changed, _)) = signal.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>() {
                    let strings: HashMap<String, String> = changed
                        .into_iter()
                        .filter_map(|(name, value)| String::try_from(value).ok().map(|value| (name, value)))
                        .collect();
                    failed |= reports_failure(&interface, &strings);
                }
            }
            _ => {}
        }
    }
    Err("systemd signal listener ended".into())
}

/// The status line for how `run_update` came back.
fn update_status(result: &Result<UpdateEnd, String>) -> String {
    match result {
        Ok(UpdateEnd::Failed) => t("UpdateEndedFailed"),
        Ok(UpdateEnd::Done) => t("UpdateEndedRunning"),
        Ok(UpdateEnd::Untracked(reason)) => format!("{}{}", t("UpdateUntracked"), reason),
        Err(error) => format!("{}{}", t("UpdateFailed"), error),
    }
}

impl MainWindowLogic {
    pub(super) fn refresh_previous_button(&self) {
        self.window.set_back_button_visible(update_service::previous().is_some());
    }

    pub(super) fn check_updates_on_click(self: &Rc<Self>) {
        if self.updating.get() { return }
        self.updates_started();
        self.set_device_status(t("UpdateChecking"));
        run_worker(update_service::check, UpdateCheck::failed, |logic, check| logic.update_check_finished(check));
    }

    fn update_check_finished(self: &Rc<Self>, check: UpdateCheck) {
        self.refresh_previous_button();
        match check {
            UpdateCheck::NotInstalled => {
                self.set_device_status(t("UpdateNotInstalled"));
                self.updates_done();
            }
            UpdateCheck::UpToDate => {
                self.set_device_status(format!("{}{}", t("UpdateUpToDate"), update_service::current_version()));
                self.updates_done();
            }
            UpdateCheck::Ahead { version, release } => {
                self.set_device_status(t("UpdateAhead").replace("{0}", &version).replace("{1}", &release));
                self.updates_done();
            }
            UpdateCheck::NoBuild(version) => {
                self.set_device_status(t("UpdateNoBuild").replace("{0}", &version));
                self.updates_done();
            }
            UpdateCheck::NoLinuxRelease => {
                self.set_device_status(t("UpdateNoLinuxRelease"));
                self.updates_done();
            }
            UpdateCheck::Failed(error) => {
                self.set_device_status(format!("{}{}", t("UpdateFailed"), error));
                self.updates_done();
            }
            UpdateCheck::Available(version) => {
                let body = t("UpdateAvailableBody")
                    .replace("{0}", update_service::current_version())
                    .replace("{1}", &version);
                let this = Rc::downgrade(self);
                confirm(&t("UpdateAvailableTitle"), &body, move |yes| {
                    if let Some(logic) = this.upgrade() {
                        if yes {
                            logic.start_selected_update(version, false);
                        } else {
                            logic.set_device_status(t("UpdateAvailableTitle"));
                            logic.updates_done();
                        }
                    }
                });
            }
        }
    }

    pub(super) fn back_on_click(self: &Rc<Self>) {
        if self.updating.get() { return }
        let Some(version) = update_service::previous() else {
            self.refresh_previous_button();
            return;
        };
        self.updates_started();
        let body = t("UpdateBackBody").replace("{0}", &version);
        let this = Rc::downgrade(self);
        confirm(&t("UpdateBackTitle"), &body, move |yes| {
            if let Some(logic) = this.upgrade() {
                if yes { logic.start_selected_update(version, true) } else { logic.updates_done() }
            }
        });
    }

    fn start_selected_update(self: &Rc<Self>, version: String, back: bool) {
        self.set_device_status(t("UpdateStarting").replace("{0}", &version));
        // A finished update stops this copy; the worker returns only when the update's
        // unit ended and this copy is still running, so `updating` ends on every path.
        run_worker(
            move || run_update(back),
            Err,
            |logic, result| {
                logic.set_device_status(update_status(&result));
                logic.refresh_previous_button();
                logic.updates_done();
            },
        );
    }

    fn updates_started(&self) {
        self.updating.set(true);
        self.window.set_updates_button_enabled(false);
    }

    fn updates_done(&self) {
        self.updating.set(false);
        self.window.set_updates_button_enabled(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(name: &str, value: &str) -> HashMap<String, String> {
        HashMap::from([(name.to_string(), value.to_string())])
    }

    #[test]
    fn a_failed_unit_or_service_result_is_a_failed_update() {
        assert!(reports_failure("org.freedesktop.systemd1.Unit", &changed("ActiveState", "failed")));
        assert!(reports_failure("org.freedesktop.systemd1.Service", &changed("Result", "exit-code")));
    }

    #[test]
    fn an_update_without_signals_is_started_but_not_called_failed() {
        let status = update_status(&Ok(UpdateEnd::Untracked("session bus: none".into())));
        assert!(status.starts_with(&t("UpdateUntracked")));
        assert!(status.ends_with("session bus: none"));
        assert!(!status.starts_with(&t("UpdateFailed")));
    }

    #[test]
    fn other_states_are_not_a_failure() {
        assert!(!reports_failure("org.freedesktop.systemd1.Unit", &changed("ActiveState", "inactive")));
        assert!(!reports_failure("org.freedesktop.systemd1.Unit", &changed("ActiveState", "active")));
        assert!(!reports_failure("org.freedesktop.systemd1.Service", &changed("Result", "success")));
        assert!(!reports_failure("org.freedesktop.DBus.Properties", &changed("Result", "exit-code")));
    }
}
