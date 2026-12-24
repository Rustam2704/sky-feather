// Program.cs + App.xaml.cs
use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sky_feather_base::log;
use sky_feather_base::localization::t;
use sky_feather_input::{action_executor, auto_start_manager, kwin_tablet_binding, output_listener};

slint::include_modules!();

mod app_service;
mod binding_editor_window;
mod main_window;
mod tray;
mod trial;
#[cfg(test)]
mod ui_tests;
mod udev_rules;
mod update_service;
mod updater;
mod window_owner;

use main_window::MainWindowLogic;

/// The outcome of the single-instance check.
enum Instance {
    /// This process owns the lock (or none could be created); the file is held for the
    /// life of the process, which releases it on exit.
    Owned(#[allow(dead_code)] Option<File>),
    /// Another instance holds the lock; its file, to wait for it.
    Other(File),
}

fn main() -> ExitCode {
    // Every return of `start`, the early ones too, passes here: the log is written by its own
    // thread, which ends with the process.
    let code = start();
    log::flush();
    code
}

fn start() -> ExitCode {
    // Velopack's startup hooks (Program.cs): nothing on Linux, there is no installer
    // that runs the application with install / update / uninstall events.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = updater::main(&args) {
        return ExitCode::from(code as u8);
    }

    if args.first().is_some_and(|word| word == udev_rules::SUBCOMMAND) {
        if args.len() != 1 {
            eprintln!("usage: sky-feather {}", udev_rules::SUBCOMMAND);
            return ExitCode::from(2);
        }
        return match udev_rules::print() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("sky-feather: {err}");
                ExitCode::FAILURE
            }
        };
    }

    // App.OnStartup
    let lock = match acquire_single_instance() {
        Instance::Owned(file) => file,
        Instance::Other(file) => match second_start(file, &args) {
            Ok(file) => Some(file),
            Err(code) => return code,
        },
    };
    // The three unhandled-exception hooks of the original become one.
    std::panic::set_hook(Box::new(|info| {
        log::write("PROCESS", &format!("Unhandled process exception: {info}"));
        log::flush();
    }));
    log::write("APP", "Started");

    let code = run(&args);

    // App.OnExit
    log::write("APP", "Stopped");
    drop(lock);
    code
}

/// What the user is told when the program cannot start (it has no window to say it in).
fn startup_failure_text(reason: &str) -> String {
    sky_feather_base::localization::t("StartFailed").replace("{0}", reason)
}

fn report_startup_failure(reason: &str) {
    log::write("APP", &format!("Cannot start: {reason}"));
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Sky Feather")
        .set_description(startup_failure_text(reason))
        .show();
}

fn has_argument(args: &[String], name: &str) -> bool {
    args.iter().any(|argument| argument.eq_ignore_ascii_case(name))
}

/// A note that the updater words in English for every language: the key of its text and what follows the text.
fn worded_note(note: &str) -> Option<(&'static str, String)> {
    if let Some(reason) = note.strip_prefix(updater::UPDATE_FAILED_NOTE) {
        return Some(("UpdateFailed", reason.to_string()));
    }
    (note == updater::UP_TO_DATE_NOTE).then(|| ("UpdateUpToDate", update_service::current_version().to_string()))
}

fn update_note_text(note: &str) -> String {
    if let Some((key, rest)) = worded_note(note) {
        return format!("{}{rest}", t(key));
    }
    let Some((kind, version)) = note.split_once(' ') else { return note.to_string() };
    let key = match kind {
        "updated" => "UpdateDone",
        "back" => "UpdateBackDone",
        "came-back" => "UpdateCameBack",
        _ => return note.to_string(),
    };
    if version.is_empty() { return note.to_string() }
    t(key).replace("{0}", version)
}

/// The named mutex `Local\SkyFeather.SingleInstance` becomes an exclusive advisory lock
/// on a file in the user's runtime directory. Whether another copy runs is decided by the bus name
/// (`run`); the lock serves a second start before anything is built (`second_start`).
fn acquire_single_instance() -> Instance {
    // Per user in both cases: the runtime directory, else the app's own data folder
    // (never the shared temporary directory, where another user's file would be found).
    let directory = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(sky_feather_base::app_paths::root);
    if let Err(err) = std::fs::create_dir_all(&directory) {
        log::write_err("APP", "Single-instance lock folder could not be created", &err);
    }
    let path = directory.join("sky-feather.lock");
    let file = match OpenOptions::new().create(true).truncate(false).write(true).open(&path) {
        Ok(file) => file,
        Err(err) => {
            log::write_err("APP", "Single-instance lock file could not be opened", &err);
            return Instance::Owned(None);
        }
    };
    match file.try_lock() {
        Ok(()) => Instance::Owned(Some(file)),
        Err(TryLockError::WouldBlock) => Instance::Other(file),
        Err(TryLockError::Error(err)) => {
            log::write_err("APP", "Single-instance lock failed", &err);
            Instance::Owned(None)
        }
    }
}

