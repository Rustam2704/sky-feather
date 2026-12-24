//! The state of a closed settings window, handed to the next one.
//!
//! Hiding a Slint window destroys the compositor's window but keeps the component, and Slint 1.19.1
//! carries stale state over to the next show: the minimum size is not sent again, and the layout no
//! longer follows a changed text (a title stays cut at the old language's width). So a closed window
//! is not shown again: a new one takes its state.
use slint::{ComponentHandle, PlatformError};

use crate::MainWindow;

macro_rules! carried {
    ($($get:ident $set:ident,)+) => {
        fn carry_over(from: &MainWindow, to: &MainWindow) {
            $(to.$set(from.$get());)+
        }

        #[cfg(test)]
        const CARRIED: &[(&str, &str)] = &[$((stringify!($get), stringify!($set)),)+];
    };
}

// Every property of the markup but `window-maximized`, which follows the window's own state.
carried! {
        get_system_title_bar set_system_title_bar,
        get_minimize_window_button_tooltip set_minimize_window_button_tooltip,
        get_maximize_window_button_tooltip set_maximize_window_button_tooltip,
        get_restore_window_button_tooltip set_restore_window_button_tooltip,
        get_close_window_button_tooltip set_close_window_button_tooltip,
        get_pen_database_menu_item_text set_pen_database_menu_item_text,
        get_settings_button_tooltip set_settings_button_tooltip,
        get_language_menu_item_text set_language_menu_item_text,
        get_system_title_bar_menu_item_text set_system_title_bar_menu_item_text,
        get_sync_menu_item_text set_sync_menu_item_text,
        get_exit_menu_item_text set_exit_menu_item_text,
        get_sync_menu_item_enabled set_sync_menu_item_enabled,
        get_sync_status_item_text set_sync_status_item_text,
        get_updates_button_text set_updates_button_text,
        get_updates_button_enabled set_updates_button_enabled,
        get_back_button_text set_back_button_text,
        get_back_button_visible set_back_button_visible,
        get_exit_menu_item_visible set_exit_menu_item_visible,
        get_status_group_text set_status_group_text,
        get_device_status_text set_device_status_text,
        get_live_status_text set_live_status_text,
        get_detected_pens_group_text set_detected_pens_group_text,
        get_refresh_pens_button_text set_refresh_pens_button_text,
        get_pen_list set_pen_list,
        get_pressure_group_text set_pressure_group_text,
        get_pressure_mode_toggle_checked set_pressure_mode_toggle_checked,
        get_pressure_mode_toggle_enabled set_pressure_mode_toggle_enabled,
        get_pressure_mode_text_text set_pressure_mode_text_text,
        get_pressure_mode_text_color set_pressure_mode_text_color,
        get_pressure_editor_panel_enabled set_pressure_editor_panel_enabled,
        get_pressure_description_text set_pressure_description_text,
        get_pressure_preset_value set_pressure_preset_value,
        get_pressure_value_text set_pressure_value_text,
        get_pressure_curve_commands set_pressure_curve_commands,
        get_graph_width_text set_graph_width_text,
        get_graph_pressure_text set_graph_pressure_text,
        get_graph_linear_text set_graph_linear_text,
        get_graph_selected_text set_graph_selected_text,
        get_side_buttons_group_text set_side_buttons_group_text,
        get_lower_binding_button_text set_lower_binding_button_text,
        get_lower_hold_button_text set_lower_hold_button_text,
        get_lower_binding_button_enabled set_lower_binding_button_enabled,
        get_upper_binding_button_text set_upper_binding_button_text,
        get_upper_hold_button_text set_upper_hold_button_text,
        get_upper_binding_button_enabled set_upper_binding_button_enabled,
        get_startup_group_text set_startup_group_text,
        get_auto_start_toggle_checked set_auto_start_toggle_checked,
        get_auto_start_text_text set_auto_start_text_text,
        get_auto_start_text_color set_auto_start_text_color,
        get_radial_editor_group_text set_radial_editor_group_text,
        get_radial_editor_image set_radial_editor_image,
        get_radial_editor_hand set_radial_editor_hand,
        get_radial_editor_tooltip set_radial_editor_tooltip,
        get_version_text_text set_version_text_text,
        get_save_button_text set_save_button_text,
        get_save_button_enabled set_save_button_enabled,
        get_hide_button_text set_hide_button_text,
}

/// A new, not yet shown window with the state, the size and the maximized state of `closed`.
/// `normal`: the size `closed` last had while it was not maximized, if it ever was.
pub fn successor(closed: &MainWindow, normal: Option<slint::LogicalSize>) -> Result<MainWindow, PlatformError> {
    let window = MainWindow::new()?;
    carry_over(closed, &window);
    if closed.get_window_maximized() {
        // Before the maximizing: the compositor asks the window for the size to come back to when it is restored.
        if let Some(normal) = normal {
            window.window().set_size(normal);
        }
        window.window().set_maximized(true);
    } else {
        window.window().set_size(closed.window().size().to_logical(closed.window().scale_factor()));
    }
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_property_of_the_markup_is_carried_over() {
        let markup = include_str!("../../ui/main_window.slint");
        let mut expected: Vec<String> = markup
            .lines()
            .filter_map(|line| line.strip_prefix("    in property <").or_else(|| line.strip_prefix("    in-out property <")))
            .filter_map(|rest| rest.split_once("> "))
            .map(|(_, name)| name.split([':', ';']).next().unwrap_or_default().replace('-', "_"))
            .filter(|name| name != "window_maximized")
            .collect();
        let mut carried: Vec<String> = CARRIED
            .iter()
            .map(|(get, set)| {
                let name = get.trim_start_matches("get_");
                assert_eq!(name, set.trim_start_matches("set_"));
                name.to_string()
            })
            .collect();
        expected.sort();
        carried.sort();
        assert!(expected.len() > 50, "the markup was not read: {expected:?}");
        assert_eq!(carried, expected);
    }

    #[test]
    fn a_successor_has_the_state_and_the_size_of_the_closed_window() {
        i_slint_backend_testing::init_no_event_loop();
        let closed = MainWindow::new().unwrap();
        closed.show().unwrap();
        closed.window().set_size(slint::LogicalSize::new(1000.0, 720.0));
        closed.set_save_button_enabled(true);
        closed.set_pressure_preset_value(5);
        closed.set_status_group_text("Статус".into());
        closed.hide().unwrap();

        let window = successor(&closed, None).unwrap();
        assert!(window.get_save_button_enabled());
        assert_eq!(window.get_pressure_preset_value(), 5);
        assert_eq!(window.get_status_group_text(), "Статус");
        assert_eq!(window.window().size(), closed.window().size());
    }

    #[test]
    fn a_successor_of_a_maximized_window_has_the_size_to_come_back_to() {
        i_slint_backend_testing::init_no_event_loop();
        let closed = MainWindow::new().unwrap();
        closed.show().unwrap();
        closed.window().set_size(slint::LogicalSize::new(1440.0, 900.0));
        closed.set_window_maximized(true);
        closed.hide().unwrap();

        let normal = slint::LogicalSize::new(900.0, 640.0);
        let window = successor(&closed, Some(normal)).unwrap();
        assert_eq!(window.window().size().to_logical(window.window().scale_factor()), normal);
    }
}
