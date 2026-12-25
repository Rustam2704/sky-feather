// BindingEditorWindow.xaml.cs
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use i_slint_backend_winit::winit::event::{ElementState, WindowEvent};
use i_slint_backend_winit::winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use i_slint_backend_winit::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, ModelRc, PlatformError, SharedString, VecModel};
use sky_feather_base::localization::t;
use sky_feather_base::{ActionKind, log};
use sky_feather_input::action_executor::{chord_is_valid, program_file};
use sky_feather_radial::radial_renderer::{center_name_fits, name_fits};

use crate::window_owner::set_owner;
use crate::{BindingEditorWindow, MainWindow};

thread_local! {
    // WPF's ShowDialog() kept the window alive while it was open; a Slint window must be
    // owned by someone. The handle lives here until the next editor replaces it; a hidden
    // one is a closed one.
    static OPEN: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

/// Where the edited binding is used: the centre of the menu shows and names things its own way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A sector of the menu, or a side button of the pen.
    Sector,
    Center,
}

impl Place {
    /// Whether the menu shows all of `name` there for an action of `kind`.
    fn fits(self, kind: ActionKind, name: &str) -> bool {
        match self {
            Place::Sector => name_fits(name),
            Place::Center => center_name_fits(kind, name),
        }
    }

    /// The label of "no action": a touch of the centre that does nothing still closes the menu.
    fn no_action(self) -> &'static str {
        match self {
            Place::Sector => "Disabled",
            Place::Center => "CloseMenu",
        }
    }
}

/// Saves what was entered; `Err` is why it could not, in words for the person.
type OnSaved = Rc<dyn Fn(String, ActionKind, String) -> Result<(), String>>;

/// The target's title and the hint of the edited binding, in the current language.
type Texts = Rc<dyn Fn() -> (String, String)>;

/// The component of an editor and what outlives it when another one takes its place.
struct Editor {
    window: BindingEditorWindow,
    place: Place,
    choices: Rc<Vec<Choice>>,
    capture_previous: Rc<RefCell<Option<String>>>,
    on_saved: OnSaved,
    texts: Texts,
    /// The name the field holds: what an edit that does not fit goes back to.
    name_held: Rc<RefCell<String>>,
}

impl Editor {
    fn share(&self) -> Editor {
        Editor {
            window: self.window.clone_strong(),
            place: self.place,
            choices: Rc::clone(&self.choices),
            capture_previous: Rc::clone(&self.capture_previous),
            on_saved: Rc::clone(&self.on_saved),
            texts: Rc::clone(&self.texts),
            name_held: Rc::clone(&self.name_held),
        }
    }
}

fn open_editor() -> Option<Editor> {
    OPEN.with(|slot| slot.borrow().as_ref().map(Editor::share))
}

macro_rules! carried {
    ($($get:ident $set:ident,)+) => {
        fn carry_over(from: &BindingEditorWindow, to: &BindingEditorWindow) {
            $(to.$set(from.$get());)+
        }

        #[cfg(test)]
        const CARRIED: &[(&str, &str)] = &[$((stringify!($get), stringify!($set)),)+];
    };
}

// Every property the markup takes: what the editor shows and what was entered.
carried! {
    get_window_title set_window_title,
    get_target_title_text set_target_title_text,
    get_hint_text set_hint_text,
    get_name_label_text set_name_label_text,
    get_action_label_text set_action_label_text,
    get_value_label_text set_value_label_text,
    get_browse_button_text set_browse_button_text,
    get_capture_button_text set_capture_button_text,
    get_cancel_button_text set_cancel_button_text,
    get_save_button_text set_save_button_text,
    get_binding_name_text set_binding_name_text,
    get_binding_value_text set_binding_value_text,
    get_binding_value_enabled set_binding_value_enabled,
    get_browse_button_visible set_browse_button_visible,
    get_browse_button_enabled set_browse_button_enabled,
    get_capture_button_visible set_capture_button_visible,
    get_action_type_items set_action_type_items,
    get_action_type_index set_action_type_index,
    get_capturing set_capturing,
    get_value_error_text set_value_error_text,
    get_save_error_text set_save_error_text,
    get_save_error_entered set_save_error_entered,
}

struct Choice {
    /// The localization key of the label: the label follows the language.
    key: &'static str,
    kind: ActionKind,
}

