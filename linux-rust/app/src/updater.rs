//! Install, update, and go back through the shared update engine.
use rustam_build::Build;
use rustam_update::app::App;
use rustam_update::command::{self, Back, Newer, NotHere};
use rustam_update::feed::{self, Check};
use rustam_update::fetch::{self, Stage};
use rustam_update::layout::{self, Dirs, Lock, Package};
use rustam_update::net::Net;
use sky_feather_input::auto_start_manager::AUTO_START_ARGUMENT;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::Value;
use zbus::MatchRule;

use crate::app_service::{BUS_NAME, OBJECT_PATH};
use crate::trial;
use crate::udev_rules;
use crate::update_service::POST_UPDATE_ARGUMENT;

pub const APP: App = App {
    name: "sky-feather",
    binaries: &["sky-feather"],
    window: "sky-feather",
    answers: "sky-feather",
    feed: "https://github.com/Rustam2704/sky-feather/releases/latest/download/update.json",
    feed_variable: "SKY_FEATHER_UPDATE_FEED",
    keys: include_str!("../../keys.txt"),
    desktop: true,
    icons: true,
    files: &[],
    may_hold: (
        "expected the program sky-feather or its desktop entry or icon under share/",
        "expected the program sky-feather, share/applications/sky-feather.desktop or share/icons/hicolor/<N>x<N>/apps/sky-feather.png",
    ),
    developer_builds_update: true,
};

pub fn own() -> Build { rustam_build::own!() }
pub fn version_line() -> String { own().line("sky-feather") }

/// Autostart through the stable launcher link after installation; developer builds use their own executable.
pub fn launcher_program() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let env = |name: &str| std::env::var_os(name);
    let dirs = Dirs::from_env(&APP, &env).map_err(|error| std::io::Error::other(error.to_string()))?;
    if matches!(layout::origin(&dirs, &exe), layout::Origin::Managed { .. }) {
        Ok(dirs.bin.join("sky-feather"))
    } else {
        Ok(exe)
    }
}

/// Whether this process runs from the install folder.
pub fn is_installed_copy() -> bool {
    let env = |name: &str| std::env::var_os(name);
    std::env::current_exe().is_ok_and(|exe| {
        Dirs::from_env(&APP, &env).is_ok_and(|dirs| matches!(layout::origin(&dirs, &exe), layout::Origin::Managed { .. }))
    })
}

pub fn package(dir: &Path) -> Result<String, String> {
    Package::seal(&APP, dir, &own()).map(|package| package.id).map_err(|error| error.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Placed { label: String, fresh: bool },
    Current { label: String, changed: bool },
    File { path: PathBuf, changed: bool },
    NotRunning,
    Restarting,
    Restarted { label: String },
    CameBack { label: String, why: String },
    StillDown { why: String },
    Checking,
    UpToDate { label: String },
    Available { version: String },
    Stage(String),
    NoBuild { version: String },
    Note(String),
}

impl Event {
    pub fn text(&self) -> String {
        match self {
            Self::Placed { label, fresh: true } => format!("placed {label}"),
            Self::Placed { label, fresh: false } => format!("already placed {label}"),
            Self::Current { label, changed: true } => format!("current build is {label}"),
            Self::Current { label, changed: false } => format!("current build remains {label}"),
            Self::File { path, changed: true } => format!("installed {}", path.display()),
            Self::File { path, changed: false } => format!("unchanged {}", path.display()),
            Self::NotRunning => "sky-feather is not running: nothing restarted".into(),
            Self::Restarting => "restarting sky-feather".into(),
            Self::Restarted { label } => format!("running sky-feather {label}"),
            Self::CameBack { label, why } => format!("the new build did not come up; sky-feather is back on {label}: {why}"),
            Self::StillDown { why } => format!("sky-feather is still down: {why}"),
            Self::Checking => "checking for updates".into(),
            Self::UpToDate { label } => format!("sky-feather {label} is up to date"),
            Self::Available { version } => format!("sky-feather {version} is available"),
            Self::Stage(text) | Self::Note(text) => text.clone(),
            Self::NoBuild { version } => format!("no build for this platform in {version}"),
        }
    }
}

fn label(dirs: &Dirs, id: &str) -> String {
    layout::build_of(dirs, id).map_or_else(|| id.to_owned(), |build| build.label())
}

pub trait Manager {
    /// `Err` when the session bus cannot say: "unknown" is not "not running".
    fn is_running(&mut self) -> Result<bool, String>;
    fn stop(&mut self) -> Result<(), String>;
    fn start(&mut self, note: &str) -> Result<(), StartError>;
}

/// A start that did not bring a copy up.
#[derive(Debug, PartialEq, Eq)]
pub struct StartError {
    pub why: String,
    /// The copy this start created could not be stopped either: it may still be running.
    pub left_running: bool,
    /// The executable of a copy other than the current build that holds the bus name: something runs, and
    /// another start would only find the single-instance lock held.
    pub running_instead: Option<PathBuf>,
}

impl From<String> for StartError {
    fn from(why: String) -> Self { Self { why, left_running: false, running_instead: None } }
}

pub struct Session {
    connection: Option<Connection>,
    /// The program link the engine keeps in the bin folder: it follows the current build, also after a rollback.
    program: PathBuf,
    /// Tells which build the owner of the bus name runs.
    dirs: Dirs,
}

impl Session {
    fn new(dirs: &Dirs) -> Self { Self { connection: None, program: dirs.bin.join("sky-feather"), dirs: dirs.clone() } }

    fn connection(&mut self) -> Result<&Connection, String> {
        match &mut self.connection {
            Some(connection) => Ok(connection),
            slot => Ok(slot.insert(Connection::session().map_err(|error| format!("session bus: {error}"))?)),
        }
    }
}

fn has_owner(connection: &Connection) -> Result<bool, String> {
    connection.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "NameHasOwner", &(BUS_NAME,))
        .and_then(|reply| reply.body().deserialize::<bool>())
        .map_err(|error| format!("NameHasOwner: {error}"))
}

pub(crate) fn watch_owner(connection: &Connection, wanted: bool) -> Result<Receiver<Result<(), String>>, String> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .and_then(|builder| builder.path("/org/freedesktop/DBus"))
        .and_then(|builder| builder.interface("org.freedesktop.DBus"))
        .and_then(|builder| builder.member("NameOwnerChanged"))
        .and_then(|builder| builder.arg(0, BUS_NAME))
        .map_err(|error| format!("match rule: {error}"))?
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, connection, Some(64))
        .map_err(|error| format!("subscribe: {error}"))?;
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new().name("sky-feather-owner".into()).spawn(move || {
        for signal in &mut signals {
            match signal {
                Ok(signal) => match signal.body().deserialize::<(String, String, String)>() {
                    Ok((name, _, owner)) if name == BUS_NAME && !owner.is_empty() == wanted => {
                        let _ = sender.send(Ok(()));
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = sender.send(Err(format!("NameOwnerChanged: {error}")));
                        return;
                    }
                },
                Err(error) => {
                    let _ = sender.send(Err(format!("NameOwnerChanged: {error}")));
                    return;
                }
            }
        }
        let _ = sender.send(Err("NameOwnerChanged listener ended".into()));
    }).map_err(|error| format!("thread: {error}"))?;
    Ok(receiver)
}