/// How long a start waits for the lock of a copy that is shutting down.
const LOCK_WAIT: Duration = Duration::from_secs(15);

/// Waits for the lock on a thread of its own and hands the locked file to `done`.
fn lock_when_free(file: File, done: impl FnOnce(std::io::Result<File>) + Send + 'static) {
    std::thread::spawn(move || done(file.lock().map(|()| file)));
}

/// A start that found the lock held. `Ok`: the other copy is gone and this process is the running one.
fn second_start(file: File, args: &[String]) -> Result<File, ExitCode> {
    if !has_argument(args, update_service::POST_UPDATE_ARGUMENT) {
        return activate_or_take_over(file);
    }
    // The updater starts the new build while the previous one is still
    // shutting down. Give it a moment to release the lock instead of
    // exiting at once, which would leave the user with nothing running.
    let (sender, receiver) = mpsc::channel();
    lock_when_free(file, move |locked| {
        let _ = sender.send(locked);
    });
    match receiver.recv_timeout(LOCK_WAIT) {
        Ok(Ok(file)) => Ok(file),
        _ => Err(ask_running()),
    }
}

/// What stderr gets when a second start ends without the running copy having answered.
const NO_ANSWER: &str = "sky-feather: the running copy does not answer";

/// Asks the running copy for its window; the exit code of a start that leaves it to that copy.
fn ask_running() -> ExitCode {
    // The reason is logged there.
    match app_service::activate_running(&Mutex::new(false)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("{NO_ANSWER}");
            ExitCode::FAILURE
        }
    }
}

/// Waits for what ends a second start. `limit` counts from here and nothing restarts it: a copy that
/// is stopped or stuck may never answer and never free its lock. Never returns `Next::Wait`.
fn await_other<L>(receiver: &mpsc::Receiver<Seen<L>>, limit: Duration) -> Next<L> {
    let deadline = Instant::now() + limit;
    let mut failed = false;
    loop {
        let received = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        match next_step(received.unwrap_or(Seen::TimedOut), failed) {
            Next::Wait => failed = true,
            end => return end,
        }
    }
}

/// What a second start learns while it waits for the other copy; `L` is the locked file.
#[derive(Debug, PartialEq, Eq)]
enum Seen<L> {
    Activated,
    ActivationFailed,
    Locked(L),
    LockFailed,
    TimedOut,
}

#[derive(Debug, PartialEq, Eq)]
enum Next<L> {
    Leave,
    TakeOver(L),
    Wait,
    GiveUp,
}

/// `other_failed`: the activation or the wait for the lock, whichever this is not, has already failed.
fn next_step<L>(seen: Seen<L>, other_failed: bool) -> Next<L> {
    match seen {
        Seen::Activated => Next::Leave,
        Seen::Locked(lock) => Next::TakeOver(lock),
        Seen::TimedOut => Next::GiveUp,
        Seen::ActivationFailed | Seen::LockFailed if other_failed => Next::GiveUp,
        Seen::ActivationFailed | Seen::LockFailed => Next::Wait,
    }
}

