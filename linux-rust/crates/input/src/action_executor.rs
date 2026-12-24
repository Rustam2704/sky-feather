//! Translation of `ActionExecutor.cs`.
//!
//! Windows `SendInput` becomes one uinput virtual device, created once (in
//! [`init`], also lazily on first use) and kept for the life of the process.

use crate::{pen_screen_mapper, screenshot_service};
use evdev::uinput::VirtualDevice;
use evdev::{AbsInfo, AbsoluteAxisCode, AttributeSet, EventType, InputEvent, KeyCode, UinputAbsSetup};
use sky_feather_base::health::{self, Problem};
use sky_feather_base::{app_paths, log, ActionKind, Point};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use zbus::zvariant::Value;

static DEVICE: Mutex<Option<VirtualInput>> = Mutex::new(None);

/// The steps of each of the device's two axes. The compositor spreads them over the whole
/// desktop, so one step is a small part of a pixel.
const AXIS_STEPS: i32 = 1 << 16;

/// The virtual device, the keys that are down on it and where its axes stand.
struct VirtualInput {
    device: VirtualDevice,
    down: KeysDown,
    axes: (i32, i32),
}

impl VirtualInput {
    /// Presses `keys`. A mouse button acts at the pointer, and a pen does not take the pointer
    /// along (KWin keeps the two apart), so the pointer is first put at the pen, `at`. That is
    /// also how KWin itself presses a mouse button for a pen's button.
    fn press(&mut self, keys: &[KeyCode], at: Option<Point>) {
        let events = self.down.press(keys);
        if events.iter().any(|event| is_mouse_button(event.code())) {
            if let Some(place) = at.and_then(pen_screen_mapper::on_desktop) {
                self.axes = axis_values(place, self.axes);
                self.emit(&[axis_event(AbsoluteAxisCode::ABS_X, self.axes.0), axis_event(AbsoluteAxisCode::ABS_Y, self.axes.1)]);
            }
        }
        self.emit(&events);
    }

    fn release(&mut self, keys: &[KeyCode]) {
        let events = self.down.release(keys);
        self.emit(&events);
    }

    /// Writes one batch; the device appends the SYN_REPORT.
    fn emit(&mut self, batch: &[InputEvent]) {
        if batch.is_empty() {
            return;
        }
        if let Err(err) = self.device.emit(batch) {
            log::write_err("ACTION", "uinput write failed", &err);
        }
    }
}

/// The axis values for a place on the desktop (fractions of its size). The kernel drops a value an
/// axis already has, although the mouse may have taken the pointer away since: the same place
/// again is one step aside.
fn axis_values((x, y): (f64, f64), now: (i32, i32)) -> (i32, i32) {
    let step = |fraction: f64| ((fraction * f64::from(AXIS_STEPS)) as i32).min(AXIS_STEPS - 1);
    let next = (step(x), step(y));
    if next == now { (next.0 ^ 1, next.1) } else { next }
}

fn is_mouse_button(code: u16) -> bool {
    [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE].iter().any(|button| button.code() == code)
}

/// How many chords hold each key. Two bindings may name the same key (a held `Alt+RMB` and a
/// tapped `Alt+Z`): it goes down with the first and up with the last of them.
#[derive(Default)]
struct KeysDown(HashMap<KeyCode, u32>);

impl KeysDown {
    /// The events that press `keys`, in order, without those that are down already.
    fn press(&mut self, keys: &[KeyCode]) -> Vec<InputEvent> {
        keys.iter()
            .filter(|&&key| {
                let holders = self.0.entry(key).or_default();
                *holders += 1;
                *holders == 1
            })
            .map(|&key| key_event(key, true))
            .collect()
    }

    /// The events that release `keys`, in reverse order, without those another chord holds.
    fn release(&mut self, keys: &[KeyCode]) -> Vec<InputEvent> {
        keys.iter()
            .rev()
            .filter(|key| {
                let Some(holders) = self.0.get_mut(key) else { return false };
                *holders -= 1;
                let last = *holders == 0;
                if last {
                    self.0.remove(key);
                }
                last
            })
            .map(|&key| key_event(key, false))
            .collect()
    }
}

/// The virtual device's name; the pointer watch recognises its own device by it.
pub const VIRTUAL_DEVICE_NAME: &str = "Sky Feather virtual input";

