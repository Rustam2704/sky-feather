// MainWindow.Pens.cs
use std::rc::Rc;
use std::sync::Arc;

use slint::{Color, ModelRc, VecModel};
use sky_feather_base::localization::t;
use sky_feather_base::log;
use sky_feather_input::{action_executor, kwin_tablet_binding, pen_screen_mapper};
use sky_feather_multipen::{self as multipen, HingeArbiter, Topology};
use sky_feather_pens::{PenCapabilities, PenInputBinding, PenProfileSource};
use sky_feather_pens::otd_profile_index::OtdProfileIndex;
use sky_feather_pens::otd_sync_service::OtdSyncService;
use sky_feather_pens::pen_database::PenDatabase;
use sky_feather_pens::pen_profile_resolver::PenProfileResolver;

use super::{MainWindowLogic, confirm, post, run_worker};
use crate::PenLine;

/// The digitizers to read: none while the session is locked or not the active one.
fn to_read<T>(usable: bool, bindings: Vec<T>) -> Vec<T> {
    if usable { bindings } else { Vec::new() }
}

impl MainWindowLogic {
    pub(super) fn rescan_pens_on_click(&self) {
        self.rescan_all();
    }

    pub(super) fn new_resolver(&self) -> PenProfileResolver {
        PenProfileResolver::new(Arc::clone(&self.otd_index.borrow()))
    }

    /// One full rescan of the connected pens. A single resolver is shared by all
    /// three steps so the machine's devices are enumerated once, not once per step.
    pub(super) fn rescan_all(&self) {
        let resolver = self.new_resolver();
        let bindings = resolver.resolve_active_inputs();
        self.refresh_pen_list(&resolver, &bindings);
        self.apply_capabilities(&resolver, &bindings);
        // The access rules may just have been installed: udev then announces every device anew.
        crate::udev_rules::check(&bindings);
        action_executor::init();
        self.configure_active_pens(bindings);
        // KWin's pen may have appeared or vanished with the device list.
        self.probe_pressure_curve();
        // A rescan also reads KWin's pen binding again (never blocks).
        kwin_tablet_binding::request_refresh();
    }

    // Binds the button reader to every connected digitizer's device + report layout,
    // so the capture follows the pen on whichever screen it is. Called with an empty
    // list too, so a vanished digitizer is stopped explicitly.
    // With 2+ digitizers the mapper ignores missing and unbound outputs and an arbiter
    // decides which digitizer owns the pen; the arbiter is replaced only when the
    // topology changes, so an unrelated rescan keeps the current owner.
    // This is the one place that starts readers, so a resume, a hot-plug or a settings reload in a
    // locked session starts none.
    pub(super) fn configure_active_pens(&self, bindings: Vec<PenInputBinding>) {
        let bindings = to_read(self.session_usable.get(), bindings);
        let topology = multipen::topology(&bindings);
        pen_screen_mapper::set_policy(multipen::policy(topology));
        pen_screen_mapper::set_active_pens(bindings.iter().map(|binding| binding.id).collect());
        if let Some(reader) = self.reader.borrow().as_ref() {
            let previous = self.pen_topology.replace(Some(topology));
            if previous != Some(topology) {
                match topology {
                    Topology::Multi(count) => {
                        reader.set_arbiter(Some(Box::new(HingeArbiter::default())));
                        log::write("PEN", &format!("Multi-digitizer mode on ({count} digitizers)"));
                    }
                    Topology::Single => {
                        reader.set_arbiter(None);
                        // Logged only when the mode really ends; a one-digitizer machine never sees it.
                        if matches!(previous, Some(Topology::Multi(_))) {
                            log::write("PEN", "Multi-digitizer mode off");
                        }
                    }
                }
            }
            reader.configure(bindings);
        }
    }

    // Rebuilds the "detected pens" list. The active pens (the ones Pen Menu will
    // use) are marked; the rest are just shown.
    pub(super) fn refresh_pen_list(&self, resolver: &PenProfileResolver, bindings: &[PenInputBinding]) {
        let pens = resolver.scan_connected();
        let active = active_capabilities(resolver, bindings);
        let mut lines: Vec<PenLine> = Vec::new();
        if pens.is_empty() {
            lines.push(pen_line(t("NoPens"), "#2C6F94"));
        }
        for pen in &pens {
            let is_active = active.iter().any(|active| pen.name == active.name && active.source == pen.source);
            let source = match pen.source {
                PenProfileSource::Builtin => t("BuiltinProfile"),
                PenProfileSource::Otd => "OTD".to_string(),
                PenProfileSource::Generic => t("Descriptor"),
                _ => t("Unrecognized"),
            };
            // Only a pen with a report layout has its buttons read; the database and the descriptor know none.
            let read = bindings.iter().any(|binding| binding.capabilities.name == pen.name);
            let buttons = if read { format!("{} {}", pen.button_count, t("ButtonsShort")) } else { t("ButtonsUnsupported") };
            let mark = if is_active && read { "● " } else { "   " };
            lines.push(pen_line(
                format!("{mark}{} — {buttons} ({source})", pen.name),
                if is_active { "#3B78FF" } else { "#3A96DD" },
            ));
        }
        self.window().set_pen_list(ModelRc::new(VecModel::from(lines)));
    }

