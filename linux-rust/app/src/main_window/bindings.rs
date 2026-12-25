// MainWindow.Bindings.cs
use std::rc::Rc;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use sky_feather_base::localization::t;
use sky_feather_base::{ButtonBinding, RadialBinding, log};
use sky_feather_input::auto_start_manager;
use sky_feather_radial::radial_renderer::{center_glyph, CANCEL_GLYPH, CENTER_REGION, RIGHT_CLICK_GLYPH, region_at, render_editor};

use super::{Failed, MainWindowLogic, Switch, auto_start_switch, end_owed_by_choice};
use crate::binding_editor_window::{self, Place};

impl MainWindowLogic {
    pub(super) fn lower_binding_on_click(self: &Rc<Self>) {
        let current = self.config().lower_button.clone();
        let this = Rc::downgrade(self);
        binding_editor_window::show(&self.window(), Place::Sector, || (t("LowerTarget"), String::new()), &current.name, current.kind, &current.value, move |name, kind, value| {
            let Some(logic) = this.upgrade() else { return Ok(()) };
            logic.persist_bindings(|config| config.lower_button.edit(&name, kind, &value))
        });
    }

    pub(super) fn upper_binding_on_click(self: &Rc<Self>) {
        let current = self.config().upper_button.clone();
        let this = Rc::downgrade(self);
        binding_editor_window::show(&self.window(), Place::Sector, || (t("UpperTarget"), String::new()), &current.name, current.kind, &current.value, move |name, kind, value| {
            let Some(logic) = this.upgrade() else { return Ok(()) };
            logic.persist_bindings(|config| config.upper_button.edit(&name, kind, &value))
        });
    }

    pub(super) fn lower_hold_on_click(self: &Rc<Self>) {
        let current = self.config().lower_button_hold.clone();
        let this = Rc::downgrade(self);
        binding_editor_window::show(&self.window(), Place::Sector, || (t("LowerHoldTarget"), t("HoldHint")), &current.name, current.kind, &current.value, move |name, kind, value| {
            let Some(logic) = this.upgrade() else { return Ok(()) };
            logic.persist_bindings(|config| config.lower_button_hold.edit(&name, kind, &value))
        });
    }

    pub(super) fn upper_hold_on_click(self: &Rc<Self>) {
        let current = self.config().upper_button_hold.clone();
        let this = Rc::downgrade(self);
        binding_editor_window::show(&self.window(), Place::Sector, || (t("UpperHoldTarget"), t("HoldHint")), &current.name, current.kind, &current.value, move |name, kind, value| {
            let Some(logic) = this.upgrade() else { return Ok(()) };
            logic.persist_bindings(|config| config.upper_button_hold.edit(&name, kind, &value))
        });
    }

    pub(super) fn save_on_click(&self) {
        let toggled = self.read_auto_start();
        let enabled = self.window().get_auto_start_toggle_checked();
        // An autostart that could not be applied is saved, and shown, as it really is.
        // Without a change here the entry stays as it is: it may have been switched in System Settings.
        let owed = self.config().auto_start_default_owed;
        let switched = toggled.then(|| match auto_start_switch(enabled, owed) {
            Switch::Refuse => auto_start_manager::refuse(),
            Switch::On | Switch::Remove => {
                crate::updater::launcher_program().and_then(|program| auto_start_manager::set_enabled(enabled, &program))
            }
        });
        let applied = matches!(switched, Some(Ok(())));
        let autostart_failed = switched.and_then(Result::err);
        // The entry is the truth and the configuration's field a copy: it follows the entry at
        // once, or after a failed save the switch put back would not count as a change.
        if toggled {
            let in_entry = auto_start_manager::is_enabled();
            self.config().auto_start_enabled = in_entry;
        }
        // The shared configuration changes only after the file is written: the pen threads
        // and the radial menu read it, and must not act on settings the disk does not hold.
        let mut snapshot = self.config().clone();
        snapshot.pressure_preset = self.window().get_pressure_preset_value();
        snapshot.pressure_custom = self.window().get_pressure_mode_toggle_checked();
        // In the snapshot only: the debt ends when the file without it is written.
        end_owed_by_choice(&mut snapshot, applied);
        if let Some(err) = &autostart_failed {
            log::write_err("AUTOSTART", "Failed to apply autostart on save", err);
            self.window().set_auto_start_toggle_checked(snapshot.auto_start_enabled);
            self.update_auto_start_ui();
        }
        if let Err(err) = snapshot.save() {
            log::write_err("CONFIG", "Settings save failed", &err);
            self.set_failure(Failed::Save, format!("{}{err}", t("SettingsSaveFailed")));
            return;
        }
        *self.config() = snapshot.clone();
        if let Some(radial_menu) = self.radial_menu() {
            radial_menu.refresh(snapshot);
        }
        self.window().set_save_button_enabled(false);
        match autostart_failed {
            Some(err) => self.set_device_status(format!("{}{err}", t("AutostartFailed"))),
            None => self.set_device_status(self.saved_text()),
        }
    }

