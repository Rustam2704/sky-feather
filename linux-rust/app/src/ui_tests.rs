//! Tests of the markup's pointer, wheel and keyboard behaviour on Slint's testing backend (no compositor).
//! They use the component alone: `MainWindowLogic` opens devices.
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::{ElementHandle, init_no_event_loop, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, ModelRc, VecModel};

use crate::{BindingEditorWindow, ConfirmDialog, MainWindow, PenLine};

/// Lets `changed` handlers and animations run.
fn settle() {
    mock_elapsed_time(Duration::from_millis(300));
}

fn main_window(width: f32, height: f32) -> MainWindow {
    init_no_event_loop();
    open_main_window(width, height)
}

/// One more window on the platform `main_window` set up: it can be initialised only once per test.
fn open_main_window(width: f32, height: f32) -> MainWindow {
    let window = MainWindow::new().unwrap();
    window.show().unwrap();
    window.window().set_size(LogicalSize::new(width, height));
    settle();
    window
}

fn move_to(window: &MainWindow, position: LogicalPosition) {
    window.window().dispatch_event(WindowEvent::PointerMoved { position });
    settle();
}

fn centre(element: &ElementHandle) -> LogicalPosition {
    let (position, size) = (element.absolute_position(), element.size());
    LogicalPosition::new(position.x + size.width / 2.0, position.y + size.height / 2.0)
}

fn element(window: &MainWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(window, label).next().unwrap_or_else(|| panic!("no element '{label}'"))
}