/// What the name field holds after an edit that made `before` into `after` and left the cursor at
/// the byte offset `cursor`, and the offset the cursor stands at then; `None` when the field holds
/// `after`. A name is as long as the menu shows whole (`fits`): of what the edit put in, as much
/// stays as still fits, as in a field with a length limit. An edit that put nothing in and left a
/// name that does not fit (two words joined into one that takes a line more) is not taken.
fn limited(before: &str, after: &str, cursor: usize, fits: impl Fn(&str) -> bool) -> Option<(String, usize)> {
    if fits(after) {
        return None;
    }
    // What stands after the cursor stood there before the edit; between the start the edit left
    // alone and the cursor stands what it put in.
    let rest = after.get(cursor..).filter(|rest| before.ends_with(rest)).unwrap_or("");
    let (start, end) = (&before[..before.len() - rest.len()], after.len() - rest.len());
    let head: usize = start.chars().zip(after[..end].chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let put_in = &after[head..end];
    let mut shorter = put_in.char_indices().rev().map(|(cut, _)| (format!("{}{}{rest}", &after[..head], &put_in[..cut]), head + cut));
    if let Some(kept) = shorter.find(|(name, _)| fits(name)) {
        return Some(kept);
    }
    if fits(before) {
        return Some((before.to_string(), start.len()));
    }
    // The field held a name that does not fit (it was put there from outside): the start of the new one stays.
    after.char_indices().rev().map(|(cut, _)| (after[..cut].to_string(), cut)).find(|(name, _)| fits(name))
}

/// The name of a binding whose name field was left empty: the label of its action, and of a label
/// longer than the menu shows whole (another font, another language) the part that is shown.
fn default_name(label: &str, fits: impl Fn(&str) -> bool) -> String {
    limited("", label, label.len(), fits).map_or_else(|| label.to_string(), |(shown, _)| shown.trim_end().to_string())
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

/// Writes every text of the markup that depends on the language; what was entered stays.
fn localize(window: &BindingEditorWindow, choices: &[Choice], texts: &Texts) {
    let (target, hint) = texts();
    window.set_window_title(t("Binding").into());
    window.set_name_label_text(t("Name").into());
    window.set_action_label_text(t("Action").into());
    window.set_browse_button_text(t("Browse").into());
    window.set_capture_button_text(t("Capture").into());
    window.set_cancel_button_text(t("Cancel").into());
    window.set_save_button_text(t("Save").into());
    window.set_target_title_text(target.into());
    window.set_hint_text(hint.into());

    let chosen = window.get_action_type_index();
    let labels: Vec<SharedString> = choices.iter().map(|c| t(c.key).into()).collect();
    window.set_action_type_items(ModelRc::new(VecModel::from(labels)));
    window.set_action_type_index(chosen);
    if let Some(choice) = usize::try_from(chosen).ok().and_then(|i| choices.get(i)) {
        window.set_value_label_text(value_label(choice.kind).into());
    }
}

/// Closes the open editor as Cancel does: its owner is being hidden.
pub fn close() {
    if let Some(open) = open_editor() {
        let _ = open.window.hide();
    }
}

/// Brings the open editor along to `owner`, the window that took its owner's place, with what
/// was entered so far. A new component takes the state: it may have been minimized together with
/// its owner, and Slint does not send the fixed size again for a component shown anew.
pub fn follow(owner: &MainWindow) {
    let Some(open) = open_editor().filter(|open| open.window.window().is_visible()) else { return };
    abort_capture(&open.window, &open.capture_previous);
    match successor(&open) {
        Ok(next) => {
            let _ = open.window.hide();
            set_owner(&next.window, owner);
            OPEN.with(|slot| *slot.borrow_mut() = Some(next));
        }
        Err(err) => {
            log::write_err("UI", "Binding editor could not be renewed", &err);
            let _ = open.window.hide();
            if let Err(err) = open.window.show() {
                log::write_err("UI", "Binding editor could not be shown", &err);
                return;
            }
            set_owner(&open.window, owner);
        }
    }
}

/// Puts the open editor, if any, into the language that was just chosen, with what was entered.
/// A save error goes: the language was just saved, so "could not save" is no longer true.
pub fn follow_language(owner: &MainWindow) {
    let Some(open) = open_editor().filter(|open| open.window.window().is_visible()) else { return };
    open.window.set_save_error_text("".into());
    follow(owner);
}

/// A new, shown editor with the state and the callbacks of `open`, in the current language.
fn successor(open: &Editor) -> Result<Editor, PlatformError> {
    let window = BindingEditorWindow::new()?;
    carry_over(&open.window, &window);
    localize(&window, &open.choices, &open.texts);
    refresh_value_problem(&window, &open.choices);
    let next = Editor { window, ..open.share() };
    wire(&next);
    next.window.show()?;
    Ok(next)
}

/// Opens the editor. `texts()` gives the target's title and the hint in the current language.
/// `on_saved(name, kind, value)` runs when the user presses Save
/// (the `ResultName` / `ResultKind` / `ResultValue` of the original); the window hides once it
/// has saved, and stays with the reason otherwise. Cancel or closing the window hides it
/// without calling `on_saved`.
/// The editor is an owned window of `owner`, so it stays above it.
pub fn show(
    owner: &MainWindow,
    place: Place,
    texts: impl Fn() -> (String, String) + 'static,
    name: &str,
    kind: ActionKind,
    value: &str,
    on_saved: impl Fn(String, ActionKind, String) -> Result<(), String> + 'static,
) {
    // `ShowDialog()` is modal: one editor at a time. A second request leaves the open one and its
    // unsaved edits alone; it is above its owner already.
    if open_editor().is_some_and(|open| open.window.window().is_visible()) {
        return;
    }
    let window = match BindingEditorWindow::new() {
        Ok(window) => window,
        Err(err) => {
            log::write_err("UI", "Binding editor creation failed", &err);
            return;
        }
    };
    let choices = Rc::new(vec![
        Choice { key: place.no_action(), kind: ActionKind::None },
        Choice { key: "Keys", kind: ActionKind::Keys },
        Choice { key: "Program", kind: ActionKind::ScreenClip },
        Choice { key: "RadialMenu", kind: ActionKind::RadialMenu },
        Choice { key: "RightClick", kind: ActionKind::RightClick },
    ]);
    let texts: Texts = Rc::new(texts);
    localize(&window, &choices, &texts);
    // A name from a settings file written by hand or by an earlier version may be longer than the
    // menu shows: the field holds the part that is shown.
    let name = limited("", name, name.len(), |name| place.fits(kind, name)).map_or_else(|| name.to_string(), |(shown, _)| shown);
    window.set_binding_name_text(name.as_str().into());
    window.set_binding_value_text(value.into());
    let selected = choices.iter().position(|c| c.kind == kind).unwrap_or(0);
    window.set_action_type_index(selected as i32);
    // Selecting the item raises SelectionChanged in WPF; do the same here.
    action_type_on_selection_changed(&window, &choices[selected]);
    refresh_value_problem(&window, &choices);
    let name_held = Rc::new(RefCell::new(name));
    let editor = Editor { window, place, choices, capture_previous: Rc::default(), on_saved: Rc::new(on_saved), texts, name_held };
    wire(&editor);

    if let Err(err) = editor.window.show() {
        log::write_err("UI", "Binding editor could not be shown", &err);
        return;
    }
    set_owner(&editor.window, owner);
    OPEN.with(|slot| *slot.borrow_mut() = Some(editor));
}

/// Connects the callbacks of an editor whose properties are filled.
fn wire(editor: &Editor) {
    let Editor { window, choices, capture_previous, on_saved, name_held, .. } = editor;
    let place = editor.place;
    let chosen = usize::try_from(window.get_action_type_index()).ok().and_then(|i| choices.get(i));
    let selected_kind = Cell::new(chosen.map_or(ActionKind::None, |choice| choice.kind));
    let held = Rc::new(Held::default());

    let weak = window.as_weak();
    {
        let weak = weak.clone();
        let choices = Rc::clone(choices);
        let capture_previous = Rc::clone(capture_previous);
        let held = Rc::clone(name_held);
        window.on_action_type_changed(move |index| {
            let Some(window) = weak.upgrade() else { return };
            if let Some(choice) = usize::try_from(index).ok().and_then(|i| choices.get(i)) {
                abort_capture(&window, &capture_previous);
                if selected_kind.replace(choice.kind) != choice.kind {
                    window.set_binding_value_text("".into());
                }
                action_type_on_selection_changed(&window, choice);
                // The centre shows a name for some actions only, and less of it than a sector.
                let name = window.get_binding_name_text();
                if let Some((shown, _)) = limited("", &name, name.len(), |name| place.fits(choice.kind, name)) {
                    window.set_binding_name_text(shown.as_str().into());
                    *held.borrow_mut() = shown;
                }
            }
            refresh_value_problem(&window, &choices);
        });
    }
    {
        let weak = weak.clone();
        let held = Rc::clone(name_held);
        let choices = Rc::clone(choices);
        window.on_name_edited(move |cursor| {
            let Some(window) = weak.upgrade() else { return };
            let typed = window.get_binding_name_text();
            let chosen = usize::try_from(window.get_action_type_index()).ok().and_then(|i| choices.get(i));
            let kind = chosen.map_or(ActionKind::None, |choice| choice.kind);
            let fits = |name: &str| place.fits(kind, name);
            let kept = limited(&held.borrow(), &typed, usize::try_from(cursor).unwrap_or(typed.len()), fits);
            *held.borrow_mut() = match kept {
                Some((name, cursor)) => {
                    window.set_binding_name_text(name.as_str().into());
                    window.invoke_name_cursor(i32::try_from(cursor).unwrap_or(i32::MAX));
                    name
                }
                None => typed.into(),
            };
        });
    }
    {
        let weak = weak.clone();
        let choices = Rc::clone(choices);
        window.on_value_edited(move || {
            if let Some(window) = weak.upgrade() {
                refresh_value_problem(&window, &choices);
            }
        });
    }
    {
        let weak = weak.clone();
        let session = Rc::clone(choices);
        window.on_browse_clicked(move || {
            let Some(window) = weak.upgrade() else { return };
            browse_on_click(&window, Rc::clone(&session));
        });
    }
    {
        let weak = weak.clone();
        let capture_previous = Rc::clone(capture_previous);
        let held = Rc::clone(&held);
        window.on_capture_clicked(move || {
            let Some(window) = weak.upgrade() else { return };
            capture_on_click(&window, &capture_previous, &held);
        });
    }
    {
        let weak = weak.clone();
        let capture_previous = Rc::clone(capture_previous);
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
        let choices = Rc::clone(choices);
        let on_saved = Rc::clone(on_saved);
        window.on_save_clicked(move || {
            if let Some(window) = weak.upgrade() {
                attempt_save(&window, &choices, place, &on_saved);
            }
        });
    }
}

/// Save: the editor hides only after `on_saved` succeeded; otherwise it says why, with
/// everything entered still there.
fn attempt_save(window: &BindingEditorWindow, choices: &[Choice], place: Place, on_saved: &OnSaved) {
    let Some((name, kind, value)) = save_on_click(window, choices, place) else { return };
    window.set_save_error_text("".into());
    match on_saved(name, kind, value) {
        Ok(()) => {
            let _ = window.hide();
        }
        Err(reason) => {
            window.set_save_error_entered(window.get_entered());
            window.set_save_error_text(reason.into());
        }
    }
}

fn action_type_on_selection_changed(window: &BindingEditorWindow, choice: &Choice) {
    let needs_value = matches!(choice.kind, ActionKind::Keys | ActionKind::ScreenClip);
    window.set_binding_value_enabled(needs_value);
    window.set_browse_button_visible(choice.kind == ActionKind::ScreenClip);
    window.set_capture_button_visible(choice.kind == ActionKind::Keys);
    window.set_value_label_text(value_label(choice.kind).into());
    window.set_capturing(false);
}

/// What the parameter of an action of `kind` is called.
fn value_label(kind: ActionKind) -> String {
    match kind {
        ActionKind::Keys => t("KeyLabel"),
        ActionKind::ScreenClip => t("ProgramLabel"),
        _ => t("Parameter"),
    }
}

/// The file dialog is the desktop portal's own window. It names the editor as its parent, so it
/// stays above it, and one is open at a time.
/// No filter: a program on Linux has no extension to filter by.
/// `session` tells the editor that asked: its component may have been replaced meanwhile.
fn browse_on_click(window: &BindingEditorWindow, session: Rc<Vec<Choice>>) {
    let dialog = window
        .window()
        .with_winit_window(|editor| rfd::AsyncFileDialog::new().set_parent(editor))
        .unwrap_or_default();
    window.set_browse_button_enabled(false);
    let spawned = slint::spawn_local(async move {
        let file = dialog.pick_file().await;
        let Some(open) = open_editor().filter(|open| Rc::ptr_eq(&open.choices, &session)) else { return };
        let window = open.window;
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

fn capture_on_click(window: &BindingEditorWindow, previous: &RefCell<Option<String>>, held: &Held) {
    // A modifier pressed in an aborted capture is not this one's.
    held.alone.set(false);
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
    const NAMED: [(KeyCode, &str); 33] = [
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
        (KeyCode::NumpadDecimal, "DECIMAL"),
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
fn save_on_click(window: &BindingEditorWindow, choices: &[Choice], place: Place) -> Option<(String, ActionKind, String)> {
    let choice = usize::try_from(window.get_action_type_index()).ok().and_then(|i| choices.get(i))?;
    let typed = window.get_binding_name_text();
    let name = if typed.trim().is_empty() {
        default_name(&t(choice.key), |name| place.fits(choice.kind, name))
    } else {
        typed.trim().to_string()
    };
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
    fn a_name_is_as_long_as_fits() {
        // Five letters fit, and no word may stand third.
        let fits = |name: &str| name.chars().count() <= 5 && name.split(' ').count() <= 2;
        let limited = |before: &str, after: &str, cursor: usize| limited(before, after, cursor, fits);
        assert_eq!(limited("abcd", "abcde", 5), None);
        assert_eq!(limited("abcde", "abcd", 4), None);
        // A letter more at the end, in the middle and at the start is not taken; the cursor stays where it was.
        assert_eq!(limited("abcde", "abcdef", 6), Some(("abcde".into(), 5)));
        assert_eq!(limited("abcde", "abXcde", 3), Some(("abcde".into(), 2)));
        assert_eq!(limited("abcde", "Xabcde", 1), Some(("abcde".into(), 0)));
        assert_eq!(limited("mmmmm", "mmmmmm", 1), Some(("mmmmm".into(), 0)));
        // Of a pasted text the start that fits stays, where it was pasted.
        assert_eq!(limited("", "abcdefgh", 8), Some(("abcde".into(), 5)));
        assert_eq!(limited("ab", "aXYZWb", 5), Some(("aXYZb".into(), 4)));
        assert_eq!(limited("яб", "яЦЦЦЦб", 10), Some(("яЦЦЦб".into(), 8)));
        // A paste over a selection: the selection goes, of the paste stays what fits.
        assert_eq!(limited("abcde", "aXYZWVe", 6), Some(("aXYZe".into(), 4)));
        assert_eq!(limited("ab c", "ab c d", 6), Some(("ab c".into(), 4)));
        // Deleting the space joins two words into a third "word" here: the edit is not taken.
        let fits = |name: &str| !name.contains("bc");
        assert_eq!(super::limited("b c", "bc", 1, fits), Some(("b c".into(), 2)));
        // A name that was put in from outside and does not fit loses its end at the first edit.
        let fits = |name: &str| name.chars().count() <= 3;
        assert_eq!(super::limited("abcdefg", "abcdef", 6, fits), Some(("abc".into(), 3)));
        // A cursor that is no place in the text is the end of it.
        assert_eq!(super::limited("abc", "abcd", 9, fits), Some(("abc".into(), 3)));
    }

    #[test]
    fn a_name_left_empty_is_the_label_of_the_action_as_far_as_it_fits() {
        let fits = |name: &str| name.chars().count() <= 12;
        assert_eq!(default_name("Right click", fits), "Right click");
        assert_eq!(default_name("Right mouse button", fits), "Right mouse");
        assert_eq!(default_name("Правая кнопка мыши", fits), "Правая кнопк");
    }

    #[test]
    fn the_name_field_takes_no_more_than_the_menu_shows() {
        use slint::platform::WindowEvent;

        // A machine without a font lays out nothing: every name fits there.
        if name_fits(&"m".repeat(60)) {
            return;
        }
        i_slint_backend_testing::init_no_event_loop();
        let window = BindingEditorWindow::new().unwrap();
        window.set_action_type_index(0);
        let editor = Editor {
            window,
            place: Place::Sector,
            choices: Rc::new(vec![Choice { key: "Disabled", kind: ActionKind::None }]),
            capture_previous: Rc::default(),
            on_saved: Rc::new(|_: String, _: ActionKind, _: String| -> Result<(), String> { Ok(()) }),
            texts: Rc::new(|| (String::new(), String::new())),
            name_held: Rc::default(),
        };
        wire(&editor);
        editor.window.show().unwrap();
        let press = |text: SharedString| {
            editor.window.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            editor.window.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        press(slint::platform::Key::Tab.into());
        for _ in 0..60 {
            press("m".into());
        }
        let held = editor.window.get_binding_name_text().to_string();
        assert!(!held.is_empty() && held.len() < 60 && held.chars().all(|letter| letter == 'm'), "{held}");
        assert!(name_fits(&held) && !name_fits(&format!("{held}m")), "{held}");
        // Nor does a letter go in at the start, and the next one typed lands where the cursor was.
        press(slint::platform::Key::Home.into());
        press("m".into());
        assert_eq!(editor.window.get_binding_name_text(), held.as_str());
        press(slint::platform::Key::Backspace.into());
        assert_eq!(editor.window.get_binding_name_text(), held.as_str(), "the cursor left the start");
        press(slint::platform::Key::Delete.into());
        press("i".into());
        assert_eq!(editor.window.get_binding_name_text().to_string(), format!("i{}", &held[1..]));
    }

    /// The centre draws a name only for an action without a sign, on one short line.
    #[test]
    fn the_centre_takes_no_longer_a_name_than_it_shows() {
        assert_eq!((Place::Center.no_action(), Place::Sector.no_action()), ("CloseMenu", "Disabled"));
        assert!(Place::Center.fits(ActionKind::RightClick, "Right Click") && Place::Center.fits(ActionKind::None, "Right Click"));
        if name_fits(&"m".repeat(60)) {
            return;
        }
        assert!(Place::Sector.fits(ActionKind::Keys, "Right Click") && !Place::Center.fits(ActionKind::Keys, "Right Click"));
        i_slint_backend_testing::init_no_event_loop();
        let window = BindingEditorWindow::new().unwrap();
        window.set_binding_name_text("Right Click".into());
        window.set_action_type_index(1);
        let editor = Editor {
            window,
            place: Place::Center,
            choices: Rc::new(vec![Choice { key: "Keys", kind: ActionKind::Keys }, Choice { key: "RightClick", kind: ActionKind::RightClick }]),
            capture_previous: Rc::default(),
            on_saved: Rc::new(|_: String, _: ActionKind, _: String| -> Result<(), String> { Ok(()) }),
            texts: Rc::new(|| (String::new(), String::new())),
            name_held: Rc::new(RefCell::new("Right Click".into())),
        };
        wire(&editor);
        editor.window.show().unwrap();
        // The right click keeps its name; turned into keys it is drawn, so only what fits stays.
        editor.window.set_action_type_index(0);
        editor.window.invoke_action_type_changed(0);
        let held = editor.window.get_binding_name_text().to_string();
        assert!(!held.is_empty() && "Right Click".starts_with(&held) && held != "Right Click", "{held}");
        assert!(Place::Center.fits(ActionKind::Keys, &held));
        // A name left empty is the label of the action as far as the centre shows it.
        editor.window.set_binding_name_text("".into());
        editor.window.set_binding_value_text("ESC".into());
        let (name, kind, _) = save_on_click(&editor.window, &editor.choices, Place::Center).unwrap();
        assert!(kind == ActionKind::Keys && !name.is_empty() && Place::Center.fits(kind, &name), "{name}");
    }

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
        for code in [Semicolon, Quote, BracketLeft, BracketRight, Backslash, Slash, Backquote, Equal, Minus, Comma, Period, Digit1, Numpad5, NumpadDecimal, F12] {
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

        let held = Held::default();
        held.alone.set(true);
        capture_on_click(&window, &previous, &held);
        assert!(!held.alone.get(), "a modifier of an earlier capture would complete this one");
        assert!(hint_shown());
        assert_eq!(save_enabled(), Some(false));

        abort_capture(&window, &previous);
        assert_eq!(window.get_binding_value_text(), "Ctrl+Z");
        assert!(!hint_shown());
        assert_eq!(save_enabled(), Some(true));
    }

    #[test]
    fn a_failed_save_keeps_the_editor_open_with_the_reason_until_an_edit() {
        i_slint_backend_testing::init_no_event_loop();
        let window = BindingEditorWindow::new().unwrap();
        window.set_binding_name_text("Mine".into());
        window.set_action_type_index(0);
        window.show().unwrap();
        let choices = [Choice { key: "Disabled", kind: ActionKind::None }];
        let shown = || ElementHandle::find_by_accessible_label(&window, "disk full").next().is_some();

        let failing: OnSaved = Rc::new(|_: String, _: ActionKind, _: String| -> Result<(), String> { Err("disk full".into()) });
        attempt_save(&window, &choices, Place::Sector, &failing);
        assert!(window.window().is_visible() && shown());
        assert_eq!(window.get_binding_name_text(), "Mine");
        window.set_binding_name_text("Other".into());
        assert!(!shown());

        let working: OnSaved = Rc::new(|_: String, _: ActionKind, _: String| -> Result<(), String> { Ok(()) });
        attempt_save(&window, &choices, Place::Sector, &working);
        assert!(!window.window().is_visible());
    }

    #[test]
    fn an_open_editor_takes_the_new_language_and_keeps_what_was_entered() {
        use slint::Model;

        // The language belongs to the whole process and other tests compare texts while they run:
        // this one does its work in a process of its own.
        const ALONE: &str = "SKY_FEATHER_LANGUAGE_TEST";
        if std::env::var_os(ALONE).is_none() {
            let module = module_path!().split_once("::").expect("crate::module").1;
            let test = format!("{module}::an_open_editor_takes_the_new_language_and_keeps_what_was_entered");
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args([test.as_str(), "--exact"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && report.contains("1 passed"), "{report}{}", String::from_utf8_lossy(&run.stderr));
            return;
        }

        i_slint_backend_testing::init_no_event_loop();
        let choices = Rc::new(vec![
            Choice { key: "Disabled", kind: ActionKind::None },
            Choice { key: "Keys", kind: ActionKind::Keys },
        ]);
        let texts: Texts = Rc::new(|| (t("LowerHoldTarget"), t("HoldHint")));
        let saved = Rc::new(RefCell::new(None));
        let on_saved: OnSaved = {
            let saved = Rc::clone(&saved);
            Rc::new(move |name: String, kind: ActionKind, value: String| -> Result<(), String> {
                *saved.borrow_mut() = Some((name, kind, value));
                Ok(())
            })
        };
        let window = BindingEditorWindow::new().unwrap();
        localize(&window, &choices, &texts);
        window.set_binding_name_text("Mine".into());
        window.set_action_type_index(1);
        action_type_on_selection_changed(&window, &choices[1]);
        window.set_binding_value_text("Ctrl+Hyper".into());
        refresh_value_problem(&window, &choices);
        let open = Editor { window, place: Place::Sector, choices, capture_previous: Rc::default(), on_saved, texts, name_held: Rc::default() };

        sky_feather_base::localization::set_language("RU");
        let next = successor(&open).unwrap().window;
        assert_eq!(next.get_window_title(), "Назначение");
        assert_eq!(next.get_target_title_text(), t("LowerHoldTarget"));
        assert_eq!(next.get_hint_text(), t("HoldHint"));
        assert_eq!(next.get_name_label_text(), "Название");
        assert_eq!(next.get_value_label_text(), "Клавиши");
        let items: Vec<SharedString> = next.get_action_type_items().iter().collect();
        assert_eq!(items, ["Отключено", "Сочетание клавиш"]);
        assert_eq!(next.get_value_error_text(), t("ChordInvalid"));
        assert_eq!(next.get_binding_name_text(), "Mine");
        assert_eq!(next.get_action_type_index(), 1);
        assert_eq!(next.get_binding_value_text(), "Ctrl+Hyper");
        assert!(next.get_capture_button_visible());

        next.set_binding_name_text("".into());
        next.set_binding_value_text("Ctrl+Z".into());
        next.invoke_save_clicked();
        assert_eq!(*saved.borrow(), Some(("Сочетание клавиш".to_string(), ActionKind::Keys, "Ctrl+Z".to_string())));
        sky_feather_base::localization::set_language("EN");
    }

    #[test]
    fn every_property_of_the_markup_is_carried_over() {
        let markup = include_str!("../ui/binding_editor_window.slint");
        let mut expected: Vec<String> = markup
            .lines()
            .filter_map(|line| line.strip_prefix("    in property <").or_else(|| line.strip_prefix("    in-out property <")))
            .filter_map(|rest| rest.split_once("> "))
            .map(|(_, name)| name.split([':', ';']).next().unwrap_or_default().replace('-', "_"))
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
        assert!(expected.len() > 20, "the markup was not read: {expected:?}");
        assert_eq!(carried, expected);
    }
}