pub(crate) fn wait_owner(connection: &Connection, receiver: Receiver<Result<(), String>>, wanted: bool, until: Instant, timeout: &str) -> Result<(), String> {
    // A single state read closes the gap between subscribing and waiting for a signal.
    if has_owner(connection)? == wanted { return Ok(()) }
    let left = until.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(left) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(timeout.into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("NameOwnerChanged listener ended".into()),
    }
}

/// The executable of the process that owns the bus name.
fn owner_executable(connection: &Connection) -> Result<PathBuf, String> {
    let pid = connection.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetConnectionUnixProcessID", &(BUS_NAME,))
        .and_then(|reply| reply.body().deserialize::<u32>())
        .map_err(|error| format!("GetConnectionUnixProcessID: {error}"))?;
    let link = format!("/proc/{pid}/exe");
    std::fs::read_link(&link).map_err(|error| format!("{link}: {error}"))
}

/// The build of the install that `exe` belongs to. A replaced or removed file (" (deleted)") belongs to none.
fn build_of_executable(dirs: &Dirs, exe: &Path) -> Option<String> {
    match layout::origin(dirs, exe) {
        layout::Origin::Managed { id, .. } => Some(id),
        layout::Origin::Outside => None,
    }
}

/// "The new copy runs" means the name's owner runs the current build (B-21): a copy started from the menu during
/// the switch owns the name too. An owner that could not be read is taken for the new copy: a hidden /proc must not
/// break updating.
fn judge_owner(dirs: &Dirs, exe: Option<&Path>) -> Result<(), (String, Option<PathBuf>)> {
    let Some(exe) = exe else { return Ok(()) };
    let owner = build_of_executable(dirs, exe);
    if owner.is_some() && owner == layout::current(dirs) { return Ok(()) }
    Err((format!("another copy holds the bus name ({}), not the new build", exe.display()), Some(exe.to_path_buf())))
}

/// The session's display and bus variables a started copy needs. A unit of the systemd user manager gets the manager's
/// environment, which a compositor may never have filled, so they are handed over from the caller explicitly.
const SESSION_ENV: [&str; 6] = ["WAYLAND_DISPLAY", "DISPLAY", "XDG_RUNTIME_DIR", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "DBUS_SESSION_BUS_ADDRESS"];

/// The `systemd-run` arguments that start `program` as the user unit `unit` with the session variables of `env` that are set.
fn run_args(unit: &str, program: &Path, args: &[&str], env: &dyn Fn(&str) -> Option<OsString>) -> Vec<OsString> {
    let mut all: Vec<OsString> = ["--user", "--collect", "--quiet"].map(OsString::from).into();
    all.push(format!("--unit={unit}").into());
    // As in the unit systemd makes for the autostart entry: when the program exits, the unit goes on while a program
    // started from the pen runs, instead of taking it down.
    all.push("--property=ExitType=cgroup".into());
    for name in SESSION_ENV {
        if let Some(value) = env(name) {
            let mut setting = OsString::from(format!("--setenv={name}="));
            setting.push(value);
            all.push(setting);
        }
    }
    all.push(program.into());
    all.extend(args.iter().map(OsString::from));
    all
}

/// The last 300 bytes of a program's error output, trimmed.
fn error_tail(stderr: &[u8]) -> String {
    let start = stderr.len().saturating_sub(300);
    String::from_utf8_lossy(&stderr[start..]).trim().to_owned()
}

fn systemd_run(unit: &str, program: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new("systemd-run")
        .args(run_args(unit, program, args, &|name| std::env::var_os(name)))
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .output().map_err(|error| format!("systemd-run: {error}"))?;
    if output.status.success() { return Ok(()) }
    let detail = error_tail(&output.stderr);
    Err(if detail.is_empty() { format!("systemd-run: {}", output.status) } else { format!("systemd-run: {detail}") })
}

/// What a `systemctl --user stop` exit says: success, or "the unit is not loaded" (it already ended and was collected).
fn stop_outcome(code: Option<i32>, detail: &str) -> Result<(), String> {
    match code {
        Some(0 | 5) => Ok(()),
        Some(code) if detail.is_empty() => Err(format!("systemctl stop: exit status {code}")),
        None if detail.is_empty() => Err("systemctl stop: ended by a signal".into()),
        _ => Err(format!("systemctl stop: {detail}")),
    }
}

fn stop_unit(unit: &str) -> Result<(), String> {
    let output = Command::new("systemctl").args(["--user", "stop"]).arg(format!("{unit}.service"))
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .output().map_err(|error| format!("systemctl: {error}"))?;
    stop_outcome(output.status.code(), &error_tail(&output.stderr))
}

/// The error of a start that did not come up, with what became of the unit that start created.
fn failed_start(why: String, stopped: Result<(), String>) -> StartError {
    match stopped {
        Ok(()) => StartError::from(why),
        Err(stop) => StartError { left_running: true, ..StartError::from(format!("{why}; the new copy could not be stopped: {stop}")) },
    }
}

impl Manager for Session {
    fn is_running(&mut self) -> Result<bool, String> {
        self.connection().and_then(has_owner)
    }

    fn stop(&mut self) -> Result<(), String> {
        let connection = self.connection()?;
        let receiver = watch_owner(connection, false)?;
        let until = Instant::now() + Duration::from_secs(15);
        let parameters: Vec<Value<'_>> = Vec::new();
        let platform_data: HashMap<&str, Value<'_>> = HashMap::new();
        connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some("org.freedesktop.Application"), "ActivateAction", &("quit", parameters, platform_data))
            .map_err(|error| format!("asking sky-feather to quit: {error}"))?;
        wait_owner(connection, receiver, false, until, "did not quit within 15 s")
    }

    fn start(&mut self, note: &str) -> Result<(), StartError> {
        let program = self.program.clone();
        let dirs = self.dirs.clone();
        let connection = self.connection()?;
        let receiver = watch_owner(connection, true)?;
        let until = Instant::now() + Duration::from_secs(20);
        let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|error| error.to_string())?.as_millis();
        let unit = format!("app-sky-feather-{millis}");
        systemd_run(&unit, &program, &["--post-update", "--update-note", note])?;
        // The unit is this start's own: one that did not come up is stopped here, before anything else is started.
        let up = wait_owner(connection, receiver, true, until, "did not come up within 20 s")
            .map_err(|why| (why, None))
            .and_then(|()| {
                let exe = owner_executable(connection)
                    .inspect_err(|why| sky_feather_base::log::write("UPDATE", &format!("The running copy is not identified: {why}")))
                    .ok();
                judge_owner(&dirs, exe.as_deref())
            });
        up.map_err(|(why, running_instead)| StartError { running_instead, ..failed_start(why, stop_unit(&unit)) })
    }
}