const LETTERS: [KeyCode; 26] = [
    KeyCode::KEY_A, KeyCode::KEY_B, KeyCode::KEY_C, KeyCode::KEY_D, KeyCode::KEY_E, KeyCode::KEY_F,
    KeyCode::KEY_G, KeyCode::KEY_H, KeyCode::KEY_I, KeyCode::KEY_J, KeyCode::KEY_K, KeyCode::KEY_L,
    KeyCode::KEY_M, KeyCode::KEY_N, KeyCode::KEY_O, KeyCode::KEY_P, KeyCode::KEY_Q, KeyCode::KEY_R,
    KeyCode::KEY_S, KeyCode::KEY_T, KeyCode::KEY_U, KeyCode::KEY_V, KeyCode::KEY_W, KeyCode::KEY_X,
    KeyCode::KEY_Y, KeyCode::KEY_Z,
];

/// Indexed by the digit value (0..=9).
const DIGITS: [KeyCode; 10] = [
    KeyCode::KEY_0, KeyCode::KEY_1, KeyCode::KEY_2, KeyCode::KEY_3, KeyCode::KEY_4,
    KeyCode::KEY_5, KeyCode::KEY_6, KeyCode::KEY_7, KeyCode::KEY_8, KeyCode::KEY_9,
];

/// F1..=F24 (index 0..=23); the kernel numbers F11/F12 and F13..F24 apart from F1..F10.
const FUNCTION_KEYS: [KeyCode; 24] = [
    KeyCode::KEY_F1, KeyCode::KEY_F2, KeyCode::KEY_F3, KeyCode::KEY_F4, KeyCode::KEY_F5,
    KeyCode::KEY_F6, KeyCode::KEY_F7, KeyCode::KEY_F8, KeyCode::KEY_F9, KeyCode::KEY_F10,
    KeyCode::KEY_F11, KeyCode::KEY_F12, KeyCode::KEY_F13, KeyCode::KEY_F14, KeyCode::KEY_F15,
    KeyCode::KEY_F16, KeyCode::KEY_F17, KeyCode::KEY_F18, KeyCode::KEY_F19, KeyCode::KEY_F20,
    KeyCode::KEY_F21, KeyCode::KEY_F22, KeyCode::KEY_F23, KeyCode::KEY_F24,
];

/// NUM0..NUM9, indexed by the digit value.
const KEYPAD_DIGITS: [KeyCode; 10] = [
    KeyCode::KEY_KP0, KeyCode::KEY_KP1, KeyCode::KEY_KP2, KeyCode::KEY_KP3, KeyCode::KEY_KP4,
    KeyCode::KEY_KP5, KeyCode::KEY_KP6, KeyCode::KEY_KP7, KeyCode::KEY_KP8, KeyCode::KEY_KP9,
];

/// Single-character tokens for the punctuation keys (US positions; `+` is the separator,
/// so the plus key is written `PLUS` or `OEM_PLUS`). Not in the original, which only knew
/// the `OEM_*` names and dropped anything else.
const PUNCTUATION: &[(u8, KeyCode)] = &[
    (b'-', KeyCode::KEY_MINUS),
    (b'=', KeyCode::KEY_EQUAL),
    (b';', KeyCode::KEY_SEMICOLON),
    (b'\'', KeyCode::KEY_APOSTROPHE),
    (b'[', KeyCode::KEY_LEFTBRACE),
    (b']', KeyCode::KEY_RIGHTBRACE),
    (b'\\', KeyCode::KEY_BACKSLASH),
    (b',', KeyCode::KEY_COMMA),
    (b'.', KeyCode::KEY_DOT),
    (b'/', KeyCode::KEY_SLASH),
    (b'`', KeyCode::KEY_GRAVE),
];