    // Resolve the connected pens and grey out the binding fields they cannot use
    // (e.g. a one-button pen has no upper binding).
    fn apply_capabilities(&self, resolver: &PenProfileResolver, bindings: &[PenInputBinding]) {
        let caps = active_capabilities(resolver, bindings);
        let button_count = caps.iter().map(|caps| caps.button_count).max().unwrap_or(0);
        self.window().set_lower_binding_button_enabled(button_count >= 1);
        self.window().set_upper_binding_button_enabled(button_count >= 2);
        // Every hot-plug rescans; a line is written only when it was not in the last result.
        let lines: Vec<String> = caps
            .iter()
            .map(|caps| format!("Capabilities: {} buttons={} src={:?}", caps.name, caps.button_count, caps.source))
            .collect();
        for line in &lines {
            if !self.logged_capabilities.borrow().contains(line) {
                log::write("PEN", line);
            }
        }
        *self.logged_capabilities.borrow_mut() = lines;
    }

    // Loaded: offer the pen database only on the genuine first launch after install.
    pub(super) fn on_loaded(self: &Rc<Self>) {
        if !PenDatabase::is_first_run() {
            return;
        }
        PenDatabase::mark_first_run_done();
        let this = Rc::downgrade(self);
        confirm(&t("DbOfferTitle"), &t("DbOfferBody"), move |yes| {
            if yes {
                if let Some(logic) = this.upgrade() {
                    logic.run_sync_async();
                }
            }
        });
    }

    pub(super) fn sync_on_click(self: &Rc<Self>) {
        self.run_sync_async();
    }

    // The sync is blocking: it runs on a worker thread; progress and the result come back
    // to the UI thread through `post`.
    fn run_sync_async(self: &Rc<Self>) {
        if self.syncing.get() {
            return;
        }
        self.syncing.set(true);
        self.window().set_sync_menu_item_enabled(false);
        run_worker(
            || OtdSyncService.sync(&|text| post(move |logic| logic.set_device_status(text))),
            Err,
            |logic, result| logic.sync_finished(result),
        );
    }

    fn sync_finished(&self, result: Result<OtdProfileIndex, String>) {
        match result {
            Ok(index) => {
                *self.otd_index.borrow_mut() = Arc::new(index);
                self.update_sync_status();
                let resolver = self.new_resolver();
                let bindings = resolver.resolve_active_inputs();
                self.apply_capabilities(&resolver, &bindings);
                self.refresh_pen_list(&resolver, &bindings);
            }
            Err(err) => {
                log::write_err("OTD", "Sync failed", &err);
                self.set_device_status(format!("{}{}", t("SyncFailed"), err));
            }
        }
        self.syncing.set(false);
        self.window().set_sync_menu_item_enabled(true);
    }

    pub(super) fn update_sync_status(&self) {
        let index = self.otd_index.borrow();
        let text = match index.updated {
            Some(updated) => format!(
                "{}: {}  ·  {} {}",
                t("Updated"),
                updated.with_timezone(&chrono::Local).format("%Y-%m-%d"),
                index.profiles.len(),
                t("Devices")
            ),
            None => t("NotSynced"),
        };
        self.window().set_sync_status_item_text(text.into());
    }
}

/// The capabilities of the bound digitizers, else of the one connected pen.
fn active_capabilities(resolver: &PenProfileResolver, bindings: &[PenInputBinding]) -> Vec<PenCapabilities> {
    if bindings.is_empty() {
        vec![resolver.resolve_connected()]
    } else {
        bindings.iter().map(|binding| binding.capabilities.clone()).collect()
    }
}

fn pen_line(text: String, color: &str) -> PenLine {
    let rgb = u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or(0);
    PenLine {
        text: text.into(),
        color: Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_read_while_the_session_is_not_usable() {
        assert!(to_read(false, vec![1, 2]).is_empty());
        assert_eq!(to_read(true, vec![1, 2]), vec![1, 2]);
    }
}