pub fn install(dirs: &Dirs, dir: &Path, manager: Option<&mut dyn Manager>, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let placed = command::place(dirs, &lock, dir).map_err(|error| error.to_string())?;
    tell(Event::Placed { label: placed.label.clone(), fresh: placed.fresh });
    let current = command::make_current(dirs, &lock, &placed.id).map_err(|error| error.to_string())?;
    tell(Event::Current { label: placed.label, changed: current.changed });
    if current.changed {
        if let Err(error) = trial::begin(dirs, &placed.id) {
            tell(Event::Note(format!("the new build could not be put on trial: {error}")));
        }
    }
    for step in &current.steps {
        tell(Event::File { path: step.path.clone(), changed: step.changed });
    }
    match manager.map(Manager::is_running) {
        Some(Ok(true)) => tell(Event::Note("the running sky-feather copy stays on the old build until it restarts".into())),
        Some(Err(why)) => tell(Event::Note(format!("could not tell whether sky-feather is running: {why}"))),
        Some(Ok(false)) | None => {}
    }
    Ok(())
}

/// The update stopped the running copy and then failed: starts whatever `current` points to, so the app is not left
/// down, and returns the error of the update, with the failure of this start if there is one.
fn bring_back(dirs: &Dirs, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event), why: &str) -> String {
    let note = result_note(Mode::Update, &[], &Err(why.to_owned()));
    match manager.start(&note) {
        Ok(()) => {
            let now = layout::current(dirs).map_or_else(|| "unknown".into(), |id| label(dirs, &id));
            tell(Event::Restarted { label: now });
            why.to_owned()
        }
        Err(second) => {
            tell_not_started(&second, tell);
            format!("{why}; restart failed: {}", second.why)
        }
    }
}

/// A start that failed because another copy runs does not leave the program down.
fn tell_not_started(failure: &StartError, tell: &mut dyn FnMut(Event)) {
    let why = failure.why.clone();
    tell(if failure.running_instead.is_some() { Event::Note(why) } else { Event::StillDown { why } });
}