fn selected_rows(window: &MainWindow) -> Vec<String> {
    ElementHandle::find_by_element_type_name(window, "SfMenuItem")
        .filter(|row| row.accessible_item_selected() == Some(true))
        .map(|row| row.accessible_label().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn a_menu_row_is_selected_only_under_the_pointer_or_the_keyboard_cursor() {
    let window = main_window(900.0, 900.0);
    window.set_settings_button_tooltip("Settings".into());
    settle();
    let gear = element(&window, "Settings");
    gear.invoke_accessible_default_action();
    settle();

    // Elements in a popup report positions relative to it. The gear is at the bottom, so the
    // menu opens above it: 4 px of gap, and 3 px of padding below the last row.
    let height = ElementHandle::find_by_element_type_name(&window, "SfMenuItem")
        .map(|row| row.absolute_position().y + row.size().height)
        .fold(0.0, f32::max)
        + 3.0;
    let origin = gear.absolute_position();
    let inside = centre(&element(&window, "EN"));
    let row = LogicalPosition::new(origin.x + inside.x, origin.y - 4.0 - height + inside.y);
    move_to(&window, row);
    assert_eq!(selected_rows(&window), ["EN"]);

    move_to(&window, LogicalPosition::new(890.0, 10.0));
    assert_eq!(selected_rows(&window), Vec::<String>::new(), "the pointer left the menu");

    move_to(&window, row);
    window.window().dispatch_event(WindowEvent::KeyPressed { text: Key::DownArrow.into() });
    settle();
    assert_eq!(selected_rows(&window), ["UA"]);
}

fn pens(count: usize) -> ModelRc<PenLine> {
    let lines: Vec<PenLine> = (1..=count).map(|n| PenLine { text: format!("pen {n}").into(), ..Default::default() }).collect();
    ModelRc::new(VecModel::from(lines))
}

/// The scroll area of the detected pens: the one 46 px high.
fn pen_area(window: &MainWindow) -> ElementHandle {
    ElementHandle::find_by_element_type_name(window, "SfScrollArea")
        .find(|area| area.size().height == 46.0)
        .expect("the pen list's scroll area")
}

fn wheel_down(element: &ElementHandle) {
    element.scroll(0.0, -30.0);
    settle();
}

#[test]
fn the_wheel_over_a_pen_list_that_fits_scrolls_the_page() {
    let window = main_window(900.0, 400.0);
    window.set_pen_list(pens(1));
    settle();
    let before = pen_area(&window).absolute_position().y;
    wheel_down(&pen_area(&window));
    assert!(pen_area(&window).absolute_position().y < before, "the page did not move");
}

#[test]
fn the_wheel_over_a_long_pen_list_scrolls_the_list_only() {
    let window = main_window(900.0, 400.0);
    window.set_pen_list(pens(10));
    settle();
    let page = pen_area(&window).absolute_position().y;
    let line = element(&window, "pen 3").absolute_position().y;
    wheel_down(&pen_area(&window));
    assert!(element(&window, "pen 3").absolute_position().y < line, "the list did not move");
    assert_eq!(pen_area(&window).absolute_position().y, page, "the page moved");
}

/// What the callbacks fired, in order.
type Calls = Rc<RefCell<Vec<String>>>;

fn record(calls: &Calls, name: &'static str) -> impl Fn() + 'static {
    let calls = calls.clone();
    move || calls.borrow_mut().push(name.to_string())
}

fn taken(calls: &Calls) -> Vec<String> {
    calls.take()
}

fn press(component: &impl ComponentHandle, key: impl Into<slint::SharedString>) {
    let text = key.into();
    component.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    component.window().dispatch_event(WindowEvent::KeyReleased { text });
    settle();
}

fn tab(component: &impl ComponentHandle, times: usize) {
    for _ in 0..times {
        press(component, Key::Tab);
    }
}

fn menu_is_open(window: &MainWindow) -> bool {
    ElementHandle::find_by_element_type_name(window, "SfMenuItem").next().is_some()
}

fn record_main_window(window: &MainWindow) -> Calls {
    let calls = Calls::default();
    window.on_minimize_window_clicked(record(&calls, "minimize"));
    window.on_maximize_window_clicked(record(&calls, "maximize"));
    window.on_close_window_clicked(record(&calls, "close"));
    window.on_rescan_pens_clicked(record(&calls, "refresh"));
    window.on_pressure_mode_toggled(record(&calls, "pressure toggle"));
    window.on_lower_binding_clicked(record(&calls, "lower"));
    window.on_lower_hold_clicked(record(&calls, "lower hold"));
    window.on_upper_binding_clicked(record(&calls, "upper"));
    window.on_upper_hold_clicked(record(&calls, "upper hold"));
    window.on_auto_start_toggle_changed(record(&calls, "auto start"));
    window.on_save_clicked(record(&calls, "save"));
    window.on_hide_clicked(record(&calls, "hide"));
    let languages = calls.clone();
    window.on_language_selected(move |id| languages.borrow_mut().push(format!("language {id}")));
    calls
}

#[test]
fn tab_walks_the_main_window_in_its_visual_order_and_back() {
    let window = main_window(900.0, 900.0);
    window.set_pressure_mode_toggle_enabled(true);
    window.set_pressure_editor_panel_enabled(true);
    window.set_save_button_enabled(true);
    settle();
    let calls = record_main_window(&window);

    let mut order = Vec::new();
    for _ in 0..14 {
        press(&window, Key::Tab);
        press(&window, Key::Space);
        if menu_is_open(&window) {
            order.push("gear".to_string());
            press(&window, Key::Escape);
            assert!(!menu_is_open(&window));
        } else {
            let fired = taken(&calls);
            assert!(fired.len() <= 1, "one press, {fired:?}");
            // The std Slider takes no Space: its stop fires nothing.
            order.push(fired.into_iter().next().unwrap_or_else(|| "(slider)".to_string()));
        }
    }
    assert_eq!(
        order,
        [
            "minimize", "maximize", "close", "refresh", "pressure toggle", "(slider)", "lower", "lower hold", "upper",
            "upper hold", "auto start", "gear", "save", "hide",
        ]
    );

    press(&window, Key::Backtab);
    press(&window, Key::Space);
    assert_eq!(taken(&calls), ["save"], "Shift+Tab goes back one");
}

#[test]
fn space_enter_and_a_click_each_press_a_button_once() {
    let window = main_window(900.0, 900.0);
    let calls = record_main_window(&window);
    tab(&window, 4);
    press(&window, Key::Space);
    assert_eq!(taken(&calls), ["refresh"]);
    press(&window, Key::Return);
    assert_eq!(taken(&calls), ["refresh"]);

    let position = centre(&element(&window, "Refresh"));
    move_to(&window, position);
    window.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    settle();
    assert_eq!(taken(&calls), ["refresh"]);
}

#[test]
fn a_button_disabled_while_focused_ignores_the_keys_and_tab_skips_it() {
    let window = main_window(900.0, 900.0);
    let calls = record_main_window(&window);
    tab(&window, 6);
    press(&window, Key::Space);
    assert_eq!(taken(&calls), ["lower hold"]);
    window.set_lower_binding_button_enabled(false);
    settle();
    press(&window, Key::Space);
    press(&window, Key::Return);
    assert_eq!(taken(&calls), Vec::<String>::new());

    // Both lower buttons are disabled: after Refresh comes the upper one.
    let window = open_main_window(900.0, 900.0);
    let calls = record_main_window(&window);
    window.set_lower_binding_button_enabled(false);
    settle();
    tab(&window, 5);
    press(&window, Key::Space);
    assert_eq!(taken(&calls), ["upper"]);
}

#[test]
fn a_toggle_disabled_while_focused_ignores_the_keys_and_tab_skips_it() {
    let window = main_window(900.0, 900.0);
    let calls = record_main_window(&window);
    window.set_pressure_mode_toggle_enabled(true);
    settle();
    tab(&window, 5);
    press(&window, Key::Space);
    assert_eq!(taken(&calls), ["pressure toggle"]);
    window.set_pressure_mode_toggle_enabled(false);
    settle();
    press(&window, Key::Space);
    press(&window, Key::Return);
    assert_eq!(taken(&calls), Vec::<String>::new());
    assert!(window.get_pressure_mode_toggle_checked(), "the disabled toggle flipped");

    let window = open_main_window(900.0, 900.0);
    let calls = record_main_window(&window);
    tab(&window, 5);
    press(&window, Key::Space);
    assert_eq!(taken(&calls), ["lower"]);
}

#[test]
fn the_gear_menu_works_from_the_keyboard_and_gives_the_focus_back() {
    let window = main_window(900.0, 900.0);
    let calls = record_main_window(&window);
    window.set_sync_menu_item_enabled(false);
    settle();
    // Min, max, close, refresh, four side buttons, auto start, gear.
    tab(&window, 10);
    press(&window, Key::Space);
    assert!(menu_is_open(&window));

    let walk = |key: Key, steps: usize| -> Vec<String> {
        (0..steps)
            .map(|_| {
                press(&window, key);
                selected_rows(&window).join("+")
            })
            .collect()
    };
    assert_eq!(
        walk(Key::DownArrow, 6),
        ["Check for updates", "System title bar", "EN", "UA", "RU", "Check for updates"]
    );
    assert_eq!(walk(Key::UpArrow, 3), ["RU", "UA", "EN"]);

    press(&window, Key::Return);
    assert_eq!(taken(&calls), ["language EN"]);
    assert!(!menu_is_open(&window));

    // The focus is on the gear again: Space opens the menu, Escape closes it without a choice.
    press(&window, Key::Space);
    assert!(menu_is_open(&window));
    press(&window, Key::DownArrow);
    press(&window, Key::Escape);
    assert!(!menu_is_open(&window));
    assert_eq!(taken(&calls), Vec::<String>::new());
    press(&window, Key::Space);
    assert!(menu_is_open(&window), "the focus did not come back to the gear");
}

#[test]
fn the_confirm_dialog_answers_once_per_key() {
    init_no_event_loop();
    let dialog = ConfirmDialog::new().unwrap();
    dialog.show().unwrap();
    settle();
    let calls = Calls::default();
    let answers = calls.clone();
    dialog.on_answered(move |yes| answers.borrow_mut().push(format!("answered({yes})")));

    press(&dialog, Key::Return);
    assert_eq!(taken(&calls), ["answered(true)"]);
    press(&dialog, Key::Escape);
    assert_eq!(taken(&calls), ["answered(false)"]);
    press(&dialog, Key::Tab);
    press(&dialog, Key::Return);
    assert_eq!(taken(&calls), ["answered(false)"]);
}

fn binding_editor() -> (BindingEditorWindow, Calls) {
    init_no_event_loop();
    let editor = BindingEditorWindow::new().unwrap();
    editor.set_capture_button_visible(true);
    editor.set_action_type_items(ModelRc::new(VecModel::from(vec!["first".into(), "second".into()])));
    editor.set_action_type_index(0);
    editor.show().unwrap();
    settle();
    let calls = Calls::default();
    editor.on_cancel_clicked(record(&calls, "cancel"));
    editor.on_save_clicked(record(&calls, "save"));
    editor.on_browse_clicked(record(&calls, "browse"));
    editor.on_capture_clicked(record(&calls, "capture"));
    let actions = calls.clone();
    editor.on_action_type_changed(move |index| actions.borrow_mut().push(format!("action {index}")));
    (editor, calls)
}

fn list_is_open(editor: &BindingEditorWindow) -> bool {
    ElementHandle::find_by_element_type_name(editor, "SfMenuItem").next().is_some()
}

#[test]
fn enter_and_escape_in_the_binding_editor_save_and_cancel() {
    let (editor, calls) = binding_editor();
    // As opened (no control focused), then from the name field.
    for focus_the_name in [false, true] {
        if focus_the_name {
            press(&editor, Key::Tab);
        }
        press(&editor, Key::Return);
        assert_eq!(taken(&calls), ["save"]);
        editor.set_value_error_text("bad".into());
        press(&editor, Key::Return);
        assert_eq!(taken(&calls), Vec::<String>::new(), "saved with a value error");
        editor.set_value_error_text("".into());
        editor.set_capturing(true);
        press(&editor, Key::Return);
        assert_eq!(taken(&calls), Vec::<String>::new(), "saved while capturing");
        editor.set_capturing(false);
        press(&editor, Key::Escape);
        assert_eq!(taken(&calls), ["cancel"]);
    }
}

#[test]
fn tab_reaches_every_control_of_the_binding_editor() {
    let (editor, calls) = binding_editor();
    press(&editor, Key::Tab);
    press(&editor, "n");
    assert_eq!(editor.get_binding_name_text(), "n");

    press(&editor, Key::Tab);
    press(&editor, Key::DownArrow);
    assert!(list_is_open(&editor));
    press(&editor, Key::DownArrow);
    press(&editor, Key::Return);
    assert!(!list_is_open(&editor));
    assert_eq!(taken(&calls), ["action 1"]);
    press(&editor, Key::DownArrow);
    press(&editor, Key::Escape);
    assert!(!list_is_open(&editor));
    assert_eq!(taken(&calls), Vec::<String>::new(), "Escape in the list reached the editor");

    press(&editor, Key::Tab);
    press(&editor, "v");
    assert_eq!(editor.get_binding_value_text(), "v");

    for button in ["browse", "capture", "cancel", "save"] {
        press(&editor, Key::Tab);
        press(&editor, Key::Space);
        assert_eq!(taken(&calls), [button]);
    }
}

/// A language change replaces the texts of a window that is on screen already.
#[test]
fn titles_and_buttons_take_the_width_of_a_new_text() {
    let window = main_window(1200.0, 900.0);
    window.set_status_group_text("Status".into());
    window.set_refresh_pens_button_text("Refresh".into());
    settle();
    let widths = |title: &str, button: &str| (element(&window, title).size().width, element(&window, button).size().width);
    let (title, button) = widths("Status", "Refresh");
    window.set_status_group_text("Status in a longer language".into());
    window.set_refresh_pens_button_text("Refresh in a longer language".into());
    settle();
    let (new_title, new_button) = widths("Status in a longer language", "Refresh in a longer language");
    assert!(new_title > title && new_button > button, "title {title} -> {new_title}, button {button} -> {new_button}");
}

/// A long name on one side button does not take the row from the button beside it.
#[test]
fn the_two_side_buttons_of_a_row_share_it_equally() {
    let window = main_window(900.0, 696.0);
    let (long, short) = ("Lower · SHORT:\nA name far longer than the half of the row that its button has", "Lower · LONG:\nDisabled");
    window.set_lower_binding_button_text(long.into());
    window.set_lower_hold_button_text(short.into());
    settle();
    let (long, short) = (element(&window, long).size().width, element(&window, short).size().width);
    assert!((long - short).abs() < 1.0 && short > 100.0, "the button with the long name is {long} wide, the one beside it {short}");
}

/// A main window with a usable pressure slider at preset 3, and the presets it reports. As the program does,
/// the handler shows the reported preset as text.
fn pressure_window() -> (MainWindow, Calls) {
    let window = main_window(900.0, 900.0);
    window.set_pressure_editor_panel_enabled(true);
    settle();
    let calls = Calls::default();
    let presets = calls.clone();
    let weak = window.as_weak();
    window.on_pressure_preset_changed(move |preset| {
        presets.borrow_mut().push(preset.to_string());
        weak.unwrap().set_pressure_value_text(preset.to_string().into());
    });
    (window, calls)
}

fn preset_slider(window: &MainWindow) -> ElementHandle {
    ElementHandle::find_by_element_type_name(window, "Slider").next().expect("the pressure slider")
}

fn slider_value(window: &MainWindow) -> String {
    preset_slider(window).accessible_value().expect("the slider's value").to_string()
}

/// The left button goes down `from` px under the slider's top, passes the `moves` and is released at the last.
/// The slider is 130 px high with a 20 px thumb: the thumb of preset 3 covers 55..75, a notch is 18 px of drag.
fn drag_slider(window: &MainWindow, from: f32, moves: &[f32]) {
    let slider = preset_slider(window);
    let (origin, size) = (slider.absolute_position(), slider.size());
    let at = |y: f32| LogicalPosition::new(origin.x + size.width / 2.0, origin.y + y);
    let mut position = at(from);
    move_to(window, position);
    window.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    settle();
    for &y in moves {
        position = at(y);
        move_to(window, position);
    }
    window.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    settle();
}

#[test]
fn a_drag_or_click_that_rounds_to_the_present_preset_reports_nothing_and_rests_on_the_notch() {
    let (window, calls) = pressure_window();
    drag_slider(&window, 65.0, &[60.0]);
    assert_eq!(slider_value(&window), "3", "after the drag");
    // The track just above the thumb.
    drag_slider(&window, 54.5, &[]);
    assert_eq!(slider_value(&window), "3", "after the click");
    assert_eq!(taken(&calls), Vec::<String>::new());
}

#[test]
fn a_drag_or_click_to_another_preset_reports_it_once_and_rests_on_the_notch() {
    let (window, calls) = pressure_window();
    drag_slider(&window, 65.0, &[45.0, 44.0]);
    assert_eq!(slider_value(&window), "4");
    assert_eq!(taken(&calls), ["4"]);
    drag_slider(&window, 22.0, &[]);
    assert_eq!(slider_value(&window), "5");
    assert_eq!(taken(&calls), ["5"]);
}

#[test]
fn after_a_curve_of_system_settings_choosing_the_last_preset_is_reported_once() {
    let (window, calls) = pressure_window();
    window.set_pressure_value_text("—".into());
    settle();
    drag_slider(&window, 65.0, &[60.0, 58.0]);
    assert_eq!(slider_value(&window), "3");
    assert_eq!(taken(&calls), ["3"]);
}