/// A second start must end with a running copy: either the other one answers `Activate`, or it is closing
/// and its lock comes free. Either can happen first, so both are waited for at once.
fn activate_or_take_over(file: File) -> Result<File, ExitCode> {
    let taken_over = Arc::new(Mutex::new(false));
    let (sender, receiver) = mpsc::channel();
    let activation = sender.clone();
    let gate = Arc::clone(&taken_over);
    std::thread::spawn(move || {
        let seen = match app_service::activate_running(&gate) {
            Ok(()) => Seen::Activated,
            Err(_) => Seen::ActivationFailed,
        };
        let _ = activation.send(seen);
    });
    lock_when_free(file, move |locked| {
        let seen = match locked {
            Ok(file) => Seen::Locked(file),
            Err(err) => {
                log::write_err("APP", "Single-instance lock could not be waited for", &err);
                Seen::LockFailed
            }
        };
        let _ = sender.send(seen);
    });
    match await_other(&receiver, app_service::ANSWER_WAIT) {
        Next::Leave => Err(ExitCode::SUCCESS),
        Next::TakeOver(file) => {
            // From here on the pending activation calls nothing: the name is about to be ours.
            *taken_over.lock().unwrap_or_else(PoisonError::into_inner) = true;
            log::write("APP", "The running copy ended; this start takes its place");
            Ok(file)
        }
        Next::GiveUp | Next::Wait => {
            log::write("APP", "The running copy neither answered nor ended: nothing was started");
            eprintln!("{NO_ANSWER}");
            Err(ExitCode::FAILURE)
        }
    }
}

