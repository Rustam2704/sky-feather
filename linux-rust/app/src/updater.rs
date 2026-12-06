//! Install, update, and go back through the shared update engine.
use rustam_build::Build;
use rustam_update::app::App;
use rustam_update::command::{self, Back, Newer, NotHere};
use rustam_update::feed::{self, Check};
use rustam_update::fetch::{self, Stage};
use rustam_update::layout::{self, Dirs, Lock, Package};
use rustam_update::net::Net;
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

pub fn package(dir: &Path) -> Result<String, String> {
    Package::seal(&APP, dir, &own()).map(|package| package.id).map_err(|error| error.to_string())
}

#[derive(Debug, PartialEq, Eq)]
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
    fn is_running(&mut self) -> bool;
    fn stop(&mut self) -> Result<(), String>;
    fn start(&mut self, note: &str) -> Result<(), String>;
}

pub struct Session {
    connection: Option<Connection>,
    /// The program link the engine keeps in the bin folder: it follows the current build, also after a rollback.
    program: PathBuf,
}

impl Session {
    fn new(dirs: &Dirs) -> Self { Self { connection: None, program: dirs.bin.join("sky-feather") } }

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

fn watch_owner(connection: &Connection, wanted: bool) -> Result<Receiver<Result<(), String>>, String> {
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

fn wait_owner(connection: &Connection, receiver: Receiver<Result<(), String>>, wanted: bool, until: Instant, timeout: &str) -> Result<(), String> {
    // A single state read closes the gap between subscribing and waiting for a signal.
    if has_owner(connection)? == wanted { return Ok(()) }
    let left = until.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(left) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(timeout.into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("NameOwnerChanged listener ended".into()),
    }
}

fn systemd_run(unit: &str, program: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new("systemd-run")
        .args(["--user", "--collect", "--quiet"]).arg(format!("--unit={unit}"))
        .arg(program).args(args)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .output().map_err(|error| format!("systemd-run: {error}"))?;
    if output.status.success() { return Ok(()) }
    let start = output.stderr.len().saturating_sub(300);
    let detail = String::from_utf8_lossy(&output.stderr[start..]);
    let detail = detail.trim();
    Err(if detail.is_empty() { format!("systemd-run: {}", output.status) } else { format!("systemd-run: {detail}") })
}

impl Manager for Session {
    fn is_running(&mut self) -> bool {
        self.connection().and_then(has_owner).unwrap_or(false)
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

    fn start(&mut self, note: &str) -> Result<(), String> {
        let program = self.program.clone();
        let connection = self.connection()?;
        let receiver = watch_owner(connection, true)?;
        let until = Instant::now() + Duration::from_secs(20);
        let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|error| error.to_string())?.as_millis();
        systemd_run(&format!("app-sky-feather-{millis}"), &program, &["--post-update", "--update-note", note])?;
        wait_owner(connection, receiver, true, until, "did not come up within 20 s")
    }
}

pub fn install(dirs: &Dirs, dir: &Path, manager: Option<&mut dyn Manager>, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let placed = command::place(dirs, &lock, dir).map_err(|error| error.to_string())?;
    tell(Event::Placed { label: placed.label.clone(), fresh: placed.fresh });
    let current = command::make_current(dirs, &lock, &placed.id).map_err(|error| error.to_string())?;
    tell(Event::Current { label: placed.label, changed: current.changed });
    for step in &current.steps {
        tell(Event::File { path: step.path.clone(), changed: step.changed });
    }
    if manager.is_some_and(Manager::is_running) {
        tell(Event::Note("the running sky-feather copy stays on the old build until it restarts".into()));
    }
    Ok(())
}

/// Makes `id` current and running; a build that does not come up is taken back.
pub fn go_to(dirs: &Dirs, id: &str, manager: &mut dyn Manager, note_ok: &str, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let was = layout::current(dirs);
    let running = manager.is_running();
    if running {
        manager.stop()?;
    }
    let current = command::make_current(dirs, &lock, id).map_err(|error| error.to_string())?;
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
        Err(why) => {
            let _undone = layout::undo_switch(dirs, &lock, id).map_err(|error| error.to_string())?;
            layout::mark_failed(dirs, &lock, id).map_err(|error| error.to_string())?;
            let _steps = layout::make_true(dirs, &lock).map_err(|error| error.to_string())?;
            let back_version = was.as_deref().and_then(|old| layout::build_of(dirs, old)).map_or_else(|| "unknown".to_string(), |build| build.version);
            let back_note = format!("came-back {back_version}");
            match manager.start(&back_note) {
                Ok(()) => {
                    let old_label = was.as_deref().map_or_else(|| "unknown".into(), |old| label(dirs, old));
                    tell(Event::CameBack { label: old_label, why: why.clone() });
                    Err(format!("sky-feather {new_label} did not come up: {why}"))
                }
                Err(second) => {
                    tell(Event::StillDown { why: second.clone() });
                    Err(format!("sky-feather {new_label} did not come up: {why}; restart of previous build failed: {second}"))
                }
            }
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

fn result_note(mode: Mode, events: &[Event], result: &Result<(), String>) -> String {
    if let Err(error) = result {
        let one_line = error.split_whitespace().collect::<Vec<_>>().join(" ");
        return format!("Update failed: {}", one_line.chars().take(200).collect::<String>());
    }
    if events.iter().any(|event| matches!(event, Event::UpToDate { .. })) {
        return "Already up to date".into();
    }
    if let Some(version) = events.iter().find_map(|event| match event {
        Event::NoBuild { version } => Some(version),
        _ => None,
    }) {
        return format!("Update failed: no build for this platform in {version}");
    }
    if let Some(label) = events.iter().rev().find_map(|event| match event {
        Event::Current { label, .. } => Some(label),
        _ => None,
    }) {
        let version = label.split_whitespace().next().unwrap_or(label);
        return format!("{} {version}", if mode == Mode::Back { "back" } else { "updated" });
    }
    "Update failed: no result was reported".into()
}

pub fn start_detached(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    systemd_run("sky-feather-update", &exe, args)
}

fn usage() -> i32 {
    eprintln!("usage: sky-feather --version | platform | package <dir> | install <dir> [--prefix <P>] | update [--check|--back]");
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
            update(mode, &env, &exe, &mut session()?, &mut tell)
        }
        _ => Err("usage".into()),
    }
}

pub fn main(args: &[String]) -> Option<i32> {
    let word = args.first()?.as_str();
    if !matches!(word, "--version" | "-V" | "platform" | "package" | "install" | "update") { return None; }
    if matches!(word, "--version" | "-V" | "platform") && args.len() != 1 { return Some(usage()); }
    if word == "package" && args.len() != 2 { return Some(usage()); }
    match run(args) {
        Ok(()) => Some(0),
        Err(error) if error == "usage" => Some(usage()),
        Err(error) => { eprintln!("sky-feather: {error}"); Some(1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!("sky-feather-{name}-{}-{nanos}-{serial}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path { &self.0 }
    }
    impl Drop for Temp { fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); } }

    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        running: bool,
        stops: VecDeque<Result<(), String>>,
        starts: VecDeque<Result<(), String>>,
        notes: Vec<String>,
    }
    impl Manager for Fake {
        fn is_running(&mut self) -> bool { self.calls.push("is_running".into()); self.running }
        fn stop(&mut self) -> Result<(), String> { self.calls.push("stop".into()); self.stops.pop_front().unwrap_or(Ok(())) }
        fn start(&mut self, note: &str) -> Result<(), String> {
            self.calls.push("start".into());
            self.notes.push(note.into());
            self.starts.pop_front().unwrap_or(Ok(()))
        }
    }

    fn sealed(parent: &Path, name: &str, version: &str) -> Package {
        let dir = parent.join(name);
        fs::create_dir_all(dir.join("share/applications")).unwrap();
        fs::create_dir_all(dir.join("share/icons/hicolor/48x48/apps")).unwrap();
        fs::write(dir.join("sky-feather"), name).unwrap();
        fs::set_permissions(dir.join("sky-feather"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("share/applications/sky-feather.desktop"), "[Desktop Entry]\nName=Sky Feather\n").unwrap();
        fs::write(dir.join("share/icons/hicolor/48x48/apps/sky-feather.png"), b"icon").unwrap();
        Package::seal(&APP, &dir, &Build { version: version.into(), release: true, commit: None, commit_time: None, dirty: false }).unwrap()
    }
    fn add(dirs: &Dirs, package: &Package) {
        let lock = Lock::take(dirs).unwrap();
        let _placed = command::place(dirs, &lock, &package.dir).unwrap();
    }
    fn setup(temp: &Temp) -> (Dirs, Package, Package) {
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed(temp.path(), "new", "2.0");
        install(&dirs, &old.dir, None, &mut |_| {}).unwrap();
        add(&dirs, &new);
        (dirs, old, new)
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
        assert_eq!(main(&words(&["set", "get"])), None);
        assert_eq!(main(&words(&["update", "--check", "--back"])), Some(2));
        assert_eq!(main(&words(&["install"])), Some(2));
        assert_eq!(main(&words(&["platform", "x"])), Some(2));
    }

    #[test]
    fn app_description_is_valid() { assert_eq!(APP.check(), Ok(())); }
}
