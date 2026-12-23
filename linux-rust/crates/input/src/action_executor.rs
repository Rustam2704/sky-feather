//! Translation of `ActionExecutor.cs`.
//!
//! Windows `SendInput` becomes one uinput virtual device, created once (in
//! [`init`], also lazily on first use) and kept for the life of the process.

use crate::screenshot_service;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode};
use sky_feather_base::health::{self, Problem};
use sky_feather_base::{log, ActionKind};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

static DEVICE: Mutex<Option<VirtualInput>> = Mutex::new(None);

/// The virtual device and the keys that are down on it.
struct VirtualInput {
    device: VirtualDevice,
    down: KeysDown,
}

impl VirtualInput {
    fn press(&mut self, keys: &[KeyCode]) {
        let events = self.down.press(keys);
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
            *slot = Some(VirtualInput { device: created, down: KeysDown::default() });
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
    let mut axes = AttributeSet::<RelativeAxisCode>::new();
    axes.insert(RelativeAxisCode::REL_X);
    axes.insert(RelativeAxisCode::REL_Y);
    VirtualDevice::builder()?
        .name(VIRTUAL_DEVICE_NAME)
        .with_keys(&keys)?
        .with_relative_axes(&axes)?
        .build()
}

pub fn execute(kind: ActionKind, value: &str) {
    match kind {
        ActionKind::Keys => send_chord(value),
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
                if let Err(err) = spawn_detached(command) {
                    log::write_err("ACTION", &format!("Could not start {value}"), &err);
                }
            } else {
                // Never the screenshot instead: that is not what the button was given.
                log::write("ACTION", &format!("Not started, no such file: {value}"));
            }
        }
        ActionKind::RightClick => mouse_right_click(),
        _ => {}
    }
}

/// The file a program binding names, resolved; `None` when there is none.
pub fn program_file(value: &str) -> Option<std::path::PathBuf> {
    Path::new(value).canonicalize().ok().filter(|path| path.is_file())
}

/// Starts a program without waiting for it. The child is owned by a thread
/// that reaps it when it exits, so no zombie is left behind.
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

pub(crate) fn spawn_detached(mut command: Command) -> std::io::Result<()> {
    let mut child = command.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn key_event(key: KeyCode, down: bool) -> InputEvent {
    InputEvent::new(EventType::KEY.0, key.code(), i32::from(down))
}

/// Presses `keys` and releases them. The device stays locked across both, so no other
/// action's events can land between them (one `SendInput` call in the original), and the
/// release is written even when the press write failed.
fn press_and_release(keys: &[KeyCode]) {
    let mut slot = device();
    if !ensure_device(&mut slot) {
        return;
    }
    if let Some(input) = slot.as_mut() {
        input.press(keys);
        input.release(keys);
    }
}

fn send_chord(chord: &str) {
    let keys = parse_chord(chord);
    if !keys.is_empty() {
        press_and_release(&keys);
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

pub fn hold_chord(chord: &str) -> Option<HeldChord> {
    let keys = parse_chord(chord);
    if keys.is_empty() {
        return None;
    }
    let mut slot = device();
    if !ensure_device(&mut slot) {
        return None;
    }
    if let Some(input) = slot.as_mut() {
        input.press(&keys);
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

fn mouse_right_click() {
    press_and_release(&[KeyCode::BTN_RIGHT]);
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
}