fn run(args: &[String]) -> ExitCode {
    // First: a build that did not come up last time is replaced before it can fail again.
    let on_trial = trial::guard(args);
    // The Wayland application id: the compositor finds `sky-feather.desktop` by it and takes
    // the window icon from there (the `Icon=` attribute of the original windows).
    // The id belongs to the platform, so the platform is chosen first.
    let named = slint::BackendSelector::new().select().and_then(|()| slint::set_xdg_app_id("sky-feather"));
    if let Err(err) = named {
        log::write_err("UI", "Application id could not be set", &err);
    }
    // Keeps the pen->screen mapping current (replaces PenScreenMapper.Invalidate on
    // WM_DISPLAYCHANGE).
    if let Err(err) = output_listener::start() {
        log::write_err("PEN-MAP", "Output listener failed to start", &err);
    }
    // The output the compositor binds the pen to (KDE's tablet settings).
    if let Err(err) = kwin_tablet_binding::start() {
        log::write("PEN-MAP", &format!("Compositor tablet settings cannot be watched ({err}); the compositor binding is unavailable"));
    }

    let window = match MainWindowLogic::new() {
        Ok(window) => window,
        Err(reason) => {
            report_startup_failure(&reason);
            return ExitCode::FAILURE;
        }
    };
    // The bus name is taken here, between what reads and what acts. The updater takes "the name
    // has an owner" for "the new copy is up": a panic while the window is built or the devices are read
    // (`new`) is rolled back. A panic or a hang while the virtual device or a reader is made is not:
    // those come after the name, because a second copy must never act. The name
    // alone says whether another copy runs (the lock file can differ between two copies: deleted
    // while one runs, another XDG_RUNTIME_DIR), so the virtual device, the readers and the tray come
    // only after it: a copy that has to leave never acts on a press. A second launch that comes
    // earlier waits for the name (see `activate_running`); the lock only tells it so before anything
    // is built, and tells it when the previous copy has ended (`second_start`).
    match app_service::serve() {
        Ok(()) => {}
        Err(err) if app_service::is_name_taken(&err) => {
            log::write("APP", "Another copy owns the bus name: this one leaves");
            if let Some((dirs, id)) = &on_trial {
                trial::uncount(dirs, id);
            }
            // The gesture and menu threads are up already.
            window.release_resources();
            return ask_running();
        }
        Err(err) => log::write_err("APP", "Activation service could not start", &err),
    }
    action_executor::init();
    window.start_input();
    if let Some(note) = args.windows(2).find(|pair| pair[0] == "--update-note").map(|pair| &pair[1]) {
        window.show_settings();
        let note = update_note_text(note);
        main_window::post(move |logic| logic.set_device_status(note));
    }
    // A start at login stays hidden also when no tray host runs yet: it may come up a moment later,
    // and the icon with it (the icon always comes as an event on the loop below, never before it).
    // Without one, starting the program again opens the window, with Exit in its menu.
    if !has_argument(args, auto_start_manager::AUTO_START_ARGUMENT) {
        window.show();
    }
    // Run by the loop itself: a build that dies before it gets here stays on trial.
    if let Some((dirs, id)) = on_trial {
        main_window::post(move |_| trial::confirm(&dirs, &id));
    }
    // Closing the window only hides it; the application ends with CloseApplication.
    if let Err(err) = slint::run_event_loop_until_quit() {
        log::write_err("UI", "Event loop failed", &err);
    }
    // Already done by `close_application`; this covers a loop that ended on its own. Before the slow part.
    app_service::give_up_name();
    window.release_resources();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod update_note_tests {
    use super::*;

    #[test]
    fn the_failure_shown_names_the_reason() {
        let text = startup_failure_text("the main window could not be created: no display");
        assert!(text.contains("no display") && text.contains("could not start"));
    }

    #[test]
    fn maps_restart_notes_and_preserves_unknown_values() {
        assert_eq!(update_note_text("updated 2.0"), t("UpdateDone").replace("{0}", "2.0"));
        assert_eq!(update_note_text("back 1.0"), t("UpdateBackDone").replace("{0}", "1.0"));
        assert_eq!(update_note_text("came-back 1.0"), t("UpdateCameBack").replace("{0}", "1.0"));
        assert_eq!(update_note_text("Update failed: network failed"), format!("{}network failed", t("UpdateFailed")));
        let current = format!("{}{}", t("UpdateUpToDate"), update_service::current_version());
        assert_eq!(update_note_text("Already up to date"), current);
        // By the key: the English text is the same as the note.
        assert_eq!(worded_note("Update failed: network failed"), Some(("UpdateFailed", "network failed".to_string())));
        assert_eq!(worded_note("Already up to date").map(|(key, _)| key), Some("UpdateUpToDate"));
        assert_eq!(update_note_text("from an older updater"), "from an older updater");
    }
}

#[cfg(test)]
mod second_start_tests {
    use super::*;

    #[test]
    fn an_answer_ends_the_second_start_and_a_freed_lock_makes_it_the_running_copy() {
        assert_eq!(next_step::<u8>(Seen::Activated, false), Next::Leave);
        assert_eq!(next_step(Seen::Locked(7u8), false), Next::TakeOver(7));
        assert_eq!(next_step(Seen::Locked(7u8), true), Next::TakeOver(7));
    }

    #[test]
    fn a_failed_activation_goes_on_waiting_for_the_lock_until_the_limit() {
        assert_eq!(next_step::<u8>(Seen::ActivationFailed, false), Next::Wait);
        assert_eq!(next_step::<u8>(Seen::TimedOut, true), Next::GiveUp);
        assert_eq!(next_step::<u8>(Seen::LockFailed, false), Next::Wait);
        assert_eq!(next_step::<u8>(Seen::LockFailed, true), Next::GiveUp);
        assert_eq!(next_step::<u8>(Seen::ActivationFailed, true), Next::GiveUp);
    }

    /// What the wait ends with; a wait that has no end fails the test instead of hanging it.
    fn ending(seen: Vec<Seen<u8>>, limit: Duration) -> Next<u8> {
        let (done, ended) = mpsc::channel();
        std::thread::spawn(move || {
            // The sender lives as long as the wait: the other copy stays silent, not gone.
            let (sender, receiver) = mpsc::channel();
            seen.into_iter().for_each(|seen| sender.send(seen).unwrap());
            let _ = done.send(await_other(&receiver, limit));
        });
        ended.recv_timeout(Duration::from_secs(5)).expect("the second start waits without a limit")
    }

    #[test]
    fn a_copy_that_never_answers_ends_the_second_start_at_the_limit() {
        let limit = Duration::from_millis(20);
        assert_eq!(ending(Vec::new(), limit), Next::GiveUp);
        assert_eq!(ending(vec![Seen::ActivationFailed], limit), Next::GiveUp);
    }

    #[test]
    fn a_copy_that_answers_ends_the_second_start_with_success() {
        assert_eq!(ending(vec![Seen::Activated], Duration::from_secs(1)), Next::Leave);
    }
}

#[cfg(test)]
mod idle_tests {
    use std::time::{Duration, Instant};

    fn blocking_threads() -> usize {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .filter(|task| std::fs::read_to_string(task.path().join("comm")).is_ok_and(|name| name.starts_with("blocking-")))
            .count()
    }

    /// The pool thread zbus opens a connection on must not outlive its work: a thread that stays
    /// wakes the idle program twice a second (blocking 1.7.0).
    #[test]
    fn an_idle_blocking_thread_ends() {
        assert!(zbus::block_on(blocking::unblock(blocking_threads)) > 0);
        let deadline = Instant::now() + Duration::from_secs(10);
        while blocking_threads() > 0 {
            assert!(Instant::now() < deadline, "an idle blocking thread is still alive");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