/// The named tokens of the chord table (upper case).
const NAMED_KEYS: &[(&str, KeyCode)] = &[
    ("CTRL", KeyCode::KEY_LEFTCTRL),
    ("SHIFT", KeyCode::KEY_LEFTSHIFT),
    ("ALT", KeyCode::KEY_LEFTALT),
    ("WIN", KeyCode::KEY_LEFTMETA),
    ("WINDOWS", KeyCode::KEY_LEFTMETA),
    ("ESC", KeyCode::KEY_ESC),
    ("TAB", KeyCode::KEY_TAB),
    ("ENTER", KeyCode::KEY_ENTER),
    ("RETURN", KeyCode::KEY_ENTER),
    ("SPACE", KeyCode::KEY_SPACE),
    ("DELETE", KeyCode::KEY_DELETE),
    ("BACKSPACE", KeyCode::KEY_BACKSPACE),
    ("INSERT", KeyCode::KEY_INSERT),
    ("HOME", KeyCode::KEY_HOME),
    ("END", KeyCode::KEY_END),
    ("PAGEUP", KeyCode::KEY_PAGEUP),
    ("PAGEDOWN", KeyCode::KEY_PAGEDOWN),
    ("LEFT", KeyCode::KEY_LEFT),
    ("UP", KeyCode::KEY_UP),
    ("RIGHT", KeyCode::KEY_RIGHT),
    ("DOWN", KeyCode::KEY_DOWN),
    ("OEM_PLUS", KeyCode::KEY_EQUAL),
    ("PLUS", KeyCode::KEY_EQUAL),
    ("OEM_MINUS", KeyCode::KEY_MINUS),
    ("OEM_COMMA", KeyCode::KEY_COMMA),
    ("OEM_PERIOD", KeyCode::KEY_DOT),
    ("NUM_ADD", KeyCode::KEY_KPPLUS),
    ("NUM_SUBTRACT", KeyCode::KEY_KPMINUS),
    ("NUM_MULTIPLY", KeyCode::KEY_KPASTERISK),
    ("NUM_DIVIDE", KeyCode::KEY_KPSLASH),
    ("PRINT", KeyCode::KEY_SYSRQ),
    ("LMB", KeyCode::BTN_LEFT),
    ("RMB", KeyCode::BTN_RIGHT),
    ("MMB", KeyCode::BTN_MIDDLE),
];

fn device() -> MutexGuard<'static, Option<VirtualInput>> {
    DEVICE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Creates the virtual input device. Called once at start-up; also done lazily
/// by [`execute`] if it did not succeed the first time.
pub fn init() {
    ensure_device(&mut device());
}

fn ensure_device(slot: &mut Option<VirtualInput>) -> bool {
    if slot.is_some() {
        return true;
    }
    // Retried on every action (the user's next press is the event); reported and logged
    // once per failure, cleared by the first success.
    match create_device() {
        Ok(created) => {
            *slot = Some(VirtualInput { device: created, down: KeysDown::default(), axes: (0, 0) });
            health::clear(Problem::VirtualInput);
            true
        }
        Err(err) => {
            if !health::active().iter().any(|(problem, _)| *problem == Problem::VirtualInput) {
                log::write_err("ACTION", "Could not create the uinput virtual device", &err);
            }
            health::report(Problem::VirtualInput, err.to_string());
            false
        }
    }
}

/// Every key a chord can name: the virtual device must declare each one, or the kernel
/// drops its events.
fn chord_keys() -> impl Iterator<Item = KeyCode> {
    LETTERS
        .iter()
        .chain(&DIGITS)
        .chain(&FUNCTION_KEYS)
        .chain(&KEYPAD_DIGITS)
        .chain(PUNCTUATION.iter().map(|(_, key)| key))
        .chain(NAMED_KEYS.iter().map(|(_, key)| key))
        .copied()
}

fn create_device() -> std::io::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for key in chord_keys() {
        keys.insert(key);
    }
    let axis = |code| UinputAbsSetup::new(code, AbsInfo::new(0, 0, AXIS_STEPS - 1, 0, 0, 0));
    VirtualDevice::builder()?
        .name(VIRTUAL_DEVICE_NAME)
        .with_keys(&keys)?
        .with_absolute_axis(&axis(AbsoluteAxisCode::ABS_X))?
        .with_absolute_axis(&axis(AbsoluteAxisCode::ABS_Y))?
        .build()
}

/// Runs an action. `at` is the pen's point, where a mouse button has to land; `None` for an
/// action the mouse asked for, whose pointer is there already.
pub fn execute(kind: ActionKind, value: &str, at: Option<Point>) {
    match kind {
        ActionKind::Keys => send_chord(value, at),
        ActionKind::ScreenClip => {
            // A user may point this at a specific screenshot app; otherwise
            // fall back to the built-in region capture.
            // The checked file is the one started: the resolved path, never a PATH lookup
            // of a bare name.
            if value.trim().is_empty() {
                screenshot_service::capture();
            } else if let Some(program) = program_file(value) {
                // The original's `UseShellExecute`: an executable runs, any other file opens
                // with the desktop's handler for its type.
                let command = if is_executable(&program) {
                    Command::new(program)
                } else {
                    let mut open = Command::new("xdg-open");
                    open.arg(program);
                    open
                };
                let named = value.to_owned();
                spawn_detached(command, value, move |err| {
                    log::write_err("ACTION", &format!("Could not start {named}"), &err);
                });
            } else {
                // Never the screenshot instead: that is not what the button was given.
                log::write("ACTION", &format!("Not started, no such file: {value}"));
            }
        }
        ActionKind::RightClick => press_and_release(&[KeyCode::BTN_RIGHT], at),
        _ => {}
    }
}

