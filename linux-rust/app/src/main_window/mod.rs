// MainWindow.xaml.cs
//
// The partial class MainWindow becomes `MainWindowLogic`, shared as `Rc<MainWindowLogic>`
// on the UI thread (interior mutability through `Cell` / `RefCell`). Each C# method keeps
// its name in snake_case in the module of its C# file.
//
// Threading:
// - Slint UI objects live on the main thread only.
// - Reader-thread handlers never touch UI objects. They capture `Arc<RadialMenuHost>`,
//   `Arc<Mutex<Config>>` (the one shared config: the UI edits it under the lock, then calls
//   `host.refresh(config.clone())`), atomics and a `slint::Weak<MainWindow>` used only
//   through `upgrade_in_event_loop`.
// - Work from other threads reaches the UI through `post`, which runs a closure on the UI
//   thread with the logic object.
mod bindings;
mod pens;
mod updates;
mod window_state;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use i_slint_backend_winit::winit::event::WindowEvent;
use i_slint_backend_winit::{EventResult, WinitWindowAccessor};
use i_slint_backend_winit::winit::window::ResizeDirection;
use slint::platform::{PointerEventButton, WindowEvent as PointerEvent};
use slint::{CloseRequestResponse, Color, ComponentHandle, SharedString, TimerMode};
use sky_feather_base::localization::{self, t};
use sky_feather_base::health::{self, Problem};
use sky_feather_base::{ActionKind, Config, Point, log};
use sky_feather_input::action_executor;
use sky_feather_input::auto_start_manager;
use sky_feather_input::button_gesture::{ButtonChange, ButtonGestures, ButtonInput, Gesture, GestureEvent};
use sky_feather_input::device_monitor::DeviceMonitor;
use sky_feather_input::kwin_tablet_binding;
use sky_feather_input::pressure_curve::{self, Controls, Curve, CurveWriter, PressureError};
use sky_feather_input::raw_button_reader::{Handlers, PenData, RawButtonReader};
use sky_feather_input::session_watch;
use sky_feather_pens::PenInputBinding;
use sky_feather_pens::otd_profile_index::OtdProfileIndex;
use sky_feather_radial::radial_menu_host::RadialMenuHost;

use crate::window_owner::set_owner;
use crate::{AppTray, ConfirmDialog, MainWindow, binding_editor_window, tray, update_service};

thread_local! {
    // The one logic object of the UI thread, reached by `post`.
    static LOGIC: RefCell<Weak<MainWindowLogic>> = const { RefCell::new(Weak::new()) };
    // The open yes/no dialog with its pending answer (see `confirm`).
    static CONFIRM: RefCell<Option<(ConfirmDialog, Answer)>> = const { RefCell::new(None) };
    static CONFIRM_QUEUE: RefCell<VecDeque<Box<dyn FnOnce()>>> = RefCell::new(VecDeque::new());
}

/// Dispatcher.BeginInvoke: runs `action` on the UI thread with the logic object. Safe to
/// call from any thread; does nothing once the event loop or the window is gone.
pub fn post(action: impl FnOnce(&Rc<MainWindowLogic>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        let logic = LOGIC.with(|cell| cell.borrow().upgrade());
        if let Some(logic) = logic {
            action(&logic);
        }
    });
}

/// Runs `job` on a worker thread and posts its result to `finish` on the UI thread.
/// A panic inside `job` becomes `on_panic`'s result, so the caller's "busy" state is
/// ended by `finish` whatever happens on the worker.
pub fn run_worker<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    on_panic: impl FnOnce(String) -> T + Send + 'static,
    finish: impl FnOnce(&Rc<MainWindowLogic>, T) + Send + 'static,
) {
    start_worker(
        |body| std::thread::Builder::new().name("worker".into()).spawn(body).map(drop),
        job,
        on_panic,
        move |result| post(move |logic| finish(logic, result)),
    );
}

/// `run_worker` with the way a thread is made and the way back. A thread the system refuses is a
/// failed job like a panicked one: `deliver` gets `on_panic`'s result, so no "busy" state stays.
fn start_worker<T: Send + 'static, P, D>(
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    job: impl FnOnce() -> T + Send + 'static,
    on_panic: P,
    deliver: D,
) where
    P: FnOnce(String) -> T + Send + 'static,
    D: FnOnce(T) + Send + 'static,
{
    // Taken by whichever side runs: a refused thread drops its body and leaves them here.
    let ends = Arc::new(Mutex::new(Some((on_panic, deliver))));
    let theirs = Arc::clone(&ends);
    let spawned = spawn(Box::new(move || {
        let taken = theirs.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some((on_panic, deliver)) = taken else { return };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).unwrap_or_else(|payload| {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "worker panicked".to_string());
            log::write("APP", &format!("Worker thread panicked: {message}"));
            on_panic(message)
        });
        deliver(result);
    }));
    if let Err(err) = spawned {
        log::write("APP", &format!("Worker thread could not be started: {err}"));
        let taken = ends.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((on_panic, deliver)) = taken {
            deliver(on_panic(err.to_string()));
        }
    }
}

/// The callback of a confirm dialog, taken out once it fires.
type Answer = Rc<RefCell<Option<Box<dyn FnOnce(bool)>>>>;

/// Gives the answer once; later calls find it taken.
fn give_answer(answer: &Answer, yes: bool) {
    let callback = answer.borrow_mut().take();
    if let Some(callback) = callback {
        callback(yes);
    }
}

/// `MessageBox.Show(.., YesNo)`: shows the question and calls `on_answer(true)` for Yes,
/// `on_answer(false)` for No, when the dialog is closed and when it could not be shown.
/// Questions arriving while one is open wait their turn: none is answered for the user.
fn confirm(title: &str, body: &str, on_answer: impl FnOnce(bool) + 'static) {
    if CONFIRM.with(|slot| slot.borrow().is_some()) {
        let title = title.to_string();
        let body = body.to_string();
        CONFIRM_QUEUE.with(|queue| queue.borrow_mut().push_back(Box::new(move || confirm(&title, &body, on_answer))));
        return;
    }
    let answer: Answer = Rc::new(RefCell::new(Some(Box::new(on_answer))));
    let texts = [title.into(), body.into(), t("Yes").into(), t("No").into()];
    let dialog = match build_confirm(texts, &answer) {
        Ok(dialog) => dialog,
        Err(err) => {
            log::write_err("UI", "Confirm dialog creation failed", &err);
            give_answer(&answer, false);
            show_next_confirm();
            return;
        }
    };
    if let Err(err) = dialog.show() {
        log::write_err("UI", "Confirm dialog could not be shown", &err);
        give_answer(&answer, false);
        show_next_confirm();
        return;
    }
    CONFIRM.with(|slot| *slot.borrow_mut() = Some((dialog, answer)));
    if let Some(logic) = LOGIC.with(|cell| cell.borrow().upgrade()) {
        logic.own_confirm_dialog();
    }
}

/// A dialog, not yet shown, with `[title, body, yes, no]`, that gives `answer`.
fn build_confirm(texts: [SharedString; 4], answer: &Answer) -> Result<ConfirmDialog, slint::PlatformError> {
    let [title, body, yes_text, no_text] = texts;
    let dialog = ConfirmDialog::new()?;
    dialog.set_window_title(title);
    dialog.set_body_text(body);
    dialog.set_yes_text(yes_text);
    dialog.set_no_text(no_text);
    let weak = dialog.as_weak();
    {
        let answer = Rc::clone(answer);
        dialog.on_answered(move |yes| {
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
            finish_confirm(&answer, yes);
        });
    }
    {
        let answer = Rc::clone(answer);
        dialog.window().on_close_requested(move || {
            finish_confirm(&answer, false);
            CloseRequestResponse::HideWindow
        });
    }
    Ok(dialog)
}

/// Puts a new dialog with the same question and pending answer in the open one's place: a Slint
/// window shown again loses its fixed size (see the head comment of `window_state`).
fn show_confirm_anew(dialog: &mut ConfirmDialog, answer: &Answer) {
    let _ = dialog.hide();
    let texts = [dialog.get_window_title(), dialog.get_body_text(), dialog.get_yes_text(), dialog.get_no_text()];
    match build_confirm(texts, answer).and_then(|new| new.show().map(|()| new)) {
        Ok(new) => *dialog = new,
        Err(err) => {
            log::write_err("UI", "Confirm dialog could not be renewed, the old one is shown again", &err);
            if let Err(err) = dialog.show() {
                log::write_err("UI", "Confirm dialog could not be shown", &err);
            }
        }
    }
}

