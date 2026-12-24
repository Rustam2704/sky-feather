// BindingEditorWindow.xaml.cs
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use i_slint_backend_winit::winit::event::{ElementState, WindowEvent};
use i_slint_backend_winit::winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use i_slint_backend_winit::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use sky_feather_base::localization::t;
use sky_feather_base::{ActionKind, log};
use sky_feather_input::action_executor::{chord_is_valid, program_file};

use crate::window_owner::set_owner;
use crate::{BindingEditorWindow, MainWindow};

thread_local! {
    // WPF's ShowDialog() kept the window alive while it was open; a Slint window must be
    // owned by someone. The handle lives here until the next editor replaces it; a hidden
    // one is a closed one.
    static OPEN: RefCell<Option<BindingEditorWindow>> = const { RefCell::new(None) };
}

struct Choice {
    label: String,
    kind: ActionKind,
}

/// Why `value` cannot be saved for an action of `kind`; `None` when it can. A key chord
/// with a key the executor has no name for, or a program that is not there, would be saved and
/// then never fire. An empty program is the screenshot.
fn value_problem(kind: ActionKind, value: &str) -> Option<String> {
    match kind {
        ActionKind::Keys if !chord_is_valid(value) => Some(t("ChordInvalid")),
        ActionKind::ScreenClip if !value.trim().is_empty() && program_file(value).is_none() => Some(t("ProgramMissing")),
        _ => None,
    }
}

/// The line under the parameter. During capture the field holds the "press a shortcut"
/// placeholder, which is not judged: the line tells how to leave capture. Otherwise it is
/// the problem of `value` for an action of `kind`, or empty.
fn value_message(kind: Option<ActionKind>, value: &str, capturing: bool) -> String {
    if capturing {
        return t("CaptureAbortHint");
    }
    kind.and_then(|kind| value_problem(kind, value)).unwrap_or_default()
}

/// Shows the problem of the current action and parameter, if any (Save is disabled then).
fn refresh_value_problem(window: &BindingEditorWindow, choices: &[Choice]) {
    let kind = usize::try_from(window.get_action_type_index()).ok().and_then(|i| choices.get(i)).map(|c| c.kind);
    let message = value_message(kind, window.get_binding_value_text().trim(), window.get_capturing());
    window.set_value_error_text(message.into());
}

/// Closes the open editor as Cancel does: its owner is being hidden.
pub fn close() {
    let open = OPEN.with(|slot| slot.borrow().as_ref().map(ComponentHandle::clone_strong));
    if let Some(open) = open {
        let _ = open.hide();
    }
}

/// Brings the open editor along to `owner`, the window that took its owner's place, with what
/// was entered so far. It is shown anew: it may have been minimized together with its owner.
pub fn follow(owner: &MainWindow) {
    let open = OPEN.with(|slot| slot.borrow().as_ref().map(ComponentHandle::clone_strong));
    let Some(open) = open.filter(|open| open.window().is_visible()) else { return };
    let _ = open.hide();
    if let Err(err) = open.show() {
        log::write_err("UI", "Binding editor could not be shown", &err);
        return;
    }
    set_owner(&open, owner);
}