    /// `Err` is the text for the person: the binding editor stays open with it.
    fn persist_bindings(&self, change: impl FnOnce(&mut sky_feather_base::Config)) -> Result<(), String> {
        let mut snapshot = self.config().clone();
        change(&mut snapshot);
        if let Err(err) = snapshot.save() {
            log::write_err("CONFIG", "Settings save failed", &err);
            let failed = format!("{}{err}", t("SettingsSaveFailed"));
            self.set_failure(Failed::Save, failed.clone());
            return Err(failed);
        }
        *self.config() = snapshot.clone();
        self.refresh_binding_ui();
        if let Some(radial_menu) = self.radial_menu() {
            radial_menu.refresh(snapshot);
        }
        self.set_device_status(t("BindingSaved"));
        Ok(())
    }

    pub(super) fn refresh_binding_ui(&self) {
        {
            let config = self.config();
            self.window().set_lower_binding_button_text(format!("{} · {}:\n{}", t("Lower"), t("Tap"), config.lower_button.name).into());
            self.window().set_upper_binding_button_text(format!("{} · {}:\n{}", t("Upper"), t("Tap"), config.upper_button.name).into());
            self.window().set_lower_hold_button_text(format!("{} · {}:\n{}", t("Lower"), t("Hold"), config.lower_button_hold.name).into());
            self.window().set_upper_hold_button_text(format!("{} · {}:\n{}", t("Upper"), t("Hold"), config.upper_button_hold.name).into());
        }
        // The bindings or the language may have changed: every drawn state of the editor is
        // stale, and so is the text of the tooltip under a pointer that has not moved.
        self.radial_editor_images.borrow_mut().clear();
        self.draw_radial_editor();
        self.update_radial_tooltip();
    }

    // The tooltip of the hovered region ("Edit: <name>" / "Edit center: <name>"), empty
    // when nothing is hovered; the markup shows its tooltip only while this is not empty.
    fn update_radial_tooltip(&self) {
        let text = {
            let config = self.config();
            radial_tooltip_text(self.radial_hovered.get(), &config.radial, &config.radial_center)
        };
        self.window().set_radial_editor_tooltip(text.into());
    }

    // Each hover state (none, eight sectors, centre) is drawn once per set of bindings and
    // kept, so a hover only switches images, as WPF only changes the opacity of elements
    // it keeps. Drawing one state takes ~20 ms, too long to repeat on every sector change.
    fn draw_radial_editor(&self) {
        let slot = (self.radial_hovered.get() + 1) as usize;
        let kept = self.radial_editor_images.borrow().get(slot).cloned().flatten();
        let image = kept.unwrap_or_else(|| {
            let image = self.render_radial_editor();
            let mut images = self.radial_editor_images.borrow_mut();
            if images.len() <= slot {
                images.resize(CENTER_REGION as usize + 2, None);
            }
            images[slot] = Some(image.clone());
            image
        });
        self.window().set_radial_editor_image(image);
    }