/// Makes `id` current and running; a switch that fails after `current` moved, or a build that does not come up, is
/// taken back. Once the running copy is stopped, every way out of here ends with a copy started from the build
/// `current` points to, unless some copy is found to be running already.
pub fn go_to(dirs: &Dirs, id: &str, manager: &mut dyn Manager, note_ok: &str, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let was = layout::current(dirs);
    let running = manager.is_running()?;
    if running {
        manager.stop()?;
    }
    let current = match command::make_current(dirs, &lock, id) {
        Ok(current) => current,
        Err(error) => {
            let mut why = error.to_string();
            // B-7: the engine moves the link first and writes the files outside it after. Looked at, not guessed from
            // the error: did the link move?
            if was.as_deref() != Some(id) && layout::current(dirs).as_deref() == Some(id) {
                if let Err(broken) = layout::undo_switch(dirs, &lock, id) {
                    why = format!("{why}; going back to the previous build failed: {broken}; {} stays current", label(dirs, id));
                } else if let Err(broken) = layout::make_true(dirs, &lock) {
                    why = format!("{why}; the files of the previous build could not all be restored: {broken}");
                }
            }
            return Err(if running { bring_back(dirs, manager, tell, &why) } else { why });
        }
    };
    // Before anything starts it: from here the build has to prove itself, whoever starts it and whatever becomes of us.
    if was.as_deref() != Some(id) {
        if let Err(error) = trial::begin(dirs, id) {
            tell(Event::Note(format!("the new build could not be put on trial: {error}")));
        }
    }
    let new_label = label(dirs, id);
    tell(Event::Current { label: new_label.clone(), changed: current.changed });
    for step in &current.steps {
        tell(Event::File { path: step.path.clone(), changed: step.changed });
    }
    if !running {
        tell(Event::NotRunning);
        layout::clear_failed(dirs, &lock).map_err(|error| error.to_string())?;
        return Ok(());
    }
    tell(Event::Restarting);
    match manager.start(note_ok) {
        Ok(()) => {
            layout::clear_failed(dirs, &lock).map_err(|error| error.to_string())?;
            tell(Event::Restarted { label: new_label });
            Ok(())
        }
        Err(failure) => {
            let StartError { why, left_running, running_instead } = failure;
            // A step that fails here does not keep the previous build from being started.
            let restored = (|| -> Result<(), String> {
                layout::undo_switch(dirs, &lock, id).map_err(|error| error.to_string())?;
                if let Err(error) = trial::end(dirs) {
                    sky_feather_base::log::write("UPDATE", &format!("The trial record could not be removed: {error}"));
                }
                // Another copy held the name: the new build never got to run, so it has not failed.
                if running_instead.is_none() {
                    layout::mark_failed(dirs, &lock, id).map_err(|error| error.to_string())?;
                }
                layout::make_true(dirs, &lock).map_err(|error| error.to_string())?;
                Ok(())
            })();
            if left_running {
                // The new copy could not be stopped, so it may still run: a second start would only find the
                // single-instance lock held and activate that copy, and "back on the previous build" would be false.
                let mut report = format!("sky-feather {new_label} did not come up: {why}; the previous build was not started");
                if let Err(broken) = restored {
                    report.push_str(&format!("; going back to the previous build failed: {broken}"));
                }
                tell(Event::Note(report.clone()));
                return Err(report);
            }
            // A start brings up what `current` names, however far the steps above got: read it, never assume (RV L3, B-22).
            let now = layout::current(dirs);
            if let Some(exe) = running_instead {
                // B-21: the name is taken; a start now would only wait for the lock and activate that copy.
                let owner = build_of_executable(dirs, &exe);
                let runs = owner.as_deref().map_or_else(|| exe.display().to_string(), |owner| format!("sky-feather {}", label(dirs, owner)));
                let mut report = format!("sky-feather {new_label} did not come up: {why}; nothing more was started, {runs} is running");
                match (&restored, owner) {
                    (Ok(()), Some(owner)) if now.as_deref() == Some(owner.as_str()) => {
                        tell(Event::CameBack { label: label(dirs, &owner), why });
                    }
                    (restored, _) => {
                        if let Err(broken) = restored {
                            report.push_str(&format!("; going back to the previous build failed: {broken}"));
                        }
                        tell(Event::Note(report.clone()));
                    }
                }
                return Err(report);
            }
            let back_version = now.as_deref().and_then(|now| layout::build_of(dirs, now)).map_or_else(|| "unknown".to_string(), |build| build.version);
            let back_note = format!("came-back {back_version}");
            let started = manager.start(&back_note);
            if let Err(second) = &started {
                tell_not_started(second, tell);
            }
            let mut report = format!("sky-feather {new_label} did not come up: {why}");
            if let Err(second) = &started {
                report.push_str(&format!("; restart of previous build failed: {}", second.why));
            }
            match restored {
                Ok(()) if started.is_ok() => {
                    let old_label = now.as_deref().map_or_else(|| "unknown".into(), |now| label(dirs, now));
                    tell(Event::CameBack { label: old_label, why });
                }
                Ok(()) => {}
                Err(broken) => {
                    report.push_str(&format!("; going back to the previous build failed: {broken}"));
                    if started.is_ok() {
                        match now.as_deref() {
                            Some(now) if now == id => report.push_str(&format!("; {new_label} was started again instead")),
                            Some(now) => report.push_str(&format!("; {} was started", label(dirs, now))),
                            None => {}
                        }
                    }
                }
            }
            Err(report)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Update, Check, Back }

pub fn update(mode: Mode, env: &dyn Fn(&str) -> Option<OsString>, exe: &Path, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    let dirs = Dirs::from_env(&APP, env).map_err(|error| error.to_string())?;
    let cache = fetch::cache_dir(&APP, env).map_err(|error| error.to_string())?;
    let origin = layout::origin(&dirs, exe);
    let net = Net::new(&APP.user_agent(&own()));
    let check = || feed::check(&net, &feed::address(&APP, env), &APP.keys(), &own(), feed::platform());
    match mode {
        Mode::Check => {
            tell(Event::Checking);
            match check() {
                Check::UpToDate { .. } => tell(Event::UpToDate { label: own().label() }),
                Check::Available(release) => tell(Event::Available { version: release.version }),
                Check::NoBuildForThisPlatform { version } => tell(Event::NoBuild { version }),
                Check::Failed(why) => return Err(why.text(&APP)),
            }
            Ok(())
        }
        Mode::Update => {
            let events = RefCell::new(tell);
            let last_percent = Cell::new(None);
            let mut available = |release: &feed::Release| {
                (events.borrow_mut())(Event::Available { version: release.version.clone() });
            };
            let mut progress = |stage: Stage| {
                let text = match stage {
                    Stage::Downloading { done, total } => {
                        let percent = done.saturating_mul(100).checked_div(total).unwrap_or(0);
                        if last_percent.replace(Some(percent)) == Some(percent) { return; }
                        format!("downloading {percent} %")
                    }
                    Stage::Checking => "checking".into(),
                    Stage::Unpacking => "unpacking".into(),
                    Stage::Adding => "installing".into(),
                };
                (events.borrow_mut())(Event::Stage(text));
            };
            let result = command::newer(&dirs, &cache, &origin, &check, &net, &mut available, &mut progress);
            let tell = events.into_inner();
            match result {
                Newer::NotHere(NotHere::Developer) => Err("this is a developer build: it is replaced by 'cargo run --release -p xtask -- install', not by an update".into()),
                Newer::NotHere(NotHere::Outside) => Err("this sky-feather does not run from its install folder (~/.local/share/sky-feather/versions): install a release first".into()),
                Newer::Busy => Err("another update is running".into()),
                Newer::NoLock(why) => Err(why),
                Newer::UpToDate => { tell(Event::UpToDate { label: own().label() }); Ok(()) }
                Newer::NoBuildForThisPlatform { version } => { tell(Event::NoBuild { version }); Ok(()) }
                Newer::CheckFailed(why) => Err(why.text(&APP)),
                Newer::FetchFailed(why) => Err(why.text()),
                Newer::Fetched { fetched, one: _one, .. } => {
                    let note = result_note(Mode::Update, &[Event::Current { label: label(&dirs, &fetched.id), changed: true }], &Ok(()));
                    go_to(&dirs, &fetched.id, manager, &note, tell)
                }
            }
        }
        Mode::Back => match command::back(&dirs, &cache) {
            Back::Busy => Err("another update is running".into()),
            Back::NoLock(why) => Err(why),
            Back::NoPrevious => Err("there is no previous build to go back to".into()),
            Back::Previous { id, one: _one } => {
                let note = result_note(Mode::Back, &[Event::Current { label: label(&dirs, &id), changed: true }], &Ok(()));
                go_to(&dirs, &id, manager, &note, tell)
            }
        },
    }
}

/// The update as the command runs it, with a result that is no error put into the program's log: the window sends the
/// person there, and a start from the window has no terminal. An error is written by `main`.
fn logged_update(
    mode: Mode, env: &dyn Fn(&str) -> Option<OsString>, exe: &Path, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut events = Vec::new();
    let result = update(mode, env, exe, manager, &mut |event| {
        events.push(event.clone());
        tell(event);
    });
    if mode != Mode::Check && result.is_ok() {
        log(&format!("Update result: {}", result_note(mode, &events, &result)));
    }
    result
}

/// Two notes of `result_note` as they go to the copy started next, which may be older or newer than this
/// one: the words stay as they are, and the copy that shows them puts them into its language.
pub(crate) const UPDATE_FAILED_NOTE: &str = "Update failed: ";
pub(crate) const UP_TO_DATE_NOTE: &str = "Already up to date";

fn result_note(mode: Mode, events: &[Event], result: &Result<(), String>) -> String {
    if let Err(error) = result {
        let one_line = error.split_whitespace().collect::<Vec<_>>().join(" ");
        return format!("{UPDATE_FAILED_NOTE}{}", one_line.chars().take(200).collect::<String>());
    }
    if events.iter().any(|event| matches!(event, Event::UpToDate { .. })) {
        return UP_TO_DATE_NOTE.into();
    }
    if let Some(version) = events.iter().find_map(|event| match event {
        Event::NoBuild { version } => Some(version),
        _ => None,
    }) {
        return format!("{UPDATE_FAILED_NOTE}no build for this platform in {version}");
    }
    if let Some(label) = events.iter().rev().find_map(|event| match event {
        Event::Current { label, .. } => Some(label),
        _ => None,
    }) {
        let version = label.split_whitespace().next().unwrap_or(label);
        return format!("{} {version}", if mode == Mode::Back { "back" } else { "updated" });
    }
    format!("{UPDATE_FAILED_NOTE}no result was reported")
}

pub fn start_detached(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    systemd_run("sky-feather-update", &exe, args)
}

const USAGE: &str = "usage: sky-feather [--autostart] | --help | --version | platform | package <dir> | \
    install <dir> [--prefix <P>] | update [--check|--back] | udev-rules";

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

fn run(args: &[String]) -> Result<(), String> {
    let mut tell = |event: Event| println!("{}", event.text());
    let env = |name: &str| std::env::var_os(name);
    let session = || Dirs::from_env(&APP, &env).map(|dirs| Session::new(&dirs)).map_err(|error| error.to_string());
    match args.first().map(String::as_str) {
        Some("--version" | "-V") if args.len() == 1 => { println!("{}", version_line()); Ok(()) }
        Some("platform") if args.len() == 1 => { println!("{}", feed::platform()); Ok(()) }
        Some("package") if args.len() == 2 => { println!("{}", package(Path::new(&args[1]))?); Ok(()) }
        Some("install") => {
            let mut dir = None;
            let mut prefix = None;
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--prefix" {
                    if prefix.is_some() || i + 1 >= args.len() { return Err("usage".into()); }
                    prefix = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                } else if dir.is_none() && !args[i].starts_with('-') {
                    dir = Some(PathBuf::from(&args[i]));
                    i += 1;
                } else { return Err("usage".into()); }
            }
            let Some(dir) = dir else { return Err("usage".into()) };
            if let Some(prefix) = prefix {
                let prefix = if prefix.is_absolute() { prefix } else { std::env::current_dir().map_err(|error| error.to_string())?.join(prefix) };
                install(&Dirs::under(&APP, &prefix), &dir, None, &mut tell)
            } else {
                let dirs = Dirs::from_env(&APP, &env).map_err(|error| error.to_string())?;
                install(&dirs, &dir, Some(&mut Session::new(&dirs)), &mut tell)
            }
        }
        Some("update") => {
            let mode = match &args[1..] {
                [] => Mode::Update,
                [flag] if flag == "--check" => Mode::Check,
                [flag] if flag == "--back" => Mode::Back,
                _ => return Err("usage".into()),
            };
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let mut log = |line: &str| sky_feather_base::log::write("UPDATE", line);
            logged_update(mode, &env, &exe, &mut session()?, &mut tell, &mut log)
        }
        _ => Err("usage".into()),
    }
}