fn finish_confirm(answer: &Answer, yes: bool) {
    CONFIRM.with(|slot| {
        if slot.borrow().as_ref().is_some_and(|(_, active)| Rc::ptr_eq(active, answer)) {
            slot.borrow_mut().take();
        }
    });
    give_answer(answer, yes);
    show_next_confirm();
}

fn show_next_confirm() {
    if !CONFIRM.with(|slot| slot.borrow().is_some()) {
        if let Some(next) = CONFIRM_QUEUE.with(|queue| queue.borrow_mut().pop_front()) {
            next();
        }
    }
}

/// A chord a pen button holds down; dropping it releases the keys.
type Held = Box<dyn Send>;

/// How the action of a pen button is carried out.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    Nothing,
    Menu,
    Hold,
    HoldClearOfMenu,
    Run,
    RunClearOfMenu,
}

/// A mouse button lands at the pen, where the open menu is: such an action goes through the menu's
/// thread, which alone knows whether the menu is shown and takes it down first.
fn route(kind: ActionKind, value: &str, gesture: Gesture) -> Route {
    match kind {
        ActionKind::None => Route::Nothing,
        ActionKind::RadialMenu => Route::Menu,
        _ => {
            let held = gesture == Gesture::HoldStart && kind == ActionKind::Keys;
            match (held, action_executor::presses_mouse_button(kind, value)) {
                (true, true) => Route::HoldClearOfMenu,
                (true, false) => Route::Hold,
                (false, true) => Route::RunClearOfMenu,
                (false, false) => Route::Run,
            }
        }
    }
}

/// A held chord with a mouse button: pressed and released in turn on the menu's thread, so the
/// release is always behind its press.
struct QueuedChord {
    chord: Arc<Mutex<Option<action_executor::HeldChord>>>,
    host: Arc<RadialMenuHost>,
}

impl QueuedChord {
    fn press(host: &Arc<RadialMenuHost>, value: String, at: Point) -> Self {
        let chord = Arc::new(Mutex::new(None));
        let pressed = Arc::clone(&chord);
        host.run_clear_of_menu(Box::new(move || {
            let held = action_executor::hold_chord(&value, at);
            *pressed.lock().unwrap_or_else(PoisonError::into_inner) = held;
        }));
        Self { chord, host: Arc::clone(host) }
    }
}

impl Drop for QueuedChord {
    fn drop(&mut self) {
        let chord = Arc::clone(&self.chord);
        self.host.run_in_turn(Box::new(move || {
            // Dropping the chord releases its keys.
            drop(chord.lock().unwrap_or_else(PoisonError::into_inner).take());
        }));
    }
}

/// Asked of winit: Slint copies the state into its own flag only after our event filter has seen the
/// `Resized`, so that flag is one step behind there. A window without a winit window has the flag alone.
fn is_maximized(window: &MainWindow) -> bool {
    window.window().with_winit_window(|w| w.is_maximized()).unwrap_or_else(|| window.window().is_maximized())
}

/// Whether this start does the work of a first one: there are no settings yet, or the copy that wrote them was
/// not the installed one and left the autostart default to this one.
fn is_first_start(config: &Config, installed: bool) -> bool {
    config.is_fresh_install || (installed && config.auto_start_default_owed)
}

/// Pays the autostart default or leaves it recorded. The entry is the truth, `auto_start_enabled` a copy of it.
/// `config.auto_start_default_owed` is what the settings file says, or must say at the next save: it ends only
/// through a save without it, made when the default is paid (the entry is written) or `decided` already (an
/// entry is there, on or off: that choice was applied and wins). The error is the save's; `enable` reports
/// its own.
fn first_start(
    config: &mut Config,
    installed: bool,
    decided: bool,
    mut save: impl FnMut(&Config) -> std::io::Result<()>,
    enable: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    if decided {
        settle(config, &mut save)?;
    } else if config.is_fresh_install {
        // Recorded before the entry: a death in between leaves it owed.
        config.auto_start_default_owed = true;
        save(config)?;
    }
    if !installed || (decided && !config.auto_start_enabled) || enable().is_err() {
        return Ok(());
    }
    config.auto_start_enabled = true;
    if decided { Ok(()) } else { settle(config, &mut save) }
}

/// Saves the settings without the debt, and only then forgets it.
fn settle(config: &mut Config, save: &mut impl FnMut(&Config) -> std::io::Result<()>) -> std::io::Result<()> {
    let mut settled = config.clone();
    settled.auto_start_default_owed = false;
    save(&settled)?;
    config.auto_start_default_owed = false;
    Ok(())
}

/// How the person's turn of the autostart switch is carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Switch {
    On,
    Remove,
    /// The entry stays, switched off: while the default is owed, a missing entry would get it applied.
    Refuse,
}

fn auto_start_switch(on: bool, owed: bool) -> Switch {
    match (on, owed) {
        (true, _) => Switch::On,
        (false, false) => Switch::Remove,
        (false, true) => Switch::Refuse,
    }
}

/// A choice of the person that was applied ends the debt: the default must not be applied over it.
fn end_owed_by_choice(config: &mut Config, applied: bool) {
    if applied {
        config.auto_start_default_owed = false;
    }
}

/// Linux 1.0.3 and earlier kept the keys of a binding changed to "Program / screenshot", where they are now
/// taken for a program. As on Windows, a chord there is dropped: the binding is the screenshot.
fn drop_left_over_keys(config: &mut Config) {
    let buttons = [
        &mut config.lower_button,
        &mut config.upper_button,
        &mut config.lower_button_hold,
        &mut config.upper_button_hold,
        &mut config.radial_center,
    ];
    let bindings = buttons
        .into_iter()
        .map(|button| (&button.name, button.kind, &mut button.value))
        .chain(config.radial.iter_mut().map(|sector| (&sector.name, sector.kind, &mut sector.value)));
    for (name, kind, value) in bindings {
        if kind == ActionKind::ScreenClip && action_executor::chord_is_valid(value) {
            log::write("CONFIG", &format!("Left-over keys {value} dropped from the screenshot binding {name:?}"));
            value.clear();
        }
    }
}

/// Whose failure the status message tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failed {
    Save,
    Curve,
}

/// Whether the success of `ended` takes down the message shown now.
fn ends_failure(shown: Option<Failed>, ended: Failed) -> bool {
    shown == Some(ended)
}

pub struct MainWindowLogic {
    /// The settings window of the current show; `show` replaces a closed one (see `window_state`).
    window: RefCell<MainWindow>,
    /// The one shared config; reader threads read the bindings under the lock.
    config: Arc<Mutex<Config>>,
    reader: RefCell<Option<RawButtonReader>>,
    buttons: RefCell<Option<Arc<ButtonGestures>>>,
    /// The radial host's stamp of each side button's last press, written by the reader
    /// threads (`start_input`) and read by the gesture thread.
    press_stamps: Arc<[AtomicU64; 2]>,
    radial_menu: RefCell<Option<Arc<RadialMenuHost>>>,
    tray: RefCell<Option<AppTray>>,
    device_monitor: RefCell<Option<DeviceMonitor>>,
    otd_index: RefCell<Arc<OtdProfileIndex>>,
    /// The last status message; the status line shows it with the active problems
    /// (`compose_status`), so a later message cannot hide a problem.
    status_message: RefCell<String>,
    /// Whose failure `status_message` tells; `None` for any other message.
    status_failure: Cell<Option<Failed>>,
    /// The active problems of `health`, as last reported to the UI thread.
    problems: RefCell<Vec<(Problem, String)>>,
    /// `_syncing`
    syncing: Cell<bool>,
    /// `_updating`
    updating: Cell<bool>,
    /// `_rescanTimer`: single-shot 800 ms debounce for device hot-plug.
    rescan_timer: slint::Timer,
    settings_ready: Cell<bool>,
    /// Whether the `Loaded` event (first show) has happened.
    loaded: Cell<bool>,
    /// The hovered region of the radial editor (-1 none).
    radial_hovered: Cell<i32>,
    /// The radial editor drawn in each hover state for the current bindings, by
    /// `hovered + 1`; emptied when the bindings change.
    radial_editor_images: RefCell<Vec<Option<slint::Image>>>,
    /// The last capabilities line written to the log.
    logged_capabilities: RefCell<Vec<String>>,
    /// Writes the pressure curve to KWin (its owner) off the UI thread.
    pressure_writer: CurveWriter,
    /// Counts the user's pressure edits, so a KWin read queued before an edit
    /// cannot overwrite what the edit set (see `apply_kwin_pressure`).
    pressure_edits: Cell<u32>,
    /// Which digitizers are read, and whether any may be.
    pen_reading: pens::PenReading,
    /// What `new` read of the pens, kept for `start_input` to act on: a start reads the devices once.
    first_pens: RefCell<Option<Vec<PenInputBinding>>>,
    /// The size the settings window last had while it was not maximized: what a window closed
    /// maximized comes back to when it is restored.
    normal_size: Cell<Option<slint::LogicalSize>>,
}

