//! Update checks and launches from the settings window.
use std::rc::Rc;

use sky_feather_base::localization::t;

use super::{MainWindowLogic, confirm, run_worker};
use crate::update_service::{self, UpdateCheck};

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
        run_worker(
            move || if back { update_service::start_back() } else { update_service::start_update() },
            Err,
            |logic, result| {
                if let Err(error) = result {
                    logic.set_device_status(format!("{}{}", t("UpdateFailed"), error));
                    logic.updates_done();
                }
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