/// Whether the action presses a mouse button, which acts wherever the pointer is put.
pub fn presses_mouse_button(kind: ActionKind, value: &str) -> bool {
    match kind {
        ActionKind::RightClick => true,
        // Not `parse_chord`: a bad chord is logged when it is sent, not by this question.
        ActionKind::Keys => try_parse_chord(value).is_ok_and(|keys| keys.iter().any(|key| is_mouse_button(key.code()))),
        ActionKind::None | ActionKind::ScreenClip | ActionKind::RadialMenu => false,
    }
}

/// The file a program binding names, resolved; `None` when there is none.
pub fn program_file(value: &str) -> Option<std::path::PathBuf> { program_file_in(value, &app_paths::home()) }

/// A relative name is looked up in the home folder, where the started program stands, never
/// in this process's working folder.
fn program_file_in(value: &str, home: &Path) -> Option<std::path::PathBuf> {
    home.join(value).canonicalize().ok().filter(|path| path.is_file())
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

/// Starts a program without waiting for it, and returns at once: a thread of the program's own
/// starts it, has it put into a unit of its own and waits for its end, so that no zombie is left
/// behind. The caller may be the radial menu's thread or an action's, which must not wait for D-Bus.
/// `failed` runs on that thread when the program could not be started; `what` names the program in
/// the log and in its unit's description.
///
/// The program stands in the home folder, not in ours: its file dialogs begin there, and it
/// does not keep the drive we were started from busy. Without a home folder it stands in `/`.
pub(crate) fn spawn_detached(command: Command, what: &str, failed: impl FnOnce(io::Error) + Send + 'static) {
    let named = what.to_owned();
    let started = std::thread::Builder::new()
        .name("SkyFeather.Program".into())
        .spawn(move || run_program(command, &named, failed, |_| {}));
    if let Err(err) = started {
        log::write_err("ACTION", &format!("Could not start {what}: no thread for it"), &err);
    }
}

/// The work of the program's thread. `spawned` gets the pid of a program that started.
fn run_program(mut command: Command, what: &str, failed: impl FnOnce(io::Error), spawned: impl FnOnce(u32)) {
    stand_in_home(&mut command);
    let mut child = match spawn_in_scope(command, what) {
        Ok(child) => child,
        Err(err) => return failed(err),
    };
    spawned(child.id());
    match child.wait() {
        Ok(status) => {
            if let Some(line) = exit_line(what, status) {
                log::write("ACTION", &line);
            }
        }
        Err(err) => log::write_err("ACTION", &format!("Could not wait for {what}"), &err),
    }
}

/// Spawns `command` into a scope of the user manager, as Plasma starts programs: left in our own
/// unit, one out-of-memory kill in any started program would stop all of them and us with them.
///
/// The child is held before it runs the program until the scope is asked for. `spawn` does not
/// return before the child runs the program, so another thread does the asking.
fn spawn_in_scope(mut command: Command, what: &str) -> io::Result<Child> {
    let program = Path::new(command.get_program()).file_name().unwrap_or_default().to_string_lossy().into_owned();
    let unscoped = |err: &io::Error| log::write_err("ACTION", &format!("\"{what}\" runs in Sky Feather's own unit"), err);
    let (ours, childs) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(err) => {
            unscoped(&err);
            return command.spawn();
        }
    };
    std::thread::scope(|scope| {
        let helper = std::thread::Builder::new()
            .name("SkyFeather.Scope".into())
            .spawn_scoped(scope, || release_after_scope(&ours, &program, what));
        // Without the helper nothing would release the child: it is not held then.
        match &helper {
            Ok(_) => hold_until_released(&mut command, &ours, childs),
            Err(err) => unscoped(err),
        }
        let child = command.spawn();
        // The command owns the child's end: when the fork failed, the helper gets its end of
        // file only from this.
        drop(command);
        if helper.is_ok_and(|helper| helper.join().is_err()) {
            log::write("ACTION", &format!("The thread that makes the unit of \"{what}\" panicked"));
        }
        child
    })
}