/// Opens the editor. `on_saved(name, kind, value)` runs when the user presses Save
/// (the `ResultName` / `ResultKind` / `ResultValue` of the original), then the window
/// hides. Cancel or closing the window hides it without calling `on_saved`.
/// The editor is an owned window of `owner`, so it stays above it.
pub fn show(
    owner: &MainWindow,
    target: &str,
    hint: &str,
    name: &str,
    kind: ActionKind,
    value: &str,
    on_saved: impl FnOnce(String, ActionKind, String) + 'static,
) {
    // `ShowDialog()` is modal: one editor at a time. A second request leaves the open one and its
    // unsaved edits alone; it is above its owner already.
    let already_open = OPEN.with(|slot| slot.borrow().as_ref().is_some_and(|open| open.window().is_visible()));
    if already_open {
        return;
    }
    let window = match BindingEditorWindow::new() {
        Ok(window) => window,
        Err(err) => {
            log::write_err("UI", "Binding editor creation failed", &err);
            return;
        }
    };
    window.set_window_title(t("Binding").into());
    window.set_name_label_text(t("Name").into());
    window.set_action_label_text(t("Action").into());
    window.set_browse_button_text(t("Browse").into());
    window.set_capture_button_text(t("Capture").into());
    window.set_cancel_button_text(t("Cancel").into());
    window.set_save_button_text(t("Save").into());
    window.set_target_title_text(target.into());
    window.set_hint_text(hint.into());

    let choices = Rc::new(vec![
        Choice { label: t("Disabled"), kind: ActionKind::None },
        Choice { label: t("Keys"), kind: ActionKind::Keys },
        Choice { label: t("Program"), kind: ActionKind::ScreenClip },
        Choice { label: t("RadialMenu"), kind: ActionKind::RadialMenu },
        Choice { label: t("RightClick"), kind: ActionKind::RightClick },
    ]);
    let labels: Vec<SharedString> = choices.iter().map(|c| c.label.as_str().into()).collect();
    window.set_action_type_items(ModelRc::new(VecModel::from(labels)));
    window.set_binding_name_text(name.into());
    window.set_binding_value_text(value.into());
    let selected = choices.iter().position(|c| c.kind == kind).unwrap_or(0);
    window.set_action_type_index(selected as i32);
    // Selecting the item raises SelectionChanged in WPF; do the same here.
    action_type_on_selection_changed(&window, &choices[selected]);
    refresh_value_problem(&window, &choices);
    let capture_previous = Rc::new(RefCell::new(None::<String>));
    let selected_kind = Rc::new(Cell::new(choices[selected].kind));

    let weak = window.as_weak();
    {
        let weak = weak.clone();
        let choices = Rc::clone(&choices);
        let capture_previous = Rc::clone(&capture_previous);
        let selected_kind = Rc::clone(&selected_kind);
        window.on_action_type_changed(move |index| {
            let Some(window) = weak.upgrade() else { return };
            if let Some(choice) = usize::try_from(index).ok().and_then(|i| choices.get(i)) {
                abort_capture(&window, &capture_previous);
                if selected_kind.replace(choice.kind) != choice.kind {
                    window.set_binding_value_text("".into());
                }
                action_type_on_selection_changed(&window, choice);
            }
            refresh_value_problem(&window, &choices);
        });
    }
    {
        let weak = weak.clone();
        let choices = Rc::clone(&choices);
        window.on_value_edited(move || {
            if let Some(window) = weak.upgrade() {
                refresh_value_problem(&window, &choices);
            }
        });
    }
    {
        let weak = weak.clone();
        window.on_browse_clicked(move || {
            let Some(window) = weak.upgrade() else { return };
            browse_on_click(&window);
        });
    }
    {
        let weak = weak.clone();
        let capture_previous = Rc::clone(&capture_previous);
        window.on_capture_clicked(move || {
            let Some(window) = weak.upgrade() else { return };
            capture_on_click(&window, &capture_previous);
        });
    }
    {
        let weak = weak.clone();
        let capture_previous = Rc::clone(&capture_previous);
        let held = Held::default();
        let ended_by = Cell::new(None);
        window.window().on_winit_window_event(move |_, event| match weak.upgrade() {
            Some(window) => on_window_event(&window, &held, &capture_previous, &ended_by, event),
            None => EventResult::Propagate,
        });
    }
    {
        let weak = weak.clone();
        window.on_cancel_clicked(move || {
            if let Some(window) = weak.upgrade() {
                let _ = window.hide();
            }
        });
    }
    {
        let weak = weak.clone();
        let on_saved = RefCell::new(Some(on_saved));
        window.on_save_clicked(move || {
            let Some(window) = weak.upgrade() else { return };
            if let Some((name, kind, value)) = save_on_click(&window, &choices) {
                let _ = window.hide();
                if let Some(on_saved) = on_saved.borrow_mut().take() {
                    on_saved(name, kind, value);
                }
            }
        });
    }

    if let Err(err) = window.show() {
        log::write_err("UI", "Binding editor could not be shown", &err);
        return;
    }
    set_owner(&window, owner);
    OPEN.with(|slot| *slot.borrow_mut() = Some(window));
}