/// `Some`: the command line is answered here, with this exit code. `None`: `main` goes on with it.
pub fn main(args: &[String]) -> Option<i32> {
    let word = args.first()?.as_str();
    match word {
        "--version" | "-V" | "platform" | "package" | "install" | "update" => {}
        "--help" | "-h" => { println!("{USAGE}"); return Some(0); }
        // Not handled here: the program's own start (the autostart entry, the updater) and the rules printer.
        udev_rules::SUBCOMMAND | "--update-note" => return None,
        _ if word.eq_ignore_ascii_case(AUTO_START_ARGUMENT) || word.eq_ignore_ascii_case(POST_UPDATE_ARGUMENT) => return None,
        // A mistyped word must not start the program.
        _ => return Some(usage()),
    }
    if matches!(word, "--version" | "-V" | "platform") && args.len() != 1 { return Some(usage()); }
    if word == "package" && args.len() != 2 { return Some(usage()); }
    match run(args) {
        Ok(()) => Some(0),
        Err(error) if error == "usage" => Some(usage()),
        Err(error) => {
            eprintln!("sky-feather: {error}");
            // An update started from the settings window has no terminal; its status line sends the person to the log.
            if word == "update" { sky_feather_base::log::write_err("UPDATE", "Update failed", &error); }
            Some(1)
        }
    }
}