/// Makes the child of `command` report its pid on `childs` and wait there before it runs the program.
fn hold_until_released(command: &mut Command, ours: &UnixStream, childs: UnixStream) {
    let ours = ours.as_raw_fd();
    // SAFETY: the closure makes only async-signal-safe calls: no allocation, no lock.
    unsafe {
        command.pre_exec(move || {
            wait_for_release(childs.as_raw_fd(), ours);
            Ok(())
        });
    }
}

/// Runs in the forked child. Whatever comes back (the byte, an end of file, an error), the
/// program has to start.
fn wait_for_release(childs: RawFd, ours: RawFd) {
    // SAFETY: plain system calls on descriptors this child holds, with buffers on its stack.
    unsafe {
        // Our end's copy here would keep the end of file away if Sky Feather died.
        libc::close(ours);
        let pid = libc::getpid().to_ne_bytes();
        // The standard library has reset SIGPIPE in this child already.
        if libc::send(childs, pid.as_ptr().cast(), pid.len(), libc::MSG_NOSIGNAL) != pid.len() as isize {
            return;
        }
        let mut byte = [0u8; 1];
        while libc::recv(childs, byte.as_mut_ptr().cast(), 1, 0) == -1
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
    }
}

/// The helper's work: takes the held child's pid, has it moved, lets it go.
fn release_after_scope(mut ours: &UnixStream, program: &str, what: &str) {
    let mut pid = [0; 4];
    if ours.read_exact(&mut pid).is_err() {
        return; // No child: the fork failed.
    }
    let _release = Release(ours);
    if let Err(err) = join_scope(u32::from_ne_bytes(pid), program, what) {
        log::write("ACTION", &format!("\"{what}\" runs in Sky Feather's own unit: {err}"));
    }
}

/// Releases the held child when dropped, so also if the helper panics. By a written byte, not by
/// closing: a child forked for another program at the same moment holds copies of our ends until
/// its own exec, so two starts at once could wait for each other for ever.
struct Release<'a>(&'a UnixStream);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        // A failure means the child is gone: nothing is left to release.
        let _ = self.0.write_all(&[1]);
    }
}

/// Asks the user manager for a scope with the process `pid` in it. The answer comes when the job
/// is queued, which is enough: the move is by pid and takes effect also after the exec.
fn join_scope(pid: u32, program: &str, what: &str) -> Result<(), String> {
    // The limit is for a user manager that hangs: it must not keep the program from starting.
    let connection = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.method_timeout(Duration::from_secs(5)).build())
        .map_err(|err| err.to_string())?;
    let properties = vec![
        ("PIDs", Value::from(vec![pid])),
        ("Slice", Value::from("app.slice")),
        ("CollectMode", Value::from("inactive-or-failed")),
        ("Description", Value::from(format!("Sky Feather: {what}"))),
    ];
    let aux: Vec<(&str, Vec<(&str, Value)>)> = Vec::new();
    connection
        .call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "StartTransientUnit",
            &(scope_name(program, pid), "fail", properties, aux),
        )
        .map_err(|err| err.to_string())?;
    Ok(())
}

/// `app-<launcher>-<program>-<pid>.scope`, the name systemd's convention gives a started program.
/// A `-` separates its parts, so the program's own become `_`.
fn scope_name(program: &str, pid: u32) -> String {
    let mut name: String = program
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '.' { c } else { '_' })
        .take(100)
        .collect();
    if name.is_empty() {
        name.push_str("program");
    }
    format!("app-skyfeather-{name}-{pid}.scope")
}

/// The log's line about a program that ended badly, with its exit code or signal.
fn exit_line(what: &str, status: ExitStatus) -> Option<String> {
    (!status.success()).then(|| format!("\"{what}\" ended with {status}"))
}

fn stand_in_home(command: &mut Command) {
    let home = app_paths::home();
    let folder = folder_to_stand_in(&home);
    if folder != home {
        log::write("ACTION", &format!("The home folder \"{}\" cannot be entered: starting in /", home.display()));
    }
    command.current_dir(folder);
}

/// `home` when a program can be started in it, else `/`: a folder that cannot be entered
/// would fail the whole start.
fn folder_to_stand_in(home: &Path) -> &Path {
    // Looking up `.` inside it succeeds only for a folder that may be entered. An empty
    // path would turn into our own folder there.
    if home.is_absolute() && home.join(".").metadata().is_ok() { home } else { Path::new("/") }
}