fn action_type_on_selection_changed(window: &BindingEditorWindow, choice: &Choice) {
    let needs_value = matches!(choice.kind, ActionKind::Keys | ActionKind::ScreenClip);
    window.set_binding_value_enabled(needs_value);
    window.set_browse_button_visible(choice.kind == ActionKind::ScreenClip);
    window.set_capture_button_visible(choice.kind == ActionKind::Keys);
    let label = match choice.kind {
        ActionKind::Keys => t("KeyLabel"),
        ActionKind::ScreenClip => t("ProgramLabel"),
        _ => t("Parameter"),
    };
    window.set_value_label_text(label.into());
    window.set_capturing(false);
}

/// The file dialog is the desktop portal's own window. It names the editor as its parent, so it
/// stays above it, and one is open at a time.
/// No filter: a program on Linux has no extension to filter by.
fn browse_on_click(window: &BindingEditorWindow) {
    let weak = window.as_weak();
    let dialog = window
        .window()
        .with_winit_window(|editor| rfd::AsyncFileDialog::new().set_parent(editor))
        .unwrap_or_default();
    window.set_browse_button_enabled(false);
    let spawned = slint::spawn_local(async move {
        let file = dialog.pick_file().await;
        let Some(window) = weak.upgrade() else { return };
        window.set_browse_button_enabled(true);
        // The path belongs to the program action: with another one chosen meanwhile the field holds
        // something else.
        if let Some(file) = file.filter(|_| window.get_browse_button_visible()) {
            // The field's own change callback judges the new value.
            window.set_binding_value_text(file.path().to_string_lossy().as_ref().into());
            window.invoke_value_edited();
        }
    });
    if let Err(err) = spawned {
        window.set_browse_button_enabled(true);
        log::write_err("UI", "File dialog could not be opened", &err);
    }
}

fn capture_on_click(window: &BindingEditorWindow, previous: &RefCell<Option<String>>) {
    *previous.borrow_mut() = Some(window.get_binding_value_text().to_string());
    window.set_capturing(true);
    window.set_binding_value_text(t("PressShortcut").into());
    window.set_value_error_text(t("CaptureAbortHint").into());
    window.invoke_focus_value();
}

/// Ends capture with `value` in the field; the field's problem, if any, is shown again.
/// Capture exists for the Keys action only.
fn end_capture(window: &BindingEditorWindow, value: &str) {
    window.set_capturing(false);
    window.set_binding_value_text(value.into());
    window.set_value_error_text(value_problem(ActionKind::Keys, value.trim()).unwrap_or_default().into());
}

/// Leaves capture without a new chord: the value from before the capture comes back.
fn abort_capture(window: &BindingEditorWindow, previous: &RefCell<Option<String>>) {
    if window.get_capturing() {
        let value = previous.borrow_mut().take().unwrap_or_default();
        end_capture(window, &value);
    }
}

/// What a key press during capture does.
#[derive(Debug, PartialEq, Eq)]
enum CaptureKey {
    /// Plain Escape: leave capture and keep the old value.
    Abort,
    /// A modifier: wait for the key that follows.
    Wait,
    /// A key the chord table has no name for: the action could not send it.
    Unsupported,
    /// The chord is complete.
    Chord(String),
}

/// The modifier keys as the raw events of the window tell them.
#[derive(Default)]
struct Held {
    modifiers: Cell<ModifiersState>,
    /// The right Alt key itself is down. Where it is AltGr it is no `ALT` in `modifiers`.
    alt_right: Cell<bool>,
    /// The last press during capture was a modifier: its release ends the capture with the modifiers alone.
    alone: Cell<bool>,
}

fn is_modifier(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::ShiftLeft | KeyCode::ShiftRight | KeyCode::ControlLeft | KeyCode::ControlRight
            | KeyCode::AltLeft | KeyCode::AltRight | KeyCode::SuperLeft | KeyCode::SuperRight
    )
}

