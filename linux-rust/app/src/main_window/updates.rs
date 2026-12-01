// MainWindow.Updates.cs
use std::rc::Rc;

use sky_feather_base::localization::t;

use super::{MainWindowLogic, confirm, post, run_worker};
use crate::update_service::{self, UpdateCheck, UpdateInfo, UpdateState};

impl MainWindowLogic {
    /// Checks for a new release and, if the user agrees, downloads and installs it.
    /// The check runs on a worker thread; each later step continues on the UI thread.
    pub(super) fn check_updates_on_click(self: &Rc<Self>) {
        if self.updating.get() {
            return;
        }
        self.updating.set(true);
        self.window.set_updates_button_enabled(false);
        self.set_device_status(t("UpdateChecking"));
        run_worker(update_service::check, UpdateCheck::failed, |logic, check| logic.update_check_finished(check));
    }

    fn update_check_finished(self: &Rc<Self>, check: UpdateCheck) {
        match check.state {
            UpdateState::NotInstalled => {
                self.set_device_status(t("UpdateNotInstalled"));
                self.updates_done();
            }
            UpdateState::Failed => {
                self.set_device_status(format!("{}{}", t("UpdateFailed"), check.error.unwrap_or_default()));
                self.updates_done();
            }
            UpdateState::UpToDate => {
                self.set_device_status(format!("{}{}", t("UpdateUpToDate"), update_service::current_version()));
                self.updates_done();
            }
            UpdateState::Available => {
                let body = t("UpdateAvailableBody")
                    .replace("{0}", update_service::current_version())
                    .replace("{1}", &check.version.unwrap_or_default());
                let this = Rc::downgrade(self);
                let info = check.info;
                confirm(&t("UpdateAvailableTitle"), &body, move |yes| {
                    if let Some(logic) = this.upgrade() {
                        logic.update_answered(yes, info);
                    }
                });
            }
        }
    }

    fn update_answered(self: &Rc<Self>, yes: bool, info: Option<UpdateInfo>) {
        let Some(info) = info.filter(|_| yes) else {
            self.set_device_status(t("UpdatePostponed"));
            self.updates_done();
            return;
        };
        // release_resources runs after the download succeeded and immediately before the
        // process is replaced, so the tray icon and the input hooks are given up cleanly
        // rather than left behind.
        run_worker(
            move || {
                update_service::download_and_restart(
                    &info,
                    &|percent| post(move |logic| logic.set_device_status(format!("{} {percent}%", t("UpdateDownloading")))),
                    Box::new(|| post(|logic| logic.release_resources())),
                )
            },
            Some,
            |logic, error| {
                if let Some(error) = error {
                    logic.set_device_status(format!("{}{}", t("UpdateFailed"), error));
                }
                logic.updates_done();
            },
        );
    }

    // The `finally` of the original handler.
    fn updates_done(&self) {
        self.updating.set(false);
        self.window.set_updates_button_enabled(true);
    }
}