impl MainWindowLogic {
    /// Builds the window and the gesture thread, starts the watch of device changes and does the
    /// reading half of the first pen scan (`read_pens`). Nothing here starts a reader, creates the
    /// virtual device or shows a tray icon; `start_input` does.
    /// `Err` carries the reason the program cannot start, for the user.
    pub fn new() -> Result<Rc<Self>, String> {
        let window = match MainWindow::new() {
            Ok(window) => window,
            Err(err) => {
                log::write_err("UI", "Main window creation failed", &err);
                return Err(format!("the main window could not be created: {err}"));
            }
        };
        let mut config = Config::load();
        // In memory only: the next save writes it.
        drop_left_over_keys(&mut config);
        localization::set_language(&config.language);

        // Autostart is on by default: enable it on the first run, then honour the
        // system entry (i.e. the user's later choice) on subsequent runs.
        // Only a first start saves here: an older build must not rewrite a newer build's file. This rule allows one
        // more: the installed copy that owes the autostart default removes the field once the entry is written
        // (a fresh installed start therefore saves twice).
        let installed = crate::updater::is_installed_copy();
        config.auto_start_enabled = auto_start_manager::is_enabled();
        if is_first_start(&config, installed) {
            let decided = auto_start_manager::has_entry();
            let saved = first_start(&mut config, installed, decided, Config::save, || {
                crate::updater::launcher_program()
                    .and_then(|program| auto_start_manager::set_enabled(true, &program))
                    .inspect_err(|err| log::write_err("AUTOSTART", "Failed to enable by default", err))
            });
            if let Err(err) = saved {
                log::write_err("CONFIG", "Initial settings save failed", &err);
                health::report(Problem::ConfigSave, err.to_string());
            }
        } else {
            // The entry names the program by its path; the installed copy keeps it pointing at
            // itself. A copy started from another folder (an unpacked download, a build) takes
            // the entry over only when the program it names is gone.
            if config.auto_start_enabled && (installed || !auto_start_manager::names_a_program()) {
                if let Err(err) = crate::updater::launcher_program().and_then(|program| auto_start_manager::set_enabled(true, &program)) {
                    log::write_err("AUTOSTART", "Failed to refresh the autostart entry", &err);
                }
            }
            // A bad settings file that was set aside leaves none behind, and without one the next
            // start would be a first start again.
            if config.recovered_from.is_some() && !Config::config_path().exists() {
                if let Err(err) = config.save() {
                    log::write_err("CONFIG", "Initial settings save failed", &err);
                    health::report(Problem::ConfigSave, err.to_string());
                }
            }
        }

        let radial_menu = Arc::new(RadialMenuHost::new(config.clone()));
        let preset = config.pressure_preset;
        let pressure_custom = config.pressure_custom;
        let auto_start_enabled = config.auto_start_enabled;
        let system_title_bar = config.system_title_bar;
        let config = Arc::new(Mutex::new(config));
        let gesture_config = Arc::clone(&config);
        let gesture_host = Arc::clone(&radial_menu);
        // The radial host's stamp of each side button's last press (see `RadialMenuHost::stamp`).
        let press_stamps: Arc<[AtomicU64; 2]> = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let gesture_stamps = Arc::clone(&press_stamps);
        let mut held: [Option<Held>; 2] = [None, None];
        let buttons = match ButtonGestures::start(Box::new(move |event| {
            Self::on_gesture(&gesture_config, &gesture_host, &gesture_stamps, &mut held, event);
        })) {
            Ok(buttons) => Arc::new(buttons),
            Err(err) => {
                log::write_err("BUTTON", "Could not start button gesture thread", &err);
                return Err(format!("the button gesture thread could not be started: {err}"));
            }
        };

        let logic = Rc::new(Self {
            window: RefCell::new(window),
            config,
            reader: RefCell::new(None),
            buttons: RefCell::new(Some(buttons)),
            press_stamps,
            radial_menu: RefCell::new(Some(radial_menu)),
            tray: RefCell::new(None),
            device_monitor: RefCell::new(None),
            otd_index: RefCell::new(Arc::new(OtdProfileIndex::load())),
            status_message: RefCell::new(String::new()),
            status_failure: Cell::new(None),
            problems: RefCell::new(Vec::new()),
            syncing: Cell::new(false),
            updating: Cell::new(false),
            rescan_timer: slint::Timer::default(),
            settings_ready: Cell::new(false),
            loaded: Cell::new(false),
            radial_hovered: Cell::new(-1),
            radial_editor_images: RefCell::new(Vec::new()),
            logged_capabilities: RefCell::new(Vec::new()),
            pressure_writer: CurveWriter::start(|written| match written {
                Err(err) => {
                    let text = format!("{}{err}", t("PressureWriteFailed"));
                    post(move |logic| logic.set_failure(Failed::Curve, text));
                }
                Ok(()) => post(|logic| logic.end_failure(Failed::Curve, "")),
            }),
            pressure_edits: Cell::new(0),
            pen_reading: pens::PenReading::new(),
            first_pens: RefCell::new(None),
            normal_size: Cell::new(None),
        });
        LOGIC.with(|cell| *cell.borrow_mut() = Rc::downgrade(&logic));
        *logic.status_message.borrow_mut() = t("Searching");
        logic.show_status();
        // The one listener of the problem registry: it is called from whatever thread reports,
        // so the problems are posted to the UI thread, where the status line is composed.
        health::listen(|problems| post(move |logic| logic.set_problems(problems)));
        logic.wire();
        logic.apply_localization();
        logic.window().set_system_title_bar(system_title_bar);

        logic.window().set_pressure_preset_value(preset);
        logic.window().set_pressure_value_text(preset.to_string().into());
        logic.draw_pressure_curve(&Curve::of_preset(preset));
        logic.localize_pressure_graph();
        // KWin owns the curve: the toggle stays disabled, and shows the saved mode, until KWin answers.
        logic.window().set_pressure_mode_toggle_checked(pressure_custom);
        logic.update_pressure_mode_ui();
        logic.window().set_auto_start_toggle_checked(auto_start_enabled);
        logic.update_auto_start_ui();
        logic.refresh_binding_ui();
        logic.window().set_version_text_text(format!("v{}", update_service::current_version()).into());
        // Subscribe before the read, so a change during it or before `start_input` is not lost: the
        // monitor only posts to this thread, which takes the event on its loop, after `start_input`.
        // Debounced re-scan when devices are plugged/unplugged.
        match DeviceMonitor::start(Box::new(|| post(|logic| logic.on_device_change()))) {
            Ok(monitor) => *logic.device_monitor.borrow_mut() = Some(monitor),
            Err(err) => log::write_err("PEN", "Device monitor failed to start", &err),
        }
        // Read now, before the bus name is taken: a build that breaks on the devices or the person's files
        // must not count as updated. `start_input` acts on this very read.
        let pens = logic.read_pens();
        *logic.first_pens.borrow_mut() = Some(pens);
        Ok(logic)
    }

    /// Starts the pen readers, the tray watch and the watcher of the session, and acts on the pens
    /// `new` read (which also sets up the virtual device). Called once, after
    /// the bus name is ours: a copy that has to leave must never have acted on a press. For the same
    /// reason a panic or a hang in making the virtual device or a reader is not rolled back by the
    /// updater, which takes the owned name for a running copy.
    pub fn start_input(self: &Rc<Self>) {
        // Both are there until `release_resources`.
        let (Some(radial_menu), Some(buttons)) = (self.radial_menu(), self.buttons.borrow().clone()) else { return };
        let handlers = Self::reader_handlers(&self.config, &radial_menu, &buttons, &self.press_stamps);
        *self.reader.borrow_mut() = Some(RawButtonReader::new(handlers));

        // No tray icon yet: whether a tray host runs comes as an event, after this function.
        self.window().set_exit_menu_item_visible(true);
        tray::follow_watcher(|there| post(move |logic| logic.set_tray_host(there)));

        self.update_sync_status();
        // KWin registers the pen on its own schedule: probe again when it adds or removes a device or restarts.
        if let Err(err) = pressure_curve::watch_devices(|| post(|logic| logic.probe_pressure_curve())) {
            log::write_err("PRESSURE", "KWin device watcher failed to start", &err);
        }
        // The answer comes as an event, after this function; until then the session counts as usable.
        // The gate is closed and the menu taken down on the watcher's own thread: the UI thread may
        // be stuck, and only follows. Weak: the watcher must not keep the menu's thread alive.
        let gate = self.reader.borrow().as_ref().map(RawButtonReader::gate);
        let menu = Arc::downgrade(&radial_menu);
        let watched = session_watch::watch(move |usable| {
            if let Some(gate) = &gate {
                gate.set(usable);
            }
            if !usable {
                if let Some(menu) = menu.upgrade() {
                    menu.close();
                }
            }
            post(|logic| logic.follow_session());
        });
        if let Err(err) = watched {
            log::write_err("SESSION", "Session watcher failed to start, the pen works also behind a lock screen", &err);
        }
        // The read of `new`; a change of the devices since then is queued by the monitor and scanned on the loop.
        let pens = self.first_pens.borrow_mut().take();
        self.act_on_pens(pens.unwrap_or_else(|| self.read_pens()));
        self.settings_ready.set(true);
    }