/// What the release of the modifier `code` completes when no other key was pressed with it.
fn capture_modifiers(code: KeyCode, held: ModifiersState) -> CaptureKey {
    // The system may have told already that this one is up; the right Alt counts only if it was an Alt.
    let released = match code {
        KeyCode::ShiftLeft | KeyCode::ShiftRight => ModifiersState::SHIFT,
        KeyCode::ControlLeft | KeyCode::ControlRight => ModifiersState::CONTROL,
        KeyCode::AltLeft => ModifiersState::ALT,
        KeyCode::SuperLeft | KeyCode::SuperRight => ModifiersState::SUPER,
        _ => ModifiersState::empty(),
    };
    let held = held | released;
    // KWin keeps the key of its own Meta shortcuts to itself and only the Meta key arrives here:
    // a lone WIN would be a chord nobody meant.
    if held.super_key() {
        return CaptureKey::Unsupported;
    }
    let parts = modifier_tokens(held);
    if parts.is_empty() { CaptureKey::Unsupported } else { CaptureKey::Chord(parts.join("+")) }
}

fn modifier_tokens(held: ModifiersState) -> Vec<&'static str> {
    [(held.control_key(), "CTRL"), (held.shift_key(), "SHIFT"), (held.alt_key(), "ALT"), (held.super_key(), "WIN")]
        .into_iter()
        .filter_map(|(down, token)| down.then_some(token))
        .collect()
}

fn capture_key(code: KeyCode, held: ModifiersState, alt_right: bool) -> CaptureKey {
    if code == KeyCode::Escape && held.is_empty() {
        return CaptureKey::Abort;
    }
    if is_modifier(code) {
        return CaptureKey::Wait;
    }
    // AltGr has no name in the chord table; without it the chord would be another one.
    if alt_right && !held.alt_key() {
        return CaptureKey::Unsupported;
    }
    let Some(token) = key_token(code) else { return CaptureKey::Unsupported };
    let mut parts = modifier_tokens(held);
    parts.push(&token);
    CaptureKey::Chord(parts.join("+"))
}

/// The `PreviewKeyDown` of the window, taken from winit's raw key events so that the
/// key is identified by its position on the keyboard — as the original's `Key` enum does —
/// and not by the character the current layout produces: the same physical Z gives
/// `CTRL+Z` on a Latin and on a Cyrillic layout, and the numpad keys stay distinct.
/// `ended_by` is the key that completed a capture until it is released: its auto-repeat
/// must neither type into the field nor act as the window's Enter/Escape.
fn on_window_event(
    window: &BindingEditorWindow,
    held: &Held,
    previous: &RefCell<Option<String>>,
    ended_by: &Cell<Option<KeyCode>>,
    event: &WindowEvent,
) -> EventResult {
    let code = match event {
        // A click anywhere or leaving the window ends capture, as Escape does.
        WindowEvent::Focused(false) | WindowEvent::MouseInput { .. } => {
            abort_capture(window, previous);
            if matches!(event, WindowEvent::Focused(false)) {
                // Its release will go to another window.
                held.alt_right.set(false);
            }
            return EventResult::Propagate;
        }
        WindowEvent::ModifiersChanged(changed) => {
            held.modifiers.set(changed.state());
            return EventResult::Propagate;
        }
        WindowEvent::KeyboardInput { event, .. } => {
            let PhysicalKey::Code(code) = event.physical_key else { return EventResult::Propagate };
            if code == KeyCode::AltRight {
                held.alt_right.set(event.state == ElementState::Pressed);
            }
            let from_capture = ended_by.get() == Some(code);
            if event.state == ElementState::Released {
                if from_capture {
                    ended_by.set(None);
                    return EventResult::PreventDefault;
                }
                if window.get_capturing() && is_modifier(code) && held.alone.take() {
                    match capture_modifiers(code, held.modifiers.get()) {
                        CaptureKey::Chord(chord) => {
                            previous.borrow_mut().take();
                            end_capture(window, &chord);
                        }
                        _ => window.set_value_error_text(t("CaptureUnsupported").into()),
                    }
                }
                return EventResult::Propagate;
            }
            if event.repeat {
                return if window.get_capturing() || from_capture { EventResult::PreventDefault } else { EventResult::Propagate };
            }
            code
        }
        _ => return EventResult::Propagate,
    };
    if !window.get_capturing() {
        // Outside capture the keys belong to the focused control: the open action list takes
        // Enter / Escape, a focused button its Enter. `IsDefault` / `IsCancel` of the original
        // are the window's own key scope (binding_editor_window.slint), reached by what no
        // control took.
        return EventResult::Propagate;
    }
    let key = capture_key(code, held.modifiers.get(), held.alt_right.get());
    held.alone.set(key == CaptureKey::Wait);
    match key {
        CaptureKey::Abort => {
            abort_capture(window, previous);
            ended_by.set(Some(code));
        }
        CaptureKey::Wait => {}
        CaptureKey::Unsupported => window.set_value_error_text(t("CaptureUnsupported").into()),
        CaptureKey::Chord(chord) => {
            previous.borrow_mut().take();
            end_capture(window, &chord);
            ended_by.set(Some(code));
        }
    }
    EventResult::PreventDefault
}

