// MainWindow.Pens.cs
use std::rc::Rc;
use std::sync::Arc;

use slint::{Color, ModelRc, VecModel};
use sky_feather_base::localization::t;
use sky_feather_base::log;
use sky_feather_input::pen_screen_mapper;
use sky_feather_pens::PenProfileSource;
use sky_feather_pens::otd_profile_index::OtdProfileIndex;
use sky_feather_pens::otd_sync_service::OtdSyncService;
use sky_feather_pens::pen_database::PenDatabase;
use sky_feather_pens::pen_profile_resolver::PenProfileResolver;

use super::{MainWindowLogic, confirm, post, run_worker};
use crate::PenLine;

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
        self.refresh_pen_list(&resolver);
        self.apply_capabilities(&resolver);
        self.configure_active_pen(&resolver);
        // KWin's pen may have appeared or vanished with the device list.
        self.probe_pressure_curve();
    }

    // Binds the button reader to the active pen's device + report layout, so the
    // capture follows the pen in use instead of a single hard-coded device.
    fn configure_active_pen(&self, resolver: &PenProfileResolver) {
        if let Some(binding) = resolver.resolve_active_input() {
            let nodes = resolver.active_input_nodes(&binding.device_keyword);
            pen_screen_mapper::set_active_pen(binding.vendor_id, binding.product_id);
            if let Some(reader) = self.reader.borrow().as_ref() {
                reader.configure(nodes, binding.layout);
            }
        }
    }

    // Rebuilds the "detected pens" list. The active pen (the one Pen Menu will
    // use) is marked; the rest are just shown.
    pub(super) fn refresh_pen_list(&self, resolver: &PenProfileResolver) {
        let pens = resolver.scan_connected();
        let active = resolver.resolve_connected();
        let mut lines: Vec<PenLine> = Vec::new();
        if pens.is_empty() {
            lines.push(pen_line(t("NoPens"), "#2C6F94"));
        }
        for pen in &pens {
            let is_active = pen.name == active.name && active.source == pen.source;
            let source = match pen.source {
                PenProfileSource::Builtin => t("BuiltinProfile"),
                PenProfileSource::Otd => "OTD".to_string(),
                PenProfileSource::Generic => t("Descriptor"),
                _ => t("Unrecognized"),
            };
            let mark = if is_active { "● " } else { "   " };
            lines.push(pen_line(
                format!("{mark}{} — {} {} ({source})", pen.name, pen.button_count, t("ButtonsShort")),
                if is_active { "#3B78FF" } else { "#3A96DD" },
            ));
        }
        self.window.set_pen_list(ModelRc::new(VecModel::from(lines)));
    }

    // Resolve the connected pen and grey out the binding fields it cannot use
    // (e.g. a one-button pen has no upper binding).
    fn apply_capabilities(&self, resolver: &PenProfileResolver) {
        let caps = resolver.resolve_connected();
        self.window.set_lower_binding_button_enabled(caps.button_count >= 1);
        self.window.set_upper_binding_button_enabled(caps.button_count >= 2);
        // Every hot-plug rescans; the line is written only when the result differs.
        let line = format!("Capabilities: {} buttons={} src={:?}", caps.name, caps.button_count, caps.source);
        if *self.logged_capabilities.borrow() != line {
            log::write("PEN", &line);
            *self.logged_capabilities.borrow_mut() = line;
        }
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
        self.window.set_sync_menu_item_enabled(false);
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
                self.apply_capabilities(&self.new_resolver());
            }
            Err(err) => {
                log::write_err("OTD", "Sync failed", &err);
                self.set_device_status(format!("{}{}", t("SyncFailed"), err));
            }
        }
        self.syncing.set(false);
        self.window.set_sync_menu_item_enabled(true);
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
        self.window.set_sync_status_item_text(text.into());
    }
}

fn pen_line(text: String, color: &str) -> PenLine {
    let rgb = u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or(0);
    PenLine {
        text: text.into(),
        color: Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8),
    }
}