    /// The handlers of the original's `RawButtonReader` events. They run on the reader
    /// threads: nothing here touches a UI object except through `post`.
    fn reader_handlers(
        config: &Arc<Mutex<Config>>,
        radial_menu: &Arc<RadialMenuHost>,
        buttons: &Arc<ButtonGestures>,
        press_stamps: &Arc<[AtomicU64; 2]>,
    ) -> Handlers {
        let last_ui: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));

        // Fed straight from the HID thread; the host marshals onto its own thread, so the
        // main UI thread is not involved in the menu at all.
        let tapped_host = Arc::clone(radial_menu);
        let contact_host = Arc::clone(radial_menu);
        let moved_host = Arc::clone(radial_menu);
        let range_host = Arc::clone(radial_menu);
        let button_config = Arc::clone(config);
        let button_gestures = Arc::clone(buttons);
        let stamp_host = Arc::clone(radial_menu);
        let stamps = Arc::clone(press_stamps);
        Handlers {
            pen_tapped: Box::new(move |point: Point| tapped_host.tap(point)),
            pen_contact_changed: Box::new(move |touching: bool, at: Option<Point>| contact_host.contact(touching, at)),
            pen_moved: Box::new(move |point: Point| moved_host.hover(point)),
            pen_data_changed: Box::new(move |data: PenData| {
                Self::update_live_status(&last_ui, data.x, data.y, data.pressure, data.max_pressure);
            }),
            // KWin announces no change of the pen->screen binding, so it is read when the
            // pen arrives. This only queues the read.
            pen_entered_range: Box::new(kwin_tablet_binding::request_refresh),
            pen_left_range: Box::new(move || range_host.close()),
            side_button_changed: Box::new(move |hardware_button: i32, change: ButtonChange, pen_point: Point, at: Instant| {
                let Ok(button) = usize::try_from(hardware_button) else { return };
                if button >= 2 { return; }
                if change == ButtonChange::Down {
                    // Taken here, on the pen's thread, in the order the host sees `close`.
                    stamps[button].store(stamp_host.stamp(), Ordering::SeqCst);
                }
                let hold_delay = {
                    let config = button_config.lock().unwrap_or_else(PoisonError::into_inner);
                    Duration::from_millis(u64::from(config.hold_delay_ms))
                };
                let what = match change {
                    ButtonChange::Down => "pressed",
                    ButtonChange::Up => "released",
                    ButtonChange::Cancelled => "cancelled",
                };
                log::write("BUTTON", &format!("Side button {hardware_button} {what} at {},{}", pen_point.x, pen_point.y));
                button_gestures.send(ButtonInput { button, change, at, point: pen_point, hold_delay });
            }),
            status_changed: Box::new(|text: String| post(move |logic| logic.set_device_status(text))),
        }
    }

    /// Connects every callback of the markup to its method. Callbacks hold a weak
    /// reference so the window and the logic do not keep each other alive.
    fn wire(self: &Rc<Self>) {
        macro_rules! bind {
            ($setter:ident, $method:ident) => {{
                let this = Rc::downgrade(self);
                self.window().$setter(move || {
                    if let Some(logic) = this.upgrade() {
                        logic.$method();
                    }
                });
            }};
            ($setter:ident, $method:ident, $($arg:ident),+) => {{
                let this = Rc::downgrade(self);
                self.window().$setter(move |$($arg),+| {
                    if let Some(logic) = this.upgrade() {
                        logic.$method($($arg),+);
                    }
                });
            }};
        }
        bind!(on_top_bar_drag_started, top_bar_on_mouse_down);
        bind!(on_resize_started, resize_started, direction);
        bind!(on_minimize_window_clicked, minimize_window_on_click);
        bind!(on_maximize_window_clicked, maximize_window_on_click);
        bind!(on_close_window_clicked, close_window_on_click);
        bind!(on_sync_clicked, sync_on_click);
        bind!(on_check_updates_clicked, check_updates_on_click);
        bind!(on_back_clicked, back_on_click);
        bind!(on_language_selected, language_on_click, language);
        bind!(on_system_title_bar_clicked, system_title_bar_on_click);
        bind!(on_rescan_pens_clicked, rescan_pens_on_click);
        bind!(on_pressure_preset_changed, pressure_preset_on_value_changed, value);
        bind!(on_pressure_mode_toggled, pressure_mode_on_toggled);
        bind!(on_lower_binding_clicked, lower_binding_on_click);
        bind!(on_upper_binding_clicked, upper_binding_on_click);
        bind!(on_lower_hold_clicked, lower_hold_on_click);
        bind!(on_upper_hold_clicked, upper_hold_on_click);
        bind!(on_auto_start_toggle_changed, auto_start_toggle_on_changed);
        bind!(on_radial_editor_moved, radial_editor_on_moved, x, y);
        bind!(on_radial_editor_exited, radial_editor_on_exited);
        bind!(on_radial_editor_clicked, radial_editor_on_clicked, x, y);
        bind!(on_save_clicked, save_on_click);
        bind!(on_hide_clicked, hide_on_click);
        // OnClosing: cancel and hide; the application keeps running in the tray.
        self.window().window().on_close_requested(|| {
            binding_editor_window::close();
            CloseRequestResponse::HideWindow
        });
        // The settings menu's Exit (shown only without a tray icon).
        self.window().on_exit_clicked(|| post(|logic| logic.close_application()));
        // The compositor owns the maximized state (a double click on the title, a
        // keyboard shortcut, a drag to the screen edge): the glyph follows every resize
        // it reports, not only the window's own button.
        let this = Rc::downgrade(self);
        self.window().window().on_winit_window_event(move |_, event| {
            if let WindowEvent::Resized(size) = event {
                if let Some(logic) = this.upgrade() {
                    logic.window_on_state_changed(slint::PhysicalSize::new(size.width, size.height));
                }
            }
            EventResult::Propagate
        });
    }

    fn update_live_status(
        last_ui: &Mutex<Option<Instant>>,
        x: i32,
        y: i32,
        pressure: i32,
        maximum: i32,
    ) {
        {
            let mut last = last_ui.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            if matches!(*last, Some(previous) if now.duration_since(previous) <= Duration::from_millis(80)) {
                return;
            }
            *last = Some(now);
        }
        let pressure_text = if maximum > 0 { format!("{pressure}/{maximum}") } else { pressure.to_string() };
        let text = format!("X {x}  Y {y}  {} {pressure_text}", t("PressureLive"));
        post(move |logic| logic.window().set_live_status_text(text.into()));
    }

    fn on_gesture(
        config: &Mutex<Config>,
        radial_menu: &Arc<RadialMenuHost>,
        press_stamps: &[AtomicU64; 2],
        held: &mut [Option<Held>; 2],
        event: GestureEvent,
    ) {
        if event.button >= 2 { return; }
        match event.gesture {
            Gesture::HoldEnd => {
                held[event.button] = None;
                log::write("BUTTON", &format!("Side button {} hold ended", event.button));
            }
            Gesture::Tap | Gesture::HoldStart => {
                let binding = {
                    let config = config.lock().unwrap_or_else(PoisonError::into_inner);
                    match (event.button, event.gesture) {
                        (0, Gesture::Tap) => config.lower_button.clone(),
                        (1, Gesture::Tap) => config.upper_button.clone(),
                        (0, Gesture::HoldStart) => config.lower_button_hold.clone(),
                        (1, Gesture::HoldStart) => config.upper_button_hold.clone(),
                        _ => unreachable!(),
                    }
                };
                if event.gesture == Gesture::HoldStart {
                    log::write("BUTTON", &format!("Side button {} hold started", event.button));
                }
                let at = event.point;
                match route(binding.kind, &binding.value, event.gesture) {
                    // A disabled binding: nothing to do (a disabled hold leaves the pen's own action).
                    Route::Nothing => {}
                    Route::Menu => radial_menu.show_from(press_stamps[event.button].load(Ordering::SeqCst), at),
                    Route::Hold => {
                        held[event.button] = action_executor::hold_chord(&binding.value, at).map(|chord| Box::new(chord) as Held);
                    }
                    Route::HoldClearOfMenu => {
                        // An earlier chord's release is queued before this press.
                        held[event.button] = None;
                        held[event.button] = Some(Box::new(QueuedChord::press(radial_menu, binding.value, at)));
                    }
                    Route::Run => run_action(
                        move || {
                            action_executor::execute(binding.kind, &binding.value, Some(at));
                        },
                        start_action_thread,
                        report_action_start,
                    ),
                    Route::RunClearOfMenu => radial_menu.run_clear_of_menu(Box::new(move || {
                        action_executor::execute(binding.kind, &binding.value, Some(at));
                    })),
                }
            }
        }
    }

    /// The session was locked, left or came back: brings the readers to what the gate says now,
    /// not to what it said when this was posted. The gate already stops every action; closing the
    /// nodes here is tidiness. The virtual device stays open.
    fn follow_session(&self) {
        let Some(usable) = self.reader.borrow().as_ref().map(RawButtonReader::usable) else { return };
        if self.pen_reading.follows(usable) {
            return;
        }
        if usable {
            log::write("SESSION", "The session is usable again: the pens are read");
            self.rescan_all();
        } else {
            log::write("SESSION", "The session is locked or not active: the pens are not read");
            self.configure_active_pens(Vec::new());
            self.pen_reading.stopped();
        }
    }

    /// The settings window of the current show.
    fn window(&self) -> MainWindow {
        self.window.borrow().clone_strong()
    }

    /// Puts a new window with the closed one's state in its place (see `window_state`).
    fn renew_window(self: &Rc<Self>) {
        match window_state::successor(&self.window(), self.normal_size.get()) {
            Ok(window) => {
                self.window.replace(window);
                self.wire();
                // The pointer that hovered a sector of the closed window is not over this one.
                self.radial_editor_on_exited();
            }
            Err(err) => log::write_err("UI", "Main window could not be renewed, the closed one is shown again", &err),
        }
    }

    /// Keeps the open question above the settings window. A question may come while the window is
    /// hidden (a found update), so it stands alone then and gets its owner at the next show.
    fn own_confirm_dialog(&self) {
        CONFIRM.with(|slot| {
            if let Some((dialog, _)) = slot.borrow().as_ref() {
                set_owner(dialog, &self.window());
            }
        });
    }

    /// The shared config under its lock.
    fn config(&self) -> MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new status message. The status line is the message and the active problems.
    pub(crate) fn set_device_status(&self, text: impl Into<SharedString>) {
        let text: SharedString = text.into();
        *self.status_message.borrow_mut() = text.to_string();
        self.status_failure.set(None);
        self.show_status();
    }

    /// A status message that stays only until the same action succeeds (`end_failure`).
    fn set_failure(&self, failed: Failed, text: impl Into<SharedString>) {
        self.set_device_status(text);
        self.status_failure.set(Some(failed));
    }

    /// `ended` succeeded: `text` replaces the message if that tells its failure.
    fn end_failure(&self, ended: Failed, text: impl Into<SharedString>) {
        if ends_failure(self.status_failure.get(), ended) {
            self.set_device_status(text);
        }
    }

    /// "Settings saved", or nothing while something still waits for Save: it would claim more than was written.
    fn saved_text(&self) -> String {
        if self.window().get_save_button_enabled() {
            return String::new();
        }
        format!("{}{}", t("SettingsSaved"), Config::config_path().display())
    }

    /// The active problems changed (`health`).
    fn set_problems(&self, problems: Vec<(Problem, String)>) {
        *self.problems.borrow_mut() = problems;
        self.show_status();
    }

    /// The one place the status line's text is set. The line elides what does not fit and
    /// shows the whole text in its tooltip.
    fn show_status(&self) {
        let text = compose_status(&self.status_message.borrow(), &self.problems.borrow());
        self.window().set_device_status_text(text.into());
    }

    /// The StatusNotifier watcher came, was replaced or left (`tray::follow_watcher`). Slint
    /// registers an icon once and never again, so every new watcher gets a new icon.
    fn set_tray_host(&self, there: bool) {
        self.tray.borrow_mut().take();
        let tray = if there { tray::create() } else { None };
        // Without a tray icon the settings menu is the way to Exit.
        self.window().set_exit_menu_item_visible(tray.is_none());
        *self.tray.borrow_mut() = tray;
    }

    /// `window.Show()`; the `Loaded` event (the first-run offer) follows the first show.
    pub fn show(self: &Rc<Self>) {
        if self.loaded.get() && !self.window().window().is_visible() {
            self.renew_window();
        }
        self.read_auto_start();
        // KWin's curve may have been changed in System Settings since the window was last shown.
        self.probe_pressure_curve();
        if let Err(err) = self.window().show() {
            log::write_err("UI", "Main window could not be shown", &err);
            return;
        }
        self.own_confirm_dialog();
        if !self.loaded.replace(true) {
            self.refresh_previous_button();
            post(|logic| logic.on_loaded());
        }
    }

    // Device hot-plug: the monitor's burst of events restarts one single-shot timer.
    fn on_device_change(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.rescan_timer.start(TimerMode::SingleShot, Duration::from_millis(800), move || {
            if let Some(logic) = this.upgrade() {
                logic.rescan_all();
            }
        });
    }

    /// A second launch of the program. Wayland raises a window only with the launcher's
    /// activation token; the windowing backend reads it from the environment (and clears
    /// it) when it creates the window, which happens on every show of a hidden window.
    pub fn activate(self: &Rc<Self>, token: Option<String>) {
        if self.is_in_front() {
            return;
        }
        if let Some(token) = token {
            std::env::set_var("XDG_ACTIVATION_TOKEN", token);
        }
        self.show_settings();
    }

    /// Whether the settings window is shown and has the focus, or is on its way there: one that was
    /// just shown has no window of the compositor yet (Slint creates it once the desktop has told
    /// its color scheme) and comes up in front by itself. It has no size to hand to a successor either.
    fn is_in_front(&self) -> bool {
        let window = self.window();
        window.window().is_visible() && window.window().with_winit_window(|window| window.has_focus()).unwrap_or(true)
    }

    /// Brings the settings window to the front. A Wayland client can neither restore its minimized
    /// window nor raise a covered one, but a new window comes up in front: such a window is closed,
    /// and `show` puts a new one with its state in its place. The binding editor stays open.
    pub fn show_settings(self: &Rc<Self>) {
        if self.is_in_front() {
            return;
        }
        let replaced = self.window().window().is_visible();
        if replaced {
            let _ = self.window().hide();
        }
        self.show();
        if replaced {
            binding_editor_window::follow(&self.window());
            // A question is minimized together with its owner: it is shown anew too.
            CONFIRM.with(|slot| {
                if let Some((dialog, answer)) = slot.borrow_mut().as_mut() {
                    show_confirm_anew(dialog, answer);
                }
            });
            self.own_confirm_dialog();
        }
    }

    // The window is borderless, so the top bar acts as the title bar.
    fn top_bar_on_mouse_down(&self) {
        self.window().window().with_winit_window(|window| {
            if let Err(err) = window.drag_window() {
                log::write_err("UI", "Window drag failed", &err);
            }
        });
        self.end_press();
    }

    /// The compositor keeps the button release of a move or a resize it was handed. The markup
    /// must not wait for it: the area that saw the press would take every later click.
    /// On the next turn of the loop, because the press itself is still being delivered here.
    fn end_press(&self) {
        let ended = self.window().as_weak().upgrade_in_event_loop(|window| {
            // Outside the window, so nothing takes the release for a click.
            let position = slint::LogicalPosition::new(-1.0, -1.0);
            for event in [
                PointerEvent::PointerReleased { position, button: PointerEventButton::Left },
                PointerEvent::PointerExited,
            ] {
                if let Err(err) = window.window().dispatch_event_with_result(event) {
                    log::write_err("UI", "The end of a window drag was not delivered", &err);
                }
            }
        });
        if let Err(err) = ended {
            log::write_err("UI", "The end of a window drag was not delivered", &err);
        }
    }

    // The edge-resize hit testing of the original's WM_NCHITTEST hook: the markup's edge
    // areas report the direction and the window manager runs the resize.
    fn resize_started(&self, direction: SharedString) {
        let direction = match direction.as_str() {
            "n" => ResizeDirection::North,
            "s" => ResizeDirection::South,
            "w" => ResizeDirection::West,
            "e" => ResizeDirection::East,
            "nw" => ResizeDirection::NorthWest,
            "ne" => ResizeDirection::NorthEast,
            "sw" => ResizeDirection::SouthWest,
            "se" => ResizeDirection::SouthEast,
            _ => return,
        };
        self.window().window().with_winit_window(|window| {
            if let Err(err) = window.drag_resize_window(direction) {
                log::write_err("UI", "Window resize failed", &err);
            }
        });
        self.end_press();
    }

    fn minimize_window_on_click(&self) {
        self.window().window().set_minimized(true);
    }

    fn maximize_window_on_click(&self) {
        let window = self.window();
        window.window().set_maximized(!is_maximized(&window));
    }

    fn close_window_on_click(&self) {
        self.hide();
    }

    // Keeps the maximize glyph of the markup in step with the window state, and remembers the size
    // the window has while it is not maximized. `size` is the event's: the window's own is still the old one.
    fn window_on_state_changed(&self, size: slint::PhysicalSize) {
        let window = self.window();
        let maximized = is_maximized(&window);
        window.set_window_maximized(maximized);
        if !maximized {
            self.normal_size.set(Some(size.to_logical(window.window().scale_factor())));
        }
    }

    fn pressure_preset_on_value_changed(&self, value: i32) {
        self.pressure_preset_shown(value);
        self.pressure_edits.set(self.pressure_edits.get().wrapping_add(1));
        if self.window().get_pressure_mode_toggle_checked() {
            self.pressure_writer.set(Curve::of_preset(value));
        }
        self.mark_dirty();
    }

    // The Default/Custom toggle: Custom applies the slider's preset curve, Default the straight line.
    fn pressure_mode_on_toggled(&self) {
        self.pressure_edits.set(self.pressure_edits.get().wrapping_add(1));
        self.update_pressure_mode_ui();
        let preset = self.window().get_pressure_preset_value();
        self.pressure_preset_shown(preset);
        let curve = if self.window().get_pressure_mode_toggle_checked() {
            Curve::of_preset(preset)
        } else {
            Curve::LINEAR
        };
        self.pressure_writer.set(curve);
        self.mark_dirty();
    }

    // Reads the curve KWin applies to the pen now; the answer decides whether the toggle is usable.
    // Runs at startup and on every pen rescan (Refresh, hot-plug), so a pen that appears later is picked up.
    pub(super) fn probe_pressure_curve(&self) {
        let seen = self.pressure_edits.get();
        // Through the writer's queue: the answer is never older than a write queued before it.
        self.pressure_writer.read(move |result| post(move |logic| logic.apply_kwin_pressure(&result, seen)));
    }

    // KWin's curve is the truth (see `Controls::from_kwin`); nothing is written until the user
    // touches a control. An answer to a read queued before the user's last edit is stale:
    // it may only decide whether the toggle is usable, not overwrite what the edit set.
    fn apply_kwin_pressure(&self, answer: &Result<Curve, PressureError>, seen_edits: u32) {
        if let Err(err) = answer {
            log::write_err("PRESSURE", "KWin pressure curve unavailable", err);
        }
        let controls = Controls::from_kwin(answer);
        self.window().set_pressure_mode_toggle_enabled(controls.enabled);
        if self.pressure_edits.get() == seen_edits {
            self.window().set_pressure_mode_toggle_checked(controls.custom);
            if let Some(preset) = controls.preset {
                self.window().set_pressure_preset_value(preset);
                self.pressure_preset_shown(preset);
            } else if let (true, Ok(curve)) = (controls.custom, answer) {
                // Drawn in System Settings: no slider position gives it, the graph shows it as it is.
                self.window().set_pressure_value_text("—".into());
                self.draw_pressure_curve(curve);
            } else {
                self.pressure_preset_shown(self.window().get_pressure_preset_value());
            }
        }
        self.update_pressure_mode_ui();
    }

    fn pressure_preset_shown(&self, preset: i32) {
        self.window().set_pressure_value_text(preset.to_string().into());
        self.draw_pressure_curve(&Curve::of_preset(preset));
    }

    // The Save button is only active once a saveable setting has changed since
    // the last save (or since the window opened).
    fn mark_dirty(&self) {
        if self.settings_ready.get() {
            self.window().set_save_button_enabled(true);
        }
    }

    // The axes and the diagonal are in the markup; this is the SVG path of the curve KWin applies.
    fn draw_pressure_curve(&self, curve: &Curve) {
        const LEFT: f64 = 28.0;
        const TOP: f64 = 8.0;
        const RIGHT: f64 = 158.0;
        const BOTTOM: f64 = 68.0;
        let at = |(x, y): (f64, f64)| format!("{:.3} {:.3}", LEFT + x * (RIGHT - LEFT), BOTTOM - y * (BOTTOM - TOP));
        let commands = format!("M {} C {} {} {}", at((0.0, 0.0)), at(curve.p1), at(curve.p2), at((1.0, 1.0)));
        self.window().set_pressure_curve_commands(commands.into());
    }

    fn localize_pressure_graph(&self) {
        self.window().set_graph_width_text(t("GraphWidth").into());
        self.window().set_graph_pressure_text(t("GraphPressure").into());
        self.window().set_graph_linear_text(t("GraphLinear").into());
        self.window().set_graph_selected_text(t("GraphSelected").into());
    }

    fn hide_on_click(&self) {
        self.hide();
    }

    /// Hides the settings window to the tray, with the binding editor it owns.
    fn hide(&self) {
        binding_editor_window::close();
        let _ = self.window().hide();
    }

    fn language_on_click(&self, language: SharedString) {
        // The lock is held for the change only: the pen threads read the configuration on
        // every side-button press and must not wait for the disk.
        // The shared configuration changes only after the file is written.
        let mut snapshot = self.config().clone();
        snapshot.language = language.to_string();
        if let Err(err) = snapshot.save() {
            log::write_err("CONFIG", "Settings save failed", &err);
            self.set_failure(Failed::Save, format!("{}{err}", t("SettingsSaveFailed")));
            return;
        }
        self.config().language = snapshot.language;
        localization::set_language(&language);
        self.apply_localization();
        // The last message was written in the old language, and this change was just saved.
        self.set_device_status(self.saved_text());
        // The problem part of the status line is composed from the registry in the new language.
        self.set_problems(health::active());
        self.refresh_binding_ui();
        let resolver = self.new_resolver();
        self.refresh_pen_list(&resolver, &resolver.resolve_active_inputs());
        self.update_sync_status();
        self.localize_pressure_graph();
        binding_editor_window::follow_language(&self.window());
    }

    // `no-frame` in the markup is bound to this property, so the window backend swaps the
    // frame (and the markup drops its own header and edge strips) without a restart.
    fn system_title_bar_on_click(&self) {
        let (enabled, snapshot) = {
            let mut config = self.config();
            config.system_title_bar = !config.system_title_bar;
            (config.system_title_bar, config.clone())
        };
        if let Err(err) = snapshot.save() {
            self.config().system_title_bar = !enabled;
            log::write_err("CONFIG", "Settings save failed", &err);
            self.set_failure(Failed::Save, format!("{}{err}", t("SettingsSaveFailed")));
            return;
        }
        self.window().set_system_title_bar(enabled);
        self.end_failure(Failed::Save, self.saved_text());
    }

    fn apply_localization(&self) {
        if let Some(tray) = self.tray.borrow().as_ref() {
            tray::localize(tray);
        }
        let window = &self.window();
        window.set_pen_database_menu_item_text(t("PenDatabase").into());
        window.set_settings_button_tooltip(t("Settings").into());
        window.set_language_menu_item_text(t("Language").into());
        window.set_system_title_bar_menu_item_text(t("SystemTitleBar").into());
        window.set_sync_menu_item_text(t("Sync").into());
        window.set_exit_menu_item_text(t("ExitApp").into());
        window.set_status_group_text(t("Status").into());
        window.set_detected_pens_group_text(t("DetectedPens").into());
        window.set_refresh_pens_button_text(t("Refresh").into());
        window.set_pressure_group_text(t("Pressure").into());
        window.set_pressure_description_text(t("PressureDescription").into());
        window.set_side_buttons_group_text(t("SideButtons").into());
        window.set_startup_group_text(t("Startup").into());
        window.set_radial_editor_group_text(t("RadialEditor").into());
        // Until a pen is seen; one in range writes the line anew with its next report.
        window.set_live_status_text(format!("X —  Y —  {} —", t("PressureLive")).into());
        self.update_pressure_mode_ui();
        self.update_auto_start_ui();
        window.set_save_button_text(t("Save").into());
        window.set_hide_button_text(t("Minimize").into());
        window.set_updates_button_text(t("CheckUpdates").into());
        window.set_back_button_text(t("UpdateBackButton").into());
        window.set_minimize_window_button_tooltip(t("Minimize").into());
        window.set_maximize_window_button_tooltip(t("Maximize").into());
        window.set_restore_window_button_tooltip(t("Restore").into());
        window.set_close_window_button_tooltip(t("Close").into());
    }

    fn update_pressure_mode_ui(&self) {
        let custom = self.window().get_pressure_mode_toggle_checked();
        self.window().set_pressure_editor_panel_enabled(custom);
        self.window().set_pressure_mode_text_text(t(if custom { "Custom" } else { "Default" }).into());
        self.window().set_pressure_mode_text_color(if custom {
            Color::from_rgb_u8(0x00, 0xB7, 0xFF)
        } else {
            Color::from_rgb_u8(0x88, 0x88, 0x88)
        });
    }

    // Toggling only marks a pending change; the system autostart entry is written
    // in save_on_click, so nothing changes on the machine until the user saves.
    fn auto_start_toggle_on_changed(&self) {
        self.update_auto_start_ui();
        self.mark_dirty();
    }

    /// Shows the autostart entry as it is now: System Settings can switch it too. Not while the
    /// toggle holds a change that is not saved yet; returns whether it does.
    fn read_auto_start(&self) -> bool {
        let toggled = self.window().get_auto_start_toggle_checked() != self.config().auto_start_enabled;
        if !toggled {
            let enabled = auto_start_manager::is_enabled();
            self.config().auto_start_enabled = enabled;
            self.window().set_auto_start_toggle_checked(enabled);
            self.update_auto_start_ui();
        }
        toggled
    }

    fn update_auto_start_ui(&self) {
        let enabled = self.window().get_auto_start_toggle_checked();
        self.window().set_auto_start_text_text(t(if enabled { "EnabledState" } else { "DisabledState" }).into());
        self.window().set_auto_start_text_color(if enabled {
            Color::from_rgb_u8(0x00, 0xB7, 0xFF)
        } else {
            Color::from_rgb_u8(0x88, 0x88, 0x88)
        });
    }

    /// Gives up the tray icon, the input hooks and the menu thread.
    /// Shared by the normal exit and by the update restart, which replaces this
    /// process and must not leave a ghost tray icon or a live hook behind.
    pub fn release_resources(&self) {
        self.device_monitor.borrow_mut().take();
        // The reader drops first: its handlers hold the radial host.
        self.reader.borrow_mut().take();
        self.buttons.borrow_mut().take();
        self.radial_menu.borrow_mut().take();
        self.tray.borrow_mut().take();
    }

    pub fn close_application(&self) {
        // First of all: a second start must find either a running copy or a free lock, not a copy
        // that is on its way out.
        crate::app_service::give_up_name();
        self.release_resources();
        if let Err(err) = slint::quit_event_loop() {
            log::write_err("UI", "Event loop could not be stopped", &err);
        }
    }

    /// The shared radial host, if it has not been released yet.
    fn radial_menu(&self) -> Option<Arc<RadialMenuHost>> {
        self.radial_menu.borrow().clone()
    }
}

