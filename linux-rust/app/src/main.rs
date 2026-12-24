// Program.cs + App.xaml.cs
use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use sky_feather_base::log;
use sky_feather_base::localization::t;
use sky_feather_input::{action_executor, auto_start_manager, kwin_tablet_binding, output_listener};

slint::include_modules!();

mod app_service;
mod binding_editor_window;
mod main_window;
mod tray;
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
    /// Another instance already runs.
    Other,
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
    let lock = match acquire_single_instance(&args) {
        Instance::Owned(file) => file,
        Instance::Other => {
            app_service::activate_running();
            return ExitCode::SUCCESS;
        }
    };
    // The three unhandled-exception hooks of the original become one.
    std::panic::set_hook(Box::new(|info| {
        log::write("PROCESS", &format!("Unhandled process exception: {info}"));
        log::flush();
    }));
    log::write("APP", "Started");

    let code = run(&args, lock.is_some());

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

fn update_note_text(note: &str) -> String {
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
/// on a file in the user's runtime directory.
fn acquire_single_instance(args: &[String]) -> Instance {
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
        Err(TryLockError::WouldBlock) => {
            if !has_argument(args, update_service::POST_UPDATE_ARGUMENT) {
                return Instance::Other;
            }
            // The updater starts the new build while the previous one is still
            // shutting down. Give it a moment to release the lock instead of
            // exiting at once, which would leave the user with nothing running.
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let locked = file.lock().map(|()| file);
                let _ = sender.send(locked);
            });
            match receiver.recv_timeout(Duration::from_secs(15)) {
                Ok(Ok(file)) => Instance::Owned(Some(file)),
                _ => Instance::Other,
            }
        }
        Err(TryLockError::Error(err)) => {
            log::write_err("APP", "Single-instance lock failed", &err);
            Instance::Owned(None)
        }
    }
}

fn run(args: &[String], holds_lock: bool) -> ExitCode {
    // The Wayland application id: the compositor finds `sky-feather.desktop` by it and takes
    // the window icon from there (the `Icon=` attribute of the original windows).
    // The id belongs to the platform, so the platform is chosen first.
    let named = slint::BackendSelector::new().select().and_then(|()| slint::set_xdg_app_id("sky-feather"));
    if let Err(err) = named {
        log::write_err("UI", "Application id could not be set", &err);
    }
    action_executor::init();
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
    // The bus name is taken only now, with the window logic and its threads built: the updater
    // takes "the name has an owner" for "this copy is fully up". A second launch that comes
    // earlier waits for the name (see `activate_running`). Without the lock (its file could not
    // be used) the name is what tells the copies apart.
    let _service = match app_service::serve() {
        Ok(connection) => Some(connection),
        Err(err) if !holds_lock && app_service::is_name_taken(&err) => {
            app_service::activate_running();
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            log::write_err("APP", "Activation service could not start", &err);
            None
        }
    };
    if let Some(note) = args.windows(2).find(|pair| pair[0] == "--update-note").map(|pair| &pair[1]) {
        window.show_settings();
        let note = update_note_text(note);
        main_window::post(move |logic| logic.set_device_status(note));
    }
    // A start at login stays hidden also when no tray host runs yet: it may come up a moment later,
    // and the icon with it. Until then starting the program again opens the window, with Exit in its menu.
    if !has_argument(args, auto_start_manager::AUTO_START_ARGUMENT) {
        window.show();
    }
    // Closing the window only hides it; the application ends with CloseApplication.
    if let Err(err) = slint::run_event_loop_until_quit() {
        log::write_err("UI", "Event loop failed", &err);
    }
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
        assert_eq!(update_note_text("from an older updater"), "from an older updater");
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
