// BindingEditorWindow.xaml.cs
use std::cell::RefCell;
use std::rc::Rc;

use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use sky_feather_base::localization::t;
use sky_feather_base::{ActionKind, log};

use crate::BindingEditorWindow;

thread_local! {
    // WPF's ShowDialog() kept the window alive while it was open; a Slint window must be
    // owned by someone. The handle lives here until the next editor replaces it.
    static OPEN: RefCell<Option<BindingEditorWindow>> = const { RefCell::new(None) };
}

struct Choice {
    label: String,
    kind: ActionKind,
}

/// Opens the editor. `on_saved(name, kind, value)` runs when the user presses Save
/// (the `ResultName` / `ResultKind` / `ResultValue` of the original), then the window
/// hides. Cancel or closing the window hides it without calling `on_saved`.
pub fn show(
    target: &str,
    name: &str,
    kind: ActionKind,
    value: &str,
    on_saved: impl FnOnce(String, ActionKind, String) + 'static,
) {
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

    let choices = Rc::new(vec![
        Choice { label: t("Disabled"), kind: ActionKind::None },
        Choice { label: t("Keys"), kind: ActionKind::Keys },
        Choice { label: t("Program"), kind: ActionKind::ScreenClip },
        Choice { label: "Radial Menu".to_string(), kind: ActionKind::RadialMenu },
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

    let weak = window.as_weak();
    {
        let weak = weak.clone();
        let choices = Rc::clone(&choices);
        window.on_action_type_changed(move |index| {
            let Some(window) = weak.upgrade() else { return };
            if let Some(choice) = usize::try_from(index).ok().and_then(|i| choices.get(i)) {
                action_type_on_selection_changed(&window, choice);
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
        window.on_capture_clicked(move || {
            let Some(window) = weak.upgrade() else { return };
            capture_on_click(&window);
        });
    }
    {
        let weak = weak.clone();
        window.on_key_captured(move |event| {
            let Some(window) = weak.upgrade() else { return false };
            // The markup only calls this while capturing; reject (not handled) otherwise.
            if !window.get_capturing() {
                return false;
            }
            let text = event.text.as_str();
            binding_value_on_key_down(
                &window,
                text,
                event.modifiers.control,
                event.modifiers.shift,
                event.modifiers.alt,
                event.modifiers.meta,
            )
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

fn browse_on_click(window: &BindingEditorWindow) {
    let picked = rfd::FileDialog::new().add_filter("All files", &["*"]).pick_file();
    if let Some(path) = picked {
        window.set_binding_value_text(path.to_string_lossy().as_ref().into());
    }
}

fn capture_on_click(window: &BindingEditorWindow) {
    window.set_capturing(true);
    window.set_binding_value_text(t("PressShortcut").into());
    window.invoke_focus_value();
}

/// The `PreviewKeyDown` of the value field while capturing. Returns true when the key
/// was handled (swallowed).
fn binding_value_on_key_down(
    window: &BindingEditorWindow,
    text: &str,
    control: bool,
    shift: bool,
    alt: bool,
    windows: bool,
) -> bool {
    // A pure modifier press waits for the key that follows.
    if is_modifier_key(text) {
        return true;
    }
    let Some(token) = key_token(text) else {
        return true;
    };
    let mut parts: Vec<String> = Vec::new();
    if control {
        parts.push("CTRL".to_string());
    }
    if shift {
        parts.push("SHIFT".to_string());
    }
    if alt {
        parts.push("ALT".to_string());
    }
    if windows {
        parts.push("WIN".to_string());
    }
    parts.push(token);
    window.set_binding_value_text(parts.join("+").into());
    window.set_capturing(false);
    true
}

fn is_modifier_key(text: &str) -> bool {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    [Key::Shift, Key::ShiftR, Key::Control, Key::ControlR, Key::Alt, Key::AltGr, Key::Meta, Key::MetaR]
        .into_iter()
        .any(|key| c == char::from(key))
}

fn key_token(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return Some(text.to_uppercase());
    }
    const NAMED: [(Key, &str); 15] = [
        (Key::Escape, "ESC"),
        (Key::Backspace, "BACKSPACE"),
        (Key::Return, "ENTER"),
        (Key::Space, "SPACE"),
        (Key::PageUp, "PAGEUP"),
        (Key::PageDown, "PAGEDOWN"),
        (Key::Delete, "DELETE"),
        (Key::Insert, "INSERT"),
        (Key::Home, "HOME"),
        (Key::End, "END"),
        (Key::LeftArrow, "LEFT"),
        (Key::UpArrow, "UP"),
        (Key::RightArrow, "RIGHT"),
        (Key::DownArrow, "DOWN"),
        (Key::Tab, "TAB"),
    ];
    if let Some((_, token)) = NAMED.iter().find(|(key, _)| c == char::from(*key)) {
        return Some((*token).to_string());
    }
    let (first, last) = (u32::from(char::from(Key::F1)), u32::from(char::from(Key::F24)));
    if (first..=last).contains(&u32::from(c)) {
        return Some(format!("F{}", u32::from(c) - first + 1));
    }
    match c {
        '\r' | '\n' => Some("ENTER".to_string()),
        '=' => Some("OEM_PLUS".to_string()),
        '-' => Some("OEM_MINUS".to_string()),
        ',' => Some("OEM_COMMA".to_string()),
        '.' => Some("OEM_PERIOD".to_string()),
        // Some platforms report Ctrl+letter as the ASCII control code of that letter.
        other if ('\u{1}'..='\u{1a}').contains(&other) => char::from_u32(u32::from(other) + 0x40).map(|letter| letter.to_string()),
        other if other.is_control() => None,
        other => Some(other.to_uppercase().to_string()),
    }
}

/// The Save handler: `(ResultName, ResultKind, ResultValue)`, or `None` when nothing is selected.
fn save_on_click(window: &BindingEditorWindow, choices: &[Choice]) -> Option<(String, ActionKind, String)> {
    let choice = usize::try_from(window.get_action_type_index()).ok().and_then(|i| choices.get(i))?;
    let typed = window.get_binding_name_text();
    let name = if typed.trim().is_empty() { choice.label.clone() } else { typed.trim().to_string() };
    let value = window.get_binding_value_text().trim().to_string();
    Some((name, choice.kind, value))
}