/// The chord-table name of a key (`KeyToken`); `None` for modifiers and for keys the
/// table of `action_executor` has no name for.
fn key_token(code: KeyCode) -> Option<String> {
    const LETTERS: [KeyCode; 26] = [
        KeyCode::KeyA, KeyCode::KeyB, KeyCode::KeyC, KeyCode::KeyD, KeyCode::KeyE, KeyCode::KeyF, KeyCode::KeyG,
        KeyCode::KeyH, KeyCode::KeyI, KeyCode::KeyJ, KeyCode::KeyK, KeyCode::KeyL, KeyCode::KeyM, KeyCode::KeyN,
        KeyCode::KeyO, KeyCode::KeyP, KeyCode::KeyQ, KeyCode::KeyR, KeyCode::KeyS, KeyCode::KeyT, KeyCode::KeyU,
        KeyCode::KeyV, KeyCode::KeyW, KeyCode::KeyX, KeyCode::KeyY, KeyCode::KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [
        KeyCode::Digit0, KeyCode::Digit1, KeyCode::Digit2, KeyCode::Digit3, KeyCode::Digit4,
        KeyCode::Digit5, KeyCode::Digit6, KeyCode::Digit7, KeyCode::Digit8, KeyCode::Digit9,
    ];
    const NUMPAD: [KeyCode; 10] = [
        KeyCode::Numpad0, KeyCode::Numpad1, KeyCode::Numpad2, KeyCode::Numpad3, KeyCode::Numpad4,
        KeyCode::Numpad5, KeyCode::Numpad6, KeyCode::Numpad7, KeyCode::Numpad8, KeyCode::Numpad9,
    ];
    const FUNCTION: [KeyCode; 24] = [
        KeyCode::F1, KeyCode::F2, KeyCode::F3, KeyCode::F4, KeyCode::F5, KeyCode::F6, KeyCode::F7, KeyCode::F8,
        KeyCode::F9, KeyCode::F10, KeyCode::F11, KeyCode::F12, KeyCode::F13, KeyCode::F14, KeyCode::F15, KeyCode::F16,
        KeyCode::F17, KeyCode::F18, KeyCode::F19, KeyCode::F20, KeyCode::F21, KeyCode::F22, KeyCode::F23, KeyCode::F24,
    ];
    const NAMED: [(KeyCode, &str); 32] = [
        (KeyCode::Escape, "ESC"),
        (KeyCode::Backspace, "BACKSPACE"),
        (KeyCode::Enter, "ENTER"),
        (KeyCode::NumpadEnter, "ENTER"),
        (KeyCode::Space, "SPACE"),
        (KeyCode::Tab, "TAB"),
        (KeyCode::PageUp, "PAGEUP"),
        (KeyCode::PageDown, "PAGEDOWN"),
        (KeyCode::Delete, "DELETE"),
        (KeyCode::Insert, "INSERT"),
        (KeyCode::Home, "HOME"),
        (KeyCode::End, "END"),
        (KeyCode::ArrowLeft, "LEFT"),
        (KeyCode::ArrowUp, "UP"),
        (KeyCode::ArrowRight, "RIGHT"),
        (KeyCode::ArrowDown, "DOWN"),
        (KeyCode::Equal, "OEM_PLUS"),
        (KeyCode::Minus, "OEM_MINUS"),
        (KeyCode::Comma, "OEM_COMMA"),
        (KeyCode::Period, "OEM_PERIOD"),
        (KeyCode::Semicolon, ";"),
        (KeyCode::Quote, "'"),
        (KeyCode::BracketLeft, "["),
        (KeyCode::BracketRight, "]"),
        (KeyCode::Backslash, "\\"),
        (KeyCode::Slash, "/"),
        (KeyCode::Backquote, "`"),
        (KeyCode::NumpadAdd, "NUM_ADD"),
        (KeyCode::NumpadSubtract, "NUM_SUBTRACT"),
        (KeyCode::NumpadMultiply, "NUM_MULTIPLY"),
        (KeyCode::NumpadDivide, "NUM_DIVIDE"),
        (KeyCode::PrintScreen, "PRINT"),
    ];
    let position = |keys: &[KeyCode]| keys.iter().position(|key| *key == code);
    if let Some(index) = position(&LETTERS) {
        return Some(char::from(b'A' + index as u8).to_string());
    }
    if let Some(index) = position(&DIGITS) {
        return Some(index.to_string());
    }
    if let Some(index) = position(&NUMPAD) {
        return Some(format!("NUM{index}"));
    }
    if let Some(index) = position(&FUNCTION) {
        return Some(format!("F{}", index + 1));
    }
    NAMED.iter().find(|(key, _)| *key == code).map(|(_, token)| (*token).to_string())
}

/// The Save handler: `(ResultName, ResultKind, ResultValue)`, or `None` when nothing is selected.
fn save_on_click(window: &BindingEditorWindow, choices: &[Choice]) -> Option<(String, ActionKind, String)> {
    let choice = usize::try_from(window.get_action_type_index()).ok().and_then(|i| choices.get(i))?;
    let typed = window.get_binding_name_text();
    let name = if typed.trim().is_empty() { choice.label.clone() } else { typed.trim().to_string() };
    let value = window.get_binding_value_text().trim().to_string();
    // Save is disabled while the value has a problem; Enter reaches this too.
    if value_problem(choice.kind, &value).is_some() {
        return None;
    }
    Some((name, choice.kind, value))
}

#[cfg(test)]
mod tests {
    use i_slint_backend_testing::ElementHandle;

    use super::*;

    #[test]
    fn a_chord_with_an_unknown_key_cannot_be_saved() {
        assert!(value_problem(ActionKind::Keys, "Ctrl+Hyper").is_some());
        assert!(value_problem(ActionKind::Keys, "").is_some());
        assert!(value_problem(ActionKind::Keys, "Ctrl+Z").is_none());
        assert!(value_problem(ActionKind::Keys, "Alt+RMB").is_none());
    }

    #[test]
    fn capture_keys_build_a_chord_or_say_why_not() {
        let key = |code, held| capture_key(code, held, false);
        let none = ModifiersState::empty();
        assert_eq!(key(KeyCode::Escape, none), CaptureKey::Abort);
        assert_eq!(key(KeyCode::Escape, ModifiersState::CONTROL), CaptureKey::Chord("CTRL+ESC".into()));
        assert_eq!(key(KeyCode::ShiftLeft, ModifiersState::SHIFT), CaptureKey::Wait);
        assert_eq!(key(KeyCode::MediaPlayPause, none), CaptureKey::Unsupported);
        assert_eq!(key(KeyCode::KeyZ, ModifiersState::CONTROL | ModifiersState::SHIFT), CaptureKey::Chord("CTRL+SHIFT+Z".into()));
        assert_eq!(key(KeyCode::F5, none), CaptureKey::Chord("F5".into()));
        // The right Alt is an Alt, or AltGr, which no chord can hold.
        assert_eq!(capture_key(KeyCode::KeyE, ModifiersState::ALT, true), CaptureKey::Chord("ALT+E".into()));
        assert_eq!(capture_key(KeyCode::KeyE, none, true), CaptureKey::Unsupported);
    }

    #[test]
    fn what_capture_writes_is_a_chord_the_button_can_send() {
        use KeyCode::*;
        for code in [Semicolon, Quote, BracketLeft, BracketRight, Backslash, Slash, Backquote, Equal, Minus, Comma, Period, Digit1, Numpad5, F12] {
            let CaptureKey::Chord(chord) = capture_key(code, ModifiersState::CONTROL, false) else { panic!("{code:?}") };
            assert!(value_problem(ActionKind::Keys, &chord).is_none(), "{chord}");
        }
    }

    #[test]
    fn modifiers_released_without_another_key_are_the_chord() {
        let none = ModifiersState::empty();
        assert_eq!(capture_modifiers(KeyCode::ShiftLeft, none), CaptureKey::Chord("SHIFT".into()));
        assert_eq!(capture_modifiers(KeyCode::ShiftLeft, ModifiersState::CONTROL), CaptureKey::Chord("CTRL+SHIFT".into()));
        assert_eq!(capture_modifiers(KeyCode::AltRight, ModifiersState::ALT), CaptureKey::Chord("ALT".into()));
        assert_eq!(capture_modifiers(KeyCode::AltRight, none), CaptureKey::Unsupported);
        assert_eq!(capture_modifiers(KeyCode::SuperLeft, none), CaptureKey::Unsupported);
    }

    #[test]
    fn capture_shows_the_abort_hint_not_a_verdict_on_the_placeholder() {
        let placeholder = t("PressShortcut");
        assert_eq!(value_message(Some(ActionKind::Keys), &placeholder, true), t("CaptureAbortHint"));
        assert_eq!(value_message(Some(ActionKind::Keys), &placeholder, false), t("ChordInvalid"));
        assert_eq!(value_message(Some(ActionKind::Keys), "Ctrl+Z", false), "");
        assert_eq!(value_message(None, "", false), "");
    }

    #[test]
    fn a_program_must_be_a_file_and_none_is_the_screenshot() {
        assert!(value_problem(ActionKind::ScreenClip, "").is_none());
        assert!(value_problem(ActionKind::ScreenClip, "/bin/sh").is_none());
        assert!(value_problem(ActionKind::ScreenClip, "krita").is_some());
        assert!(value_problem(ActionKind::ScreenClip, "/bin").is_some());
    }

    #[test]
    fn other_actions_have_no_value_to_check() {
        assert!(value_problem(ActionKind::RightClick, "").is_none());
        assert!(value_problem(ActionKind::None, "").is_none());
    }

    #[test]
    fn capture_disables_save_and_an_abort_brings_the_old_value_back() {
        // The physical Escape or chord during capture arrives as raw winit events, which the testing
        // backend does not have; this covers what `capture_on_click` and `abort_capture` leave on screen.
        i_slint_backend_testing::init_no_event_loop();
        let window = BindingEditorWindow::new().unwrap();
        window.set_save_button_text("Save".into());
        window.set_binding_value_text("Ctrl+Z".into());
        window.show().unwrap();
        let hint = t("CaptureAbortHint");
        let hint_shown = || ElementHandle::find_by_accessible_label(&window, &hint).next().is_some();
        let save_enabled = || ElementHandle::find_by_accessible_label(&window, "Save").next().expect("Save").accessible_enabled();
        let previous = RefCell::new(None);
        assert!(!hint_shown());
        assert_eq!(save_enabled(), Some(true));

        capture_on_click(&window, &previous);
        assert!(hint_shown());
        assert_eq!(save_enabled(), Some(false));

        abort_capture(&window, &previous);
        assert_eq!(window.get_binding_value_text(), "Ctrl+Z");
        assert!(!hint_shown());
        assert_eq!(save_enabled(), Some(true));
    }
}