/// Temporary installs and a manager that only records, for the tests of everything that switches builds.
#[cfg(test)]
pub(crate) mod stand {
    use super::*;
    use std::collections::VecDeque;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    pub(crate) struct Temp(PathBuf);
    impl Temp {
        pub(crate) fn new(name: &str) -> Self {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!("sky-feather-{name}-{}-{nanos}-{serial}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        pub(crate) fn path(&self) -> &Path { &self.0 }
    }
    impl Drop for Temp { fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); } }

    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) calls: Vec<String>,
        pub(crate) running: bool,
        pub(crate) running_error: Option<String>,
        pub(crate) stops: VecDeque<Result<(), String>>,
        pub(crate) starts: VecDeque<Result<(), String>>,
        /// A failed start leaves its copy running (its unit could not be stopped).
        pub(crate) failed_start_stays: bool,
        /// A failed start finds this other copy holding the bus name.
        pub(crate) foreign_owner: Option<PathBuf>,
        pub(crate) notes: Vec<String>,
        /// Replaced by a directory when the first start is made: the next `make_true` of the engine then fails.
        pub(crate) sabotage_on_first_start: Option<PathBuf>,
    }
    impl Manager for Fake {
        fn is_running(&mut self) -> Result<bool, String> {
            self.calls.push("is_running".into());
            self.running_error.clone().map_or(Ok(self.running), Err)
        }
        fn stop(&mut self) -> Result<(), String> { self.calls.push("stop".into()); self.stops.pop_front().unwrap_or(Ok(())) }
        fn start(&mut self, note: &str) -> Result<(), StartError> {
            self.calls.push("start".into());
            self.notes.push(note.into());
            if let Some(path) = self.sabotage_on_first_start.take() {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            self.starts.pop_front().unwrap_or(Ok(())).map_err(|why| StartError {
                why,
                left_running: self.failed_start_stays,
                running_instead: self.foreign_owner.clone(),
            })
        }
    }

    pub(crate) fn sealed(parent: &Path, name: &str, version: &str) -> Package { sealed_with_icons(parent, name, version, &["48x48"]) }
    pub(crate) fn sealed_with_icons(parent: &Path, name: &str, version: &str, sizes: &[&str]) -> Package {
        let dir = parent.join(name);
        fs::create_dir_all(dir.join("share/applications")).unwrap();
        for size in sizes {
            let apps = dir.join(format!("share/icons/hicolor/{size}/apps"));
            fs::create_dir_all(&apps).unwrap();
            fs::write(apps.join("sky-feather.png"), b"icon").unwrap();
        }
        fs::write(dir.join("sky-feather"), name).unwrap();
        fs::set_permissions(dir.join("sky-feather"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("share/applications/sky-feather.desktop"), "[Desktop Entry]\nName=Sky Feather\n").unwrap();
        Package::seal(&APP, &dir, &Build { version: version.into(), release: true, commit: None, commit_time: None, dirty: false }).unwrap()
    }
    pub(crate) fn add(dirs: &Dirs, package: &Package) {
        let lock = Lock::take(dirs).unwrap();
        let _placed = command::place(dirs, &lock, &package.dir).unwrap();
    }
    pub(crate) fn setup(temp: &Temp) -> (Dirs, Package, Package) {
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed(temp.path(), "new", "2.0");
        install(&dirs, &old.dir, None, &mut |_| {}).unwrap();
        add(&dirs, &new);
        (dirs, old, new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::stand::*;
    use std::collections::VecDeque;
    use std::fs;

    fn answer(words: &[&str]) -> Option<i32> {
        main(&words.iter().map(|word| word.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_mistyped_word_is_refused_and_help_is_answered_without_a_start() {
        for word in ["--hlep", "updat", "start", "-x", ""] {
            assert_eq!(answer(&[word]), Some(2), "{word}");
        }
        assert_eq!(answer(&["--help"]), Some(0));
        assert_eq!(answer(&["-h"]), Some(0));
    }

    #[test]
    fn the_programs_own_arguments_still_start_it() {
        // The desktop entry, the autostart entry, the updater's start, and the rules printer of `main`.
        let lines: [&[&str]; 6] = [
            &[],
            &["--autostart"],
            &["--Autostart"],
            &["--post-update", "--update-note", "updated 2.0"],
            &["--update-note", "back 1.0"],
            &["udev-rules"],
        ];
        for words in lines {
            assert_eq!(answer(words), None, "{words:?}");
        }
    }

    #[test]
    fn the_usage_line_names_every_subcommand() {
        for word in ["--version", "platform", "package", "install", "update", udev_rules::SUBCOMMAND] {
            assert!(USAGE.split_whitespace().any(|part| part == word), "{word}");
        }
    }

    #[test]
    fn prefix_install_never_calls_manager() {
        let temp = Temp::new("prefix-install");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let package = sealed(temp.path(), "one", "1.0");
        let fake = Fake::default();
        install(&dirs, &package.dir, None, &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(package.id.as_str()));
        assert!(fs::symlink_metadata(temp.path().join("prefix/bin/sky-feather")).unwrap().file_type().is_symlink());
        assert!(temp.path().join("prefix/share/applications/sky-feather.desktop").exists());
        assert!(temp.path().join("prefix/share/icons/hicolor/48x48/apps/sky-feather.png").exists());
        assert!(fake.calls.is_empty());
    }

    #[test]
    fn go_to_stops_switches_and_starts() {
        let temp = Temp::new("switch");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake { running: true, ..Fake::default() };
        go_to(&dirs, &new.id, &mut fake, "Updated to 2.0", &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(new.id.as_str()));
        assert_eq!(layout::previous(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.calls, ["is_running", "stop", "start"]);
        assert_eq!(fake.notes, ["Updated to 2.0"]);
        assert!(layout::failed(&dirs).is_none());
    }

    /// The folders of `setup`, as the environment names them.
    fn stand(temp: &Temp) -> impl Fn(&str) -> Option<OsString> {
        let root = temp.path().to_path_buf();
        move |name: &str| match name {
            "HOME" => Some(root.clone().into_os_string()),
            "XDG_DATA_HOME" => Some(root.join("prefix/share").into_os_string()),
            "XDG_BIN_HOME" => Some(root.join("prefix/bin").into_os_string()),
            "XDG_CACHE_HOME" => Some(root.join("cache").into_os_string()),
            _ => None,
        }
    }

    #[test]
    fn a_release_that_was_taken_back_is_offered_as_one_that_did_not_start() {
        use crate::update_service::{UpdateCheck, answer};
        let temp = Temp::new("offer-failed");
        let (dirs, _old, new) = setup(&temp);
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("not READY".into()), Ok(())]), ..Fake::default() };
        go_to(&dirs, &new.id, &mut fake, "updated 2.0", &mut |_| {}).unwrap_err();
        let offer = |version: &str| {
            let artifact = feed::Artifact { url: String::new(), size: 0, sha256: String::new(), unpacked: 0 };
            let release = feed::Release {
                version: version.into(), date: String::new(), notes_url: String::new(), attaches_sessions_from: None, artifact,
            };
            answer(Check::Available(release), &dirs)
        };
        assert_eq!(offer("2.0"), UpdateCheck::Available { version: "2.0".into(), failed: true });
        assert_eq!(offer("3.0"), UpdateCheck::Available { version: "3.0".into(), failed: false });
    }

    #[test]
    fn the_build_that_runs_is_not_offered_as_the_previous_one() {
        use crate::update_service::previous_with;
        let temp = Temp::new("previous-runs");
        let (dirs, old, new) = setup(&temp);
        go_to(&dirs, &new.id, &mut Fake::default(), "updated 2.0", &mut |_| {}).unwrap();
        let env = stand(&temp);
        let exe = |id: &str| dirs.versions().join(id).join("sky-feather");
        assert_eq!(previous_with(&env, &exe(&new.id)).as_deref(), Some("1.0"));
        assert_eq!(previous_with(&env, &exe(&old.id)), None);
    }

    #[test]
    fn an_update_that_succeeds_leaves_its_result_in_the_log() {
        let temp = Temp::new("logged");
        let (dirs, _old, new) = setup(&temp);
        go_to(&dirs, &new.id, &mut Fake::default(), "updated 2.0", &mut |_| {}).unwrap();
        let mut lines = Vec::new();
        let exe = dirs.versions().join(&new.id).join("sky-feather");
        let mut fake = Fake { running: true, ..Fake::default() };
        logged_update(Mode::Back, &stand(&temp), &exe, &mut fake, &mut |_| {}, &mut |line| lines.push(line.to_owned())).unwrap();
        assert_eq!(lines, ["Update result: back 1.0"]);
    }

    #[test]
    fn failed_start_restores_previous_build() {
        let temp = Temp::new("rollback");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("not READY".into()), Ok(())]), ..Fake::default() };
        let mut events = Vec::new();
        let result = go_to(&dirs, &new.id, &mut fake, "Updated to 2.0", &mut |event| events.push(event));
        assert!(result.is_err());
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(layout::failed(&dirs).map(|failed| failed.id), Some(new.id));
        assert_eq!(fake.calls, ["is_running", "stop", "start", "start"]);
        assert_eq!(fake.notes[1], "came-back 1.0");
        assert!(events.iter().any(|event| matches!(event, Event::CameBack { .. })));
    }

    #[test]
    fn a_new_copy_that_cannot_be_stopped_is_not_followed_by_a_second_start_or_a_came_back_report() {
        let temp = Temp::new("rollback-new-copy-stays");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake {
            running: true,
            starts: VecDeque::from([Err("did not come up within 20 s; the new copy could not be stopped: busy".into())]),
            failed_start_stays: true,
            ..Fake::default()
        };
        let mut events = Vec::new();
        let error = go_to(&dirs, &new.id, &mut fake, "Updated to 2.0", &mut |event| events.push(event)).unwrap_err();
        assert!(error.contains("could not be stopped") && error.contains("previous build was not started"), "{error}");
        // One start only; the links still go back, so the next launch is the previous build.
        assert_eq!(fake.calls, ["is_running", "stop", "start"]);
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(layout::failed(&dirs).map(|failed| failed.id), Some(new.id));
        assert!(!events.iter().any(|event| matches!(event, Event::CameBack { .. } | Event::Restarted { .. })));
        assert!(events.iter().any(|event| matches!(event, Event::Note(text) if text.contains("previous build was not started"))));
    }

    #[test]
    fn failed_stop_changes_nothing() {
        let temp = Temp::new("stop-fails");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake { running: true, stops: VecDeque::from([Err("still running".into())]), ..Fake::default() };
        let result = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |_| {});
        assert_eq!(result, Err("still running".into()));
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert!(layout::failed(&dirs).is_none());
        assert_eq!(fake.calls, ["is_running", "stop"]);
    }

    fn block_bin_link(dirs: &Dirs) {
        let link = dirs.bin.join("sky-feather");
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
    }

    #[test]
    fn failed_make_current_after_stop_still_starts_a_copy() {
        let temp = Temp::new("make-current-fails");
        let (dirs, old, new) = setup(&temp);
        block_bin_link(&dirs);
        let mut fake = Fake { running: true, ..Fake::default() };
        let mut events = Vec::new();
        let result = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |event| events.push(event));
        let error = result.unwrap_err();
        assert!(error.contains("found a directory"), "{error}");
        // The engine had moved the link before it failed: it goes back, though the files cannot all be restored.
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.calls, ["is_running", "stop", "start"]);
        assert!(fake.notes[0].starts_with("Update failed: "), "{:?}", fake.notes);
        assert!(events.iter().any(|event| matches!(event, Event::Restarted { .. })));
    }

    #[test]
    fn failed_make_current_and_failed_start_report_both() {
        let temp = Temp::new("make-current-and-start-fail");
        let (dirs, _old, new) = setup(&temp);
        block_bin_link(&dirs);
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("no display".into())]), ..Fake::default() };
        let mut events = Vec::new();
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |event| events.push(event)).unwrap_err();
        assert!(error.contains("found a directory") && error.ends_with("restart failed: no display"), "{error}");
        assert!(events.contains(&Event::StillDown { why: "no display".into() }));
    }

    #[test]
    fn failed_make_current_of_a_stopped_copy_starts_nothing() {
        let temp = Temp::new("make-current-fails-stopped");
        let (dirs, _old, new) = setup(&temp);
        block_bin_link(&dirs);
        let mut fake = Fake::default();
        assert!(go_to(&dirs, &new.id, &mut fake, "Updated", &mut |_| {}).is_err());
        assert_eq!(fake.calls, ["is_running"]);
    }

    /// The new build ships an icon size whose place is taken by a folder: `make_true` fails after the switch for
    /// the new build only, so the previous one can be restored whole.
    fn setup_new_build_that_cannot_be_made_true(temp: &Temp) -> (Dirs, Package, Package) {
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed_with_icons(temp.path(), "new", "2.0", &["48x48", "64x64"]);
        install(&dirs, &old.dir, None, &mut |_| {}).unwrap();
        add(&dirs, &new);
        fs::create_dir_all(temp.path().join("prefix/share/icons/hicolor/64x64/apps/sky-feather.png")).unwrap();
        (dirs, old, new)
    }

    #[test]
    fn a_failure_after_the_switch_rolls_back_and_starts_the_previous_build() {
        let temp = Temp::new("make-true-fails");
        let (dirs, old, new) = setup_new_build_that_cannot_be_made_true(&temp);
        let mut fake = Fake { running: true, ..Fake::default() };
        let mut events = Vec::new();
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |event| events.push(event)).unwrap_err();
        assert!(!error.contains("previous build"), "the rollback is whole: {error}");
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.calls, ["is_running", "stop", "start"]);
        assert!(fake.notes[0].starts_with("Update failed: "), "{:?}", fake.notes);
        assert!(events.contains(&Event::Restarted { label: label(&dirs, &old.id) }));
    }

    #[test]
    fn a_failure_after_the_switch_of_a_stopped_copy_puts_the_link_back_and_starts_nothing() {
        let temp = Temp::new("make-true-fails-stopped");
        let (dirs, old, new) = setup_new_build_that_cannot_be_made_true(&temp);
        let mut fake = Fake::default();
        assert!(go_to(&dirs, &new.id, &mut fake, "Updated", &mut |_| {}).is_err());
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.calls, ["is_running"]);
    }

    #[test]
    fn a_rollback_that_cannot_move_the_link_names_the_build_that_stays_current() {
        let temp = Temp::new("undo-fails");
        let (dirs, _old, new) = setup(&temp);
        // A folder in place of `previous`: there is nothing to go back to.
        let sabotage = Some(dirs.versions().parent().unwrap().join("previous"));
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("not READY".into()), Ok(())]), sabotage_on_first_start: sabotage, ..Fake::default() };
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |_| {}).unwrap_err();
        assert_eq!(layout::current(&dirs).as_deref(), Some(new.id.as_str()));
        assert_eq!(fake.notes[1], "came-back 2.0");
        assert!(error.contains("was started again instead"), "{error}");
    }

    #[test]
    fn a_previous_build_that_holds_the_name_is_not_started_a_second_time() {
        let temp = Temp::new("old-copy-holds-name");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake {
            running: true,
            starts: VecDeque::from([Err("another copy holds the bus name".into())]),
            foreign_owner: Some(dirs.version(&old.id).join("sky-feather")),
            ..Fake::default()
        };
        let mut events = Vec::new();
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |event| events.push(event)).unwrap_err();
        assert!(error.contains("nothing more was started"), "{error}");
        assert_eq!(fake.calls, ["is_running", "stop", "start"]);
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert!(layout::failed(&dirs).is_none(), "a build that never ran has not failed");
        assert!(events.iter().any(|event| matches!(event, Event::CameBack { label: back, .. } if *back == label(&dirs, &old.id))));
    }

    #[test]
    fn a_copy_from_outside_that_holds_the_name_is_named_and_not_called_the_previous_build() {
        let temp = Temp::new("outside-copy-holds-name");
        let (dirs, _old, new) = setup(&temp);
        let mut fake = Fake {
            running: true,
            starts: VecDeque::from([Err("another copy holds the bus name".into())]),
            foreign_owner: Some(PathBuf::from("/elsewhere/sky-feather")),
            ..Fake::default()
        };
        let mut events = Vec::new();
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |event| events.push(event)).unwrap_err();
        assert!(error.contains("/elsewhere/sky-feather is running"), "{error}");
        assert_eq!(fake.calls, ["is_running", "stop", "start"]);
        assert!(!events.iter().any(|event| matches!(event, Event::CameBack { .. } | Event::StillDown { .. })));
    }

    #[test]
    fn only_the_current_build_counts_as_the_new_copy() {
        let temp = Temp::new("owner");
        let (dirs, old, new) = setup(&temp);
        go_to(&dirs, &new.id, &mut Fake::default(), "Updated", &mut |_| {}).unwrap();
        let new_exe = dirs.version(&new.id).join("sky-feather");
        assert_eq!(judge_owner(&dirs, Some(&new_exe)), Ok(()));
        assert_eq!(judge_owner(&dirs, None), Ok(()));
        let replaced = PathBuf::from(format!("{} (deleted)", new_exe.display()));
        for other in [dirs.version(&old.id).join("sky-feather"), replaced, PathBuf::from("/elsewhere/sky-feather")] {
            let (why, instead) = judge_owner(&dirs, Some(&other)).unwrap_err();
            assert!(why.contains("another copy"), "{why}");
            assert_eq!(instead, Some(other));
        }
    }

    #[test]
    fn failed_rollback_step_still_starts_a_copy() {
        let temp = Temp::new("rollback-fails");
        let (dirs, old, new) = setup(&temp);
        let sabotage = Some(dirs.bin.join("sky-feather"));
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("not READY".into()), Ok(())]), sabotage_on_first_start: sabotage, ..Fake::default() };
        let mut events = Vec::new();
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |event| events.push(event)).unwrap_err();
        assert!(error.contains("not READY") && error.contains("going back to the previous build failed"), "{error}");
        assert_eq!(fake.calls, ["is_running", "stop", "start", "start"]);
        // The link did go back before the step that failed: the note says so.
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.notes[1], "came-back 1.0");
        assert!(!events.iter().any(|event| matches!(event, Event::CameBack { .. })));
    }

    #[test]
    fn failed_rollback_and_failed_second_start_report_all() {
        let temp = Temp::new("rollback-and-start-fail");
        let (dirs, _old, new) = setup(&temp);
        let sabotage = Some(dirs.bin.join("sky-feather"));
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("first".into()), Err("second".into())]), sabotage_on_first_start: sabotage, ..Fake::default() };
        let error = go_to(&dirs, &new.id, &mut fake, "Updated", &mut |_| {}).unwrap_err();
        assert!(error.contains("first") && error.contains("restart of previous build failed: second") && error.contains("going back"), "{error}");
        assert_eq!(fake.calls, ["is_running", "stop", "start", "start"]);
    }

    #[test]
    fn unknown_running_state_is_an_error_and_changes_nothing() {
        let temp = Temp::new("bus-fails");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake { running_error: Some("session bus: gone".into()), ..Fake::default() };
        assert_eq!(go_to(&dirs, &new.id, &mut fake, "Updated", &mut |_| {}), Err("session bus: gone".into()));
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.calls, ["is_running"]);
    }

    #[test]
    fn install_tells_when_the_running_state_is_unknown() {
        let temp = Temp::new("install-bus-fails");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let package = sealed(temp.path(), "one", "1.0");
        let mut fake = Fake { running_error: Some("session bus: gone".into()), ..Fake::default() };
        let mut events = Vec::new();
        install(&dirs, &package.dir, Some(&mut fake), &mut |event| events.push(event)).unwrap();
        assert!(events.contains(&Event::Note("could not tell whether sky-feather is running: session bus: gone".into())));
    }

    #[test]
    fn started_copy_gets_the_session_environment_explicitly() {
        let set = |name: &str| match name {
            "WAYLAND_DISPLAY" => Some(OsString::from("wayland-1")),
            "XDG_RUNTIME_DIR" => Some(OsString::from("/run/user/1000")),
            "DBUS_SESSION_BUS_ADDRESS" => Some(OsString::from("unix:path=/run/user/1000/bus")),
            _ => None,
        };
        let args = run_args("app-sky-feather-1", Path::new("/bin/sky-feather"), &["--post-update"], &set);
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
        assert_eq!(args, [
            "--user", "--collect", "--quiet", "--unit=app-sky-feather-1", "--property=ExitType=cgroup",
            "--setenv=WAYLAND_DISPLAY=wayland-1", "--setenv=XDG_RUNTIME_DIR=/run/user/1000",
            "--setenv=DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus",
            "/bin/sky-feather", "--post-update",
        ]);
        let none = run_args("u", Path::new("/p"), &[], &|_| None);
        assert_eq!(none.len(), 6);
    }

    #[test]
    fn a_unit_that_is_already_gone_needs_no_stop() {
        assert_eq!(stop_outcome(Some(0), ""), Ok(()));
        assert_eq!(stop_outcome(Some(5), "Unit app-sky-feather-1.service not loaded."), Ok(()));
        assert_eq!(stop_outcome(Some(1), "Failed to connect to bus"), Err("systemctl stop: Failed to connect to bus".into()));
        assert_eq!(stop_outcome(Some(1), ""), Err("systemctl stop: exit status 1".into()));
    }

    #[test]
    fn failed_start_names_a_unit_that_could_not_be_stopped() {
        assert_eq!(
            failed_start("did not come up within 20 s".into(), Ok(())),
            StartError { why: "did not come up within 20 s".into(), left_running: false, running_instead: None }
        );
        assert_eq!(
            failed_start("did not come up within 20 s".into(), Err("systemctl stop: busy".into())),
            StartError {
                why: "did not come up within 20 s; the new copy could not be stopped: systemctl stop: busy".into(),
                left_running: true,
                running_instead: None,
            }
        );
    }

    #[test]
    fn stopped_copy_is_only_switched() {
        let temp = Temp::new("stopped");
        let (dirs, _old, new) = setup(&temp);
        let mut fake = Fake::default();
        go_to(&dirs, &new.id, &mut fake, "Updated to 2.0", &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(new.id.as_str()));
        assert_eq!(fake.calls, ["is_running"]);
    }

    #[test]
    fn result_notes_cover_update_back_current_and_failure() {
        let current = Event::Current { label: "0.1.2 (abc123, 2026-12-02)".into(), changed: true };
        assert_eq!(result_note(Mode::Update, &[current], &Ok(())), "updated 0.1.2");
        let previous = Event::Current { label: "0.1.1 (def456, 2026-12-01)".into(), changed: true };
        assert_eq!(result_note(Mode::Back, &[previous], &Ok(())), "back 0.1.1");
        assert_eq!(result_note(Mode::Update, &[Event::UpToDate { label: "0.1.2".into() }], &Ok(())), "Already up to date");
        assert_eq!(result_note(Mode::Update, &[Event::NoBuild { version: "0.1.3".into() }], &Ok(())), "Update failed: no build for this platform in 0.1.3");
        assert_eq!(result_note(Mode::Update, &[], &Err("network\nfailed".into())), "Update failed: network failed");
    }

    #[test]
    fn command_line_forms() {
        let words = |args: &[&str]| args.iter().map(|word| (*word).into()).collect::<Vec<String>>();
        assert_eq!(main(&[]), None);
        assert_eq!(main(&words(&["set", "get"])), Some(2));
        assert_eq!(main(&words(&["update", "--check", "--back"])), Some(2));
        assert_eq!(main(&words(&["install"])), Some(2));
        assert_eq!(main(&words(&["platform", "x"])), Some(2));
    }

    #[test]
    fn app_description_is_valid() { assert_eq!(APP.check(), Ok(())); }
}