fn key_event(key: KeyCode, down: bool) -> InputEvent {
    InputEvent::new(EventType::KEY.0, key.code(), i32::from(down))
}

fn axis_event(axis: AbsoluteAxisCode, value: i32) -> InputEvent {
    InputEvent::new(EventType::ABSOLUTE.0, axis.0, value)
}

/// Presses `keys` and releases them. The device stays locked across both, so no other
/// action's events can land between them (one `SendInput` call in the original), and the
/// release is written even when the press write failed.
fn press_and_release(keys: &[KeyCode], at: Option<Point>) {
    let mut slot = device();
    if !ensure_device(&mut slot) {
        return;
    }
    if let Some(input) = slot.as_mut() {
        input.press(keys, at);
        input.release(keys);
    }
}

fn send_chord(chord: &str, at: Option<Point>) {
    let keys = parse_chord(chord);
    if !keys.is_empty() {
        press_and_release(&keys, at);
    }
}

/// The keys of `chord`, or none when any token is not a known key: a chord with an unknown
/// token is rejected whole (logged), never shortened to the keys that are known — `Ctrl+=`
/// cut to a lone `Ctrl`, or `Win+;` to `Win`, would fire a different action.
fn parse_chord(chord: &str) -> Vec<KeyCode> {
    match try_parse_chord(chord) {
        Ok(keys) => keys,
        Err(token) => {
            log::write("ACTION", &format!("Chord \"{chord}\" not sent: unknown key \"{token}\""));
            Vec::new()
        }
    }
}

/// Whether every token of `chord` is a known key (for validating a binding as it is typed).
pub fn chord_is_valid(chord: &str) -> bool {
    try_parse_chord(chord).is_ok_and(|keys| !keys.is_empty())
}

fn try_parse_chord(chord: &str) -> Result<Vec<KeyCode>, String> {
    if chord.trim().is_empty() {
        return Ok(Vec::new());
    }
    // An empty token is a missing key (`Ctrl++`): not a chord either.
    chord
        .split('+')
        .map(str::trim)
        .map(|token| to_key_code(token).ok_or_else(|| token.to_string()))
        .collect()
}

pub struct HeldChord {
    keys: Vec<KeyCode>,
}

/// Presses `chord` until the value is dropped; a mouse button of it lands at `at`, the pen's point.
pub fn hold_chord(chord: &str, at: Point) -> Option<HeldChord> {
    let keys = parse_chord(chord);
    if keys.is_empty() {
        return None;
    }
    let mut slot = device();
    if !ensure_device(&mut slot) {
        return None;
    }
    if let Some(input) = slot.as_mut() {
        input.press(&keys, Some(at));
    }
    Some(HeldChord { keys })
}

impl Drop for HeldChord {
    fn drop(&mut self) {
        // The device that took the press lives as long as the process.
        if let Some(input) = device().as_mut() {
            input.release(&self.keys);
        }
    }
}