/// Runs a button's action off the gesture thread and tells `outcome` whether it got a thread. A refusal
/// must not panic (as `std::thread::spawn` does): that ends the gesture thread, and both buttons with it.
fn run_action<A>(
    action: A,
    start: impl FnOnce(A) -> std::io::Result<()>,
    outcome: impl FnOnce(Option<std::io::Error>),
) {
    outcome(start(action).err());
}

fn start_action_thread(action: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name("SkyFeather.Action".into()).spawn(action).map(drop)
}

fn report_action_start(refused: Option<std::io::Error>) {
    match refused {
        Some(err) => {
            log::write_err("ACTION", "A button's action got no thread", &err);
            health::report(Problem::ActionThread, err.to_string());
        }
        None => health::clear(Problem::ActionThread),
    }
}

/// The status line: the last message and, when problems are active, ` · ⚠ ` and their texts
/// separated by `; `.
fn compose_status(message: &str, problems: &[(Problem, String)]) -> String {
    if problems.is_empty() {
        return message.to_string();
    }
    // The access rules come before all: they explain the others, and their command must not be cut off.
    let (rules, others): (Vec<_>, Vec<_>) = problems
        .iter()
        .partition(|(problem, _)| matches!(problem, Problem::UdevRules | Problem::UdevApply | Problem::UdevPen));
    let command_first = !rules.is_empty();
    let texts: Vec<String> = rules.into_iter().chain(others).map(|(problem, detail)| problem.text(detail)).collect();
    let texts = texts.join("; ");
    if command_first && !message.is_empty() {
        return format!("⚠ {texts} · {message}");
    }
    if message.is_empty() { format!("⚠ {texts}") } else { format!("{message} · ⚠ {texts}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_feather_base::ButtonBinding;

    #[test]
    fn a_refused_action_thread_is_told_and_nothing_panics() {
        let mut told = None;
        run_action(
            || panic!("an action without a thread must not run"),
            |_| Err(std::io::Error::other("no threads left")),
            |refused| told = Some(refused.map(|err| err.to_string())),
        );
        assert_eq!(told, Some(Some("no threads left".to_string())));
    }

    fn start(installed: bool, save_works: bool, enable_works: bool) -> (bool, bool, Vec<&'static str>) {
        let mut config = Config { is_fresh_install: true, auto_start_enabled: false, ..Config::default() };
        let calls = RefCell::new(Vec::new());
        let saved = first_start(
            &mut config,
            installed,
            false,
            |_| {
                calls.borrow_mut().push("save");
                if save_works { Ok(()) } else { Err(std::io::Error::other("full")) }
            },
            || {
                calls.borrow_mut().push("enable");
                if enable_works { Ok(()) } else { Err(std::io::Error::other("denied")) }
            },
        );
        (saved.is_ok(), config.auto_start_enabled, calls.into_inner())
    }

    #[test]
    fn a_first_start_that_cannot_save_enables_nothing() {
        assert_eq!(start(true, false, true), (false, false, vec!["save"]));
    }

    #[test]
    fn a_copy_that_is_not_installed_saves_and_enables_nothing() {
        assert_eq!(start(false, true, true), (true, false, vec!["save"]));
    }

    #[test]
    fn an_installed_copy_enables_autostart_between_recording_and_ending_the_debt() {
        assert_eq!(start(true, true, true), (true, true, vec!["save", "enable", "save"]));
    }

    #[test]
    fn a_failed_enable_leaves_autostart_off() {
        assert_eq!(start(true, true, false), (true, false, vec!["save", "enable"]));
    }

    /// One start as `new` makes it: `file` is the saved settings (`None` before the first save), `entry` the autostart
    /// entry (`None` no file, `Some(on)` a file that is switched on or off), `saves` whether each save in turn works
    /// (those not listed do). Returns the settings in memory afterwards and the number of saves tried, or `None`
    /// when it was no first start.
    fn next_start(
        file: &mut Option<Config>,
        entry: &mut Option<bool>,
        installed: bool,
        saves: &[bool],
        enable_works: bool,
    ) -> Option<(Config, usize)> {
        let mut config = match file {
            Some(saved) => Config { is_fresh_install: false, ..saved.clone() },
            None => Config { is_fresh_install: true, ..Config::default() },
        };
        config.auto_start_enabled = *entry == Some(true);
        if !is_first_start(&config, installed) {
            return None;
        }
        let decided = entry.is_some();
        let mut tried = 0;
        let saved = first_start(
            &mut config,
            installed,
            decided,
            |settings| {
                let works = saves.get(tried).copied().unwrap_or(true);
                tried += 1;
                if !works {
                    return Err(std::io::Error::other("full"));
                }
                *file = Some(settings.clone());
                Ok(())
            },
            || {
                if !enable_works {
                    return Err(std::io::Error::other("denied"));
                }
                *entry = Some(true);
                Ok(())
            },
        );
        assert_eq!(saved.is_ok(), saves.iter().take(tried).all(|&works| works));
        Some((config, tried))
    }

    /// The switch turned and Save clicked, as `save_on_click` does it: `applied` whether the entry could be changed.
    fn choose(
        memory: &mut Config,
        file: &mut Option<Config>,
        entry: &mut Option<bool>,
        on: bool,
        applied: bool,
        save_works: bool,
    ) {
        if applied {
            *entry = match auto_start_switch(on, memory.auto_start_default_owed) {
                Switch::On => Some(true),
                Switch::Remove => None,
                Switch::Refuse => Some(false),
            };
            memory.auto_start_enabled = on;
        }
        let mut snapshot = memory.clone();
        end_owed_by_choice(&mut snapshot, applied);
        if save_works {
            *file = Some(snapshot.clone());
            *memory = snapshot;
        }
    }

    fn owed(file: &Option<Config>) -> Option<bool> {
        file.as_ref().map(|saved| saved.auto_start_default_owed)
    }

    /// The settings a copy that is not installed leaves at its first start: the default owed.
    fn left_by_another_copy() -> (Option<Config>, Option<bool>, Config) {
        let (mut file, mut entry) = (None, None);
        let (memory, _) = next_start(&mut file, &mut entry, false, &[], true).unwrap();
        (file, entry, memory)
    }

    #[test]
    fn a_fresh_installed_copy_enables_autostart_and_owes_nothing() {
        let (mut file, mut entry) = (None, None);
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_some());
        assert_eq!(entry, Some(true));
        assert_eq!(owed(&file), Some(false));
    }

    #[test]
    fn the_autostart_default_left_by_another_copy_is_applied_once_by_the_installed_one() {
        let (mut file, mut entry, _) = left_by_another_copy();
        assert_eq!(entry, None);
        assert_eq!(owed(&file), Some(true));
        assert!(next_start(&mut file, &mut entry, false, &[], true).is_none());
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_some());
        assert_eq!(entry, Some(true));
        assert_eq!(owed(&file), Some(false));
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_none());
    }

    #[test]
    fn settings_that_owe_nothing_are_not_saved_again_by_the_installed_copy() {
        let (mut file, mut entry) = (Some(Config::default()), None);
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_none());
        assert_eq!(entry, None);
    }

    #[test]
    fn the_autostart_default_is_not_applied_over_a_choice_of_the_person() {
        let (mut file, mut entry, mut memory) = left_by_another_copy();
        for on in [true, false] {
            choose(&mut memory, &mut file, &mut entry, on, true, true);
            assert_eq!(memory.auto_start_enabled, on);
            assert_eq!(owed(&file), Some(false));
        }
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_none());
        assert_eq!(entry, None);
    }

    #[test]
    fn an_autostart_entry_that_is_there_leaves_nothing_owed() {
        for there in [true, false] {
            let (mut file, mut entry) = (None, Some(there));
            assert!(next_start(&mut file, &mut entry, false, &[], true).is_some());
            assert_eq!(entry, Some(there));
            assert_eq!(owed(&file), Some(false));
        }
    }

    #[test]
    fn a_first_start_that_cannot_save_keeps_the_autostart_default_owed() {
        for installed in [true, false] {
            let (mut file, mut entry) = (None, None);
            let (config, _) = next_start(&mut file, &mut entry, installed, &[false], true).unwrap();
            assert!(config.auto_start_default_owed, "installed: {installed}");
            assert_eq!(entry, None);
            assert!(file.is_none());
        }
    }

    #[test]
    fn an_entry_that_cannot_be_written_leaves_the_default_owed_and_saves_nothing_again() {
        let (mut file, mut entry) = (None, None);
        let (config, saves) = next_start(&mut file, &mut entry, true, &[], false).unwrap();
        assert!(config.auto_start_default_owed);
        assert_eq!((saves, owed(&file), entry), (1, Some(true), None));
        let (config, saves) = next_start(&mut file, &mut entry, true, &[], false).unwrap();
        assert!(config.auto_start_default_owed);
        assert_eq!((saves, owed(&file), entry), (0, Some(true), None));
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_some());
        assert_eq!((owed(&file), entry), (Some(false), Some(true)));
    }

    #[test]
    fn a_paid_default_that_cannot_be_recorded_is_recorded_at_the_next_start() {
        let (mut file, mut entry) = (None, None);
        let (config, _) = next_start(&mut file, &mut entry, true, &[true, false], true).unwrap();
        assert!(config.auto_start_default_owed);
        assert_eq!((owed(&file), entry), (Some(true), Some(true)));
        let (_, saves) = next_start(&mut file, &mut entry, true, &[], true).unwrap();
        assert_eq!((saves, owed(&file), entry), (1, Some(false), Some(true)));
    }

    #[test]
    fn a_switch_on_that_failed_does_not_end_the_debt() {
        let (mut file, mut entry, mut memory) = left_by_another_copy();
        choose(&mut memory, &mut file, &mut entry, true, false, true);
        assert_eq!((owed(&file), entry), (Some(true), None));
    }

    #[test]
    fn switched_off_again_stays_off_also_when_no_save_worked() {
        let (mut file, mut entry, mut memory) = left_by_another_copy();
        for on in [true, false] {
            choose(&mut memory, &mut file, &mut entry, on, true, false);
        }
        assert_eq!((owed(&file), entry), (Some(true), Some(false)));
        assert!(next_start(&mut file, &mut entry, true, &[], true).is_some());
        assert_eq!((owed(&file), entry), (Some(false), Some(false)));
    }

    #[test]
    fn left_over_keys_of_a_screenshot_binding_are_dropped() {
        let binding = |kind, value| ButtonBinding::new("x", kind, value);
        let mut config = Config {
            lower_button: binding(ActionKind::ScreenClip, "CTRL+Z"),
            upper_button: binding(ActionKind::ScreenClip, "/usr/bin/gimp"),
            lower_button_hold: binding(ActionKind::Keys, "CTRL+Z"),
            upper_button_hold: binding(ActionKind::ScreenClip, "CTRL+Z"),
            radial_center: binding(ActionKind::ScreenClip, "CTRL+Z"),
            ..Config::default()
        };
        for sector in &mut config.radial {
            sector.kind = ActionKind::ScreenClip;
            sector.value = "CTRL+Z".into();
        }
        config.radial[0].value.clear();
        drop_left_over_keys(&mut config);
        assert_eq!(config.lower_button.value, "");
        assert_eq!(config.upper_button.value, "/usr/bin/gimp");
        assert_eq!(config.lower_button_hold.value, "CTRL+Z");
        assert_eq!(config.upper_button_hold.value, "");
        assert_eq!(config.radial_center.value, "");
        assert!(config.radial.iter().all(|sector| sector.value.is_empty()));
    }

    #[test]
    fn a_failure_message_ends_only_with_the_success_of_the_same_action() {
        assert!(ends_failure(Some(Failed::Save), Failed::Save));
        assert!(!ends_failure(Some(Failed::Curve), Failed::Save));
        assert!(!ends_failure(None, Failed::Curve));
    }

    #[test]
    fn only_an_action_with_a_mouse_button_goes_behind_the_menu() {
        assert_eq!(route(ActionKind::Keys, "CTRL+Z", Gesture::Tap), Route::Run);
        assert_eq!(route(ActionKind::Keys, "CTRL+LMB", Gesture::Tap), Route::RunClearOfMenu);
        assert_eq!(route(ActionKind::RightClick, "", Gesture::Tap), Route::RunClearOfMenu);
        assert_eq!(route(ActionKind::Keys, "ALT+RMB", Gesture::HoldStart), Route::HoldClearOfMenu);
        assert_eq!(route(ActionKind::Keys, "SPACE", Gesture::HoldStart), Route::Hold);
        assert_eq!(route(ActionKind::RadialMenu, "", Gesture::Tap), Route::Menu);
        assert_eq!(route(ActionKind::None, "", Gesture::HoldStart), Route::Nothing);
    }

    #[test]
    fn status_is_the_message_alone_without_problems() {
        assert_eq!(compose_status("Settings saved", &[]), "Settings saved");
    }

    #[test]
    fn active_problems_follow_the_message() {
        let problems = vec![
            (Problem::PenReader, "ELAN".to_string()),
            (Problem::RadialMenu, String::new()),
        ];
        let text = compose_status("Settings saved", &problems);
        assert_eq!(
            text,
            format!("Settings saved · ⚠ {}; {}", Problem::PenReader.text("ELAN"), Problem::RadialMenu.text(""))
        );
        assert!(compose_status("", &problems).starts_with("⚠ "));
        for access in [Problem::UdevRules, Problem::UdevApply, Problem::UdevPen] {
            let rules = [problems.clone(), vec![(access, "sudo sh x".to_string())]].concat();
            assert!(compose_status("Settings saved", &rules).starts_with(&format!("⚠ {}; ", access.text("sudo sh x"))));
        }
    }

    #[test]
    fn a_worker_the_system_gives_no_thread_ends_as_a_failed_job() {
        let (sender, receiver) = std::sync::mpsc::channel::<Result<(), String>>();
        start_worker(
            |_body| Err(std::io::Error::other("no more threads")),
            || Ok(()),
            Err,
            move |result| sender.send(result).unwrap(),
        );
        assert_eq!(receiver.try_recv(), Ok(Err("no more threads".to_owned())));
    }
}