    // Rendered by the same routine as the live menu, so the preview is identical to what
    // the pen shows. On top of that shared visual the editor adds click-to-edit and a
    // hover that brightens the sector label and a tooltip naming the binding of the sector.
    fn render_radial_editor(&self) -> Image {
        let (radial, center) = {
            let config = self.config();
            (config.radial.clone(), config.radial_center.clone())
        };
        let pixmap = render_editor(&radial, center_glyph(&center), 25.0, self.radial_hovered.get(), 2.0);
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixmap.width(), pixmap.height());
        for (target, source) in buffer.make_mut_slice().iter_mut().zip(pixmap.pixels()) {
            let color = source.demultiply();
            *target = Rgba8Pixel { r: color.red(), g: color.green(), b: color.blue(), a: color.alpha() };
        }
        Image::from_rgba8(buffer)
    }

    // MouseEnter / MouseLeave of the sectors: the hovered region changes the rendering
    // and the cursor.
    fn set_radial_hovered(&self, region: i32) {
        if region == self.radial_hovered.get() {
            return;
        }
        self.radial_hovered.set(region);
        self.window().set_radial_editor_hand(region >= 0);
        self.draw_radial_editor();
        self.update_radial_tooltip();
    }

    pub(super) fn radial_editor_on_moved(&self, x: f32, y: f32) {
        self.set_radial_hovered(region_at(f64::from(x), f64::from(y)));
    }

    pub(super) fn radial_editor_on_exited(&self) {
        self.set_radial_hovered(-1);
    }

    pub(super) fn radial_editor_on_clicked(self: &Rc<Self>, x: f32, y: f32) {
        let region = region_at(f64::from(x), f64::from(y));
        if region == CENTER_REGION {
            self.edit_radial_center();
        } else if let Ok(index) = usize::try_from(region) {
            if index < self.config().radial.len() {
                self.edit_radial(index);
            }
        }
    }

    fn edit_radial(self: &Rc<Self>, index: usize) {
        let current = self.config().radial[index].clone();
        let this = Rc::downgrade(self);
        // The file's position names are keys of the text table; `t` gives back one it does not know as it is.
        let position = current.position.clone();
        binding_editor_window::show(
            &self.window(),
            Place::Sector,
            move || (format!("{} — {}", t("RadialMenu"), t(&position)), String::new()),
            &current.name,
            current.kind,
            &current.value,
            move |name, kind, value| {
                let Some(logic) = this.upgrade() else { return Ok(()) };
                logic.persist_bindings(|config| {
                    if let Some(slot) = config.radial.get_mut(index) {
                        slot.edit(&name, kind, &value);
                    }
                })
            },
        );
    }

    fn edit_radial_center(self: &Rc<Self>) {
        let current = self.config().radial_center.clone();
        let this = Rc::downgrade(self);
        binding_editor_window::show(
            &self.window(),
            Place::Center,
            || (format!("{} — {}", t("RadialMenu"), t("Center")), String::new()),
            &current.name,
            current.kind,
            &current.value,
            move |name, kind, value| {
                let Some(logic) = this.upgrade() else { return Ok(()) };
                logic.persist_bindings(|config| config.radial_center.edit(&name, kind, &value))
            },
        );
    }
}

// WPF's per-sector ToolTip content (MainWindow.Bindings.cs): the sector's name after the
// "Edit" prefix, the centre's after "EditCenter"; no region (or a stale index) has none.
fn radial_tooltip_text(region: i32, radial: &[RadialBinding], center: &ButtonBinding) -> String {
    if region == CENTER_REGION {
        // An action the centre shows by a sign has no name there: the tooltip names the action.
        let shown = match center_glyph(center) {
            CANCEL_GLYPH => t("CloseMenu"),
            RIGHT_CLICK_GLYPH => t("RightClick"),
            name => name.to_string(),
        };
        return format!("{}{shown}", t("EditCenter"));
    }
    match usize::try_from(region).ok().and_then(|index| radial.get(index)) {
        Some(sector) => format!("{}{}", t("Edit"), sector.name),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_feather_base::ActionKind;

    #[test]
    fn tooltip_text_follows_the_hovered_region() {
        let radial = vec![
            RadialBinding::new("Top", "Undo", ActionKind::Keys, "ctrl+z"),
            RadialBinding::new("Right", "Redo", ActionKind::Keys, "ctrl+y"),
        ];
        let center = ButtonBinding::new("Brush", ActionKind::Keys, "b");

        assert_eq!(radial_tooltip_text(-1, &radial, &center), "");
        assert_eq!(radial_tooltip_text(0, &radial, &center), format!("{}Undo", t("Edit")));
        assert_eq!(radial_tooltip_text(1, &radial, &center), format!("{}Redo", t("Edit")));
        assert_eq!(radial_tooltip_text(2, &radial, &center), "");
        assert_eq!(radial_tooltip_text(CENTER_REGION, &radial, &center), format!("{}Brush", t("EditCenter")));
        // A centre that shows a sign is named by what it does, whatever name the file keeps for it.
        let cancel = ButtonBinding::new("Right Click", ActionKind::None, "");
        assert_eq!(radial_tooltip_text(CENTER_REGION, &radial, &cancel), format!("{}{}", t("EditCenter"), t("CloseMenu")));
    }
}