fn to_key_code(value: &str) -> Option<KeyCode> {
    let value = value.to_uppercase();
    let bytes = value.as_bytes();
    if bytes.len() == 1 {
        match bytes[0] {
            letter @ b'A'..=b'Z' => return Some(LETTERS[usize::from(letter - b'A')]),
            digit @ b'0'..=b'9' => return Some(DIGITS[usize::from(digit - b'0')]),
            _ => {
                if let Some((_, key)) = PUNCTUATION.iter().find(|(c, _)| *c == bytes[0]) {
                    return Some(*key);
                }
            }
        }
    }
    if let Some(rest) = value.strip_prefix('F') {
        if let Ok(function) = rest.parse::<i32>() {
            if (1..=24).contains(&function) {
                return Some(FUNCTION_KEYS[(function - 1) as usize]);
            }
        }
    }
    if let Some(rest) = value.strip_prefix("NUM") {
        if let [digit @ b'0'..=b'9'] = rest.as_bytes() {
            return Some(KEYPAD_DIGITS[usize::from(digit - b'0')]);
        }
    }
    NAMED_KEYS.iter().find(|(name, _)| *name == value).map(|(_, key)| *key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mouse_and_keyboard_chords() {
        assert_eq!(parse_chord("ALT+RMB"), vec![KeyCode::KEY_LEFTALT, KeyCode::BTN_RIGHT]);
        assert_eq!(parse_chord("ctrl + z"), vec![KeyCode::KEY_LEFTCTRL, KeyCode::KEY_Z]);
    }

    #[test]
    fn a_key_two_chords_share_goes_up_with_the_last_of_them() {
        let codes = |events: Vec<InputEvent>| -> Vec<(u16, i32)> { events.iter().map(|e| (e.code(), e.value())).collect() };
        let (alt, rmb, z) = (KeyCode::KEY_LEFTALT, KeyCode::BTN_RIGHT, KeyCode::KEY_Z);
        let mut down = KeysDown::default();
        // One button holds Alt+RMB, the other taps Alt+Z meanwhile.
        assert_eq!(codes(down.press(&[alt, rmb])), [(alt.code(), 1), (rmb.code(), 1)]);
        assert_eq!(codes(down.press(&[alt, z])), [(z.code(), 1)]);
        assert_eq!(codes(down.release(&[alt, z])), [(z.code(), 0)]);
        assert_eq!(codes(down.release(&[alt, rmb])), [(rmb.code(), 0), (alt.code(), 0)]);
        assert!(down.0.is_empty());
        // A release without a press lifts nothing.
        assert!(down.release(&[alt]).is_empty());
    }

    #[test]
    fn the_pointer_is_put_at_the_pen_each_time() {
        assert_eq!(axis_values((0.5, 0.25), (0, 0)), (32768, 16384));
        assert_eq!(axis_values((1.0, 1.0), (0, 0)), (65535, 65535));
        // The same place again: the kernel would drop the values it has already.
        assert_eq!(axis_values((0.5, 0.25), (32768, 16384)), (32769, 16384));
        assert_eq!(axis_values((0.5, 0.25), (32769, 16384)), (32768, 16384));
        assert!(is_mouse_button(KeyCode::BTN_RIGHT.code()) && !is_mouse_button(KeyCode::KEY_LEFTALT.code()));
    }

    #[test]
    fn every_parsable_key_is_declared_by_the_device() {
        let declared: Vec<KeyCode> = chord_keys().collect();
        let tokens = PUNCTUATION.iter().map(|(c, _)| (*c as char).to_string())
            .chain(NAMED_KEYS.iter().map(|(name, _)| (*name).to_string()))
            .chain(["A", "Z", "0", "9", "F1", "F24", "NUM0", "NUM9"].map(String::from));
        for token in tokens {
            let key = to_key_code(&token).expect("token parses");
            assert!(declared.contains(&key), "{token} is parsed but not declared by the virtual device");
        }
    }

    #[test]
    fn punctuation_keys_and_unknown_tokens() {
        assert_eq!(parse_chord("Ctrl+="), vec![KeyCode::KEY_LEFTCTRL, KeyCode::KEY_EQUAL]);
        assert_eq!(parse_chord("Ctrl+-"), vec![KeyCode::KEY_LEFTCTRL, KeyCode::KEY_MINUS]);
        assert_eq!(parse_chord("Win+;"), vec![KeyCode::KEY_LEFTMETA, KeyCode::KEY_SEMICOLON]);
        assert_eq!(parse_chord("Ctrl+Plus"), vec![KeyCode::KEY_LEFTCTRL, KeyCode::KEY_EQUAL]);
        // One unknown token rejects the whole chord instead of sending a lone modifier.
        assert_eq!(parse_chord("Ctrl+Hyper"), Vec::<KeyCode>::new());
        assert!(!chord_is_valid("Ctrl+Hyper"));
        assert!(!chord_is_valid(""));
        assert!(!chord_is_valid("Ctrl++") && !chord_is_valid("Win+"));
        assert!(chord_is_valid("Alt+RMB"));
    }

    /// An empty folder of this test's own.
    fn test_folder(test: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("sky-feather-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_relative_program_name_is_looked_up_in_the_home_folder_only() {
        let home = test_folder("relative-program");
        std::fs::write(home.join("tool"), "").unwrap();
        assert_eq!(program_file_in("tool", &home), Some(home.join("tool").canonicalize().unwrap()));
        // Cargo runs the tests in the crate's folder, which has this file.
        assert!(Path::new("Cargo.toml").is_file());
        assert_eq!(program_file_in("Cargo.toml", &home), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_absolute_program_path_is_found_wherever_home_is() {
        let folder = test_folder("absolute-program");
        let home = folder.join("home");
        let tool = folder.join("tool");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(&tool, "").unwrap();
        assert_eq!(program_file_in(tool.to_str().unwrap(), &home), Some(tool.canonicalize().unwrap()));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_started_program_stands_in_the_home_folder() {
        let folder = test_folder("stands-in-home");
        let file = folder.join("cwd");
        let expected = folder_to_stand_in(&app_paths::home()).canonicalize().unwrap();
        // From the expected folder the program would stand there without anyone putting it there.
        assert_ne!(std::env::current_dir().unwrap().canonicalize().unwrap(), expected);
        let mut command = Command::new("sh");
        command.args(["-c", "pwd -P > \"$1\"", "sh"]).arg(&file);
        run_program(command, "sh", |err| panic!("not started: {err}"), |_| {});
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{}\n", expected.display()));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_home_that_cannot_be_stood_in_gives_the_root_and_an_existing_one_itself() {
        let folder = test_folder("stand-in");
        std::fs::write(folder.join("file"), "").unwrap();
        assert_eq!(folder_to_stand_in(&folder), folder.as_path());
        for home in [folder.join("missing"), folder.join("file"), std::path::PathBuf::new()] {
            assert_eq!(folder_to_stand_in(&home), Path::new("/"), "{}", home.display());
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_scope_is_named_after_the_program_and_its_pid() {
        assert_eq!(scope_name("krita", 42), "app-skyfeather-krita-42.scope");
        assert_eq!(scope_name("My tool-2_v1.5 é@.sh", 7), "app-skyfeather-My_tool_2_v1.5___.sh-7.scope");
        assert_eq!(scope_name(&"a".repeat(300), 1), format!("app-skyfeather-{}-1.scope", "a".repeat(100)));
        assert_eq!(scope_name("", 3), "app-skyfeather-program-3.scope");
    }

    #[test]
    fn only_a_bad_end_of_a_program_is_logged_with_its_code_or_signal() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(exit_line("tool", ExitStatus::from_raw(0)), None);
        let code = exit_line("tool", ExitStatus::from_raw(3 << 8)).unwrap();
        assert!(code.starts_with("\"tool\" ended with ") && code.ends_with("exit status: 3"), "{code}");
        let signal = exit_line("tool", ExitStatus::from_raw(9)).unwrap();
        assert!(signal.contains("signal: 9"), "{signal}");
    }

    #[test]
    fn a_program_that_cannot_be_started_reaches_the_failure_handler() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let command = Command::new("/nonexistent/sky-feather-no-such-program");
        spawn_detached(command, "missing", move |err| sender.send(err.kind()).unwrap());
        assert_eq!(receiver.recv_timeout(Duration::from_secs(30)), Ok(io::ErrorKind::NotFound));
    }

    #[test]
    fn a_held_program_is_released_and_runs_to_its_end() {
        let folder = test_folder("runs-to-end");
        let file = folder.join("done");
        let mut command = Command::new("sh");
        command.args(["-c", "echo done > \"$1\"", "sh"]).arg(&file);
        // Passes with and without a user manager: the child is released either way.
        run_program(command, "sh", |err| panic!("not started: {err}"), |_| {});
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "done\n");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    #[ignore = "needs a systemd user manager"]
    fn a_started_program_is_in_a_scope_of_its_own() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut command = Command::new("sleep");
        command.arg("2");
        let program = std::thread::spawn(move || {
            run_program(command, "sleep", |err| panic!("not started: {err}"), |pid| sender.send(pid).unwrap());
        });
        let pid = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
        // The manager answers when the move is queued, not when it is done.
        std::thread::sleep(Duration::from_millis(500));
        let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
        assert!(cgroup.trim_end().ends_with(&format!("/app-skyfeather-sleep-{pid}.scope")), "{cgroup}");
        program.join().unwrap();
    }

    #[test]
    fn mouse_chords_and_the_right_click_press_a_mouse_button() {
        assert!(presses_mouse_button(ActionKind::RightClick, ""));
        assert!(presses_mouse_button(ActionKind::Keys, "ALT+RMB"));
        assert!(presses_mouse_button(ActionKind::Keys, "lmb"));
        assert!(!presses_mouse_button(ActionKind::Keys, "CTRL+Z"));
        assert!(!presses_mouse_button(ActionKind::ScreenClip, "RMB"));
        assert!(!presses_mouse_button(ActionKind::None, "RMB"));
    }
}
