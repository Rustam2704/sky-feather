//! Passive watch of mouse and touchpad button presses, used to dismiss the radial
//! menu on an outside click (the original's `WH_MOUSE_LL` hook).
//!
//! A Wayland client has no global input hook, so the pointing devices' evdev nodes
//! are read directly: read-only, never grabbed (the click still reaches the app that
//! was clicked), opened only while the menu is on screen. By the owner's decision
//! (17.12) only mouse and touchpad are watched, never a keyboard: a node with letter
//! keys is not even opened.

use std::fs::{self, OpenOptions};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use evdev::{AbsoluteAxisCode, AttributeSet, Device, EventType, InputEvent, KeyCode, RelativeAxisCode};
use sky_feather_base::health::{self, Problem};
use sky_feather_base::log;

use crate::action_executor::VIRTUAL_DEVICE_NAME;

/// libinput's tap timeout: a touch shorter than this is a tap.
const TAP_TIMEOUT: Duration = Duration::from_millis(180);

/// Key codes of the letter rows (`KEY_Q..KEY_P`, `KEY_A..KEY_L`, `KEY_Z..KEY_M`).
const LETTER_CODES: [std::ops::RangeInclusive<u16>; 3] = [16..=25, 30..=38, 44..=50];

/// What a device declares, reduced to what [`is_watched`] looks at.
pub struct Capabilities {
    pub name: String,
    pub keys: AttributeSet<KeyCode>,
    pub relative_axes: AttributeSet<RelativeAxisCode>,
    pub absolute_axes: AttributeSet<AbsoluteAxisCode>,
    /// `INPUT_PROP_DIRECT`: a touchscreen or a pen display, not a pointer.
    pub direct: bool,
}

/// `INPUT_PROP_DIRECT` is bit 1 of `device/properties`.
const PROP_DIRECT: u16 = 1;

/// The set bits of a sysfs capability map (`device/capabilities/*`, `device/properties`):
/// hex words separated by spaces, most significant word first, each word one kernel
/// `unsigned long`; bit `i` of the flattened map is code `i`. Unparsable words are skipped.
fn parse_bitmap(text: &str) -> Vec<u16> {
    const WORD_BITS: u32 = libc::c_ulong::BITS;
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut codes = Vec::new();
    for (index, word) in words.iter().rev().enumerate() {
        let Ok(value) = u64::from_str_radix(word, 16) else { continue };
        for bit in (0..WORD_BITS).filter(|bit| value >> bit & 1 == 1) {
            if let Ok(code) = u16::try_from(index as u32 * WORD_BITS + bit) {
                codes.push(code);
            }
        }
    }
    codes
}

impl Capabilities {
    /// Builds the capabilities from the texts of the sysfs files.
    pub fn from_sysfs_texts(name: &str, key: &str, rel: &str, abs: &str, properties: &str) -> Self {
        Self {
            name: name.trim().to_string(),
            keys: parse_bitmap(key).into_iter().map(KeyCode::new).collect(),
            relative_axes: parse_bitmap(rel).into_iter().map(RelativeAxisCode).collect(),
            absolute_axes: parse_bitmap(abs).into_iter().map(AbsoluteAxisCode).collect(),
            direct: parse_bitmap(properties).contains(&PROP_DIRECT),
        }
    }

    /// Reads `/sys/class/input/<event>/device/..` (world-readable, so nothing in
    /// `/dev/input` has to be opened to classify a node). `None` when the device has no
    /// name there.
    fn from_sysfs(event: &str) -> Option<Self> {
        let device = Path::new("/sys/class/input").join(event).join("device");
        let name = fs::read_to_string(device.join("name")).ok()?;
        let read = |file: &str| fs::read_to_string(device.join(file)).unwrap_or_default();
        Some(Self::from_sysfs_texts(
            &name,
            &read("capabilities/key"),
            &read("capabilities/rel"),
            &read("capabilities/abs"),
            &read("properties"),
        ))
    }
}

/// Whether a device is a mouse or a touchpad whose presses are watched.
/// Never a keyboard (any letter key), the pen, a touchscreen or our own virtual device.
pub fn is_watched(caps: &Capabilities) -> bool {
    if caps.name == VIRTUAL_DEVICE_NAME || caps.direct {
        return false;
    }
    if caps.keys.iter().any(|key| LETTER_CODES.iter().any(|range| range.contains(&key.code()))) {
        return false;
    }
    if caps.keys.contains(KeyCode::BTN_TOOL_PEN) {
        return false;
    }
    let mouse = caps.relative_axes.contains(RelativeAxisCode::REL_X)
        && caps.relative_axes.contains(RelativeAxisCode::REL_Y)
        && caps.keys.contains(KeyCode::BTN_LEFT);
    let touchpad = caps.keys.contains(KeyCode::BTN_TOUCH)
        && caps.keys.contains(KeyCode::BTN_TOOL_FINGER)
        && caps.absolute_axes.contains(AbsoluteAxisCode::ABS_X);
    mouse || touchpad
}

/// Opens every watched pointing device read-only and non-blocking. Nodes are classified
/// from sysfs first, so only the ones [`is_watched`] accepts are ever opened (a keyboard
/// node never is). A node that cannot be opened (no permission) is skipped silently; when
/// none at all could be opened one line is logged.
pub fn open_pointer_devices() -> Vec<Device> {
    let mut devices = Vec::new();
    let mut unreadable = 0;
    if let Ok(entries) = fs::read_dir("/sys/class/input") {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let event = file_name.to_string_lossy();
            if !event.starts_with("event") || !Capabilities::from_sysfs(&event).is_some_and(|c| is_watched(&c)) {
                continue;
            }
            match open_read_only(&Path::new("/dev/input").join(&*event)) {
                Some(device) => devices.push(device),
                None => unreadable += 1,
            }
        }
    }
    report_access(devices.len(), unreadable);
    devices
}

/// A problem only when pointing devices exist and none of them can be read (no access);
/// a machine with no mouse or touchpad has nothing to dismiss with. Logged once per change.
fn report_access(readable: usize, unreadable: usize) {
    if readable == 0 && unreadable > 0 {
        if !health::active().iter().any(|(problem, _)| *problem == Problem::OutsideClick) {
            log::write("RADIAL", "outside-click dismiss unavailable: no readable mouse or touchpad");
        }
        health::report(Problem::OutsideClick, "");
    } else {
        health::clear(Problem::OutsideClick);
    }
}

/// `Device::open` tries read-write first, so the node is opened here with read access
/// only and handed to evdev as a file descriptor.
fn open_read_only(path: &Path) -> Option<Device> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    Device::from_fd(OwnedFd::from(file)).ok()
}

/// Recognises "a press" in the event stream of one device.
#[derive(Default)]
pub struct PressDetector {
    /// When the finger touched the touchpad, while it is down.
    touch_down: Option<SystemTime>,
}

impl PressDetector {
    /// Feeds one event; `true` when it completes a press.
    pub fn feed(&mut self, event: &InputEvent) -> bool {
        event.event_type() == EventType::KEY && self.feed_key(event.code(), event.value(), event.timestamp())
    }

    /// A key-down of a mouse button is a press; a touchpad touch that ends within the
    /// tap timeout is a press, reported on the release. Auto-repeat (2) is ignored.
    fn feed_key(&mut self, code: u16, value: i32, at: SystemTime) -> bool {
        const BUTTONS: [KeyCode; 5] =
            [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE, KeyCode::BTN_SIDE, KeyCode::BTN_EXTRA];
        if BUTTONS.iter().any(|b| b.code() == code) {
            return value == 1;
        }
        if code != KeyCode::BTN_TOUCH.code() {
            return false;
        }
        match value {
            1 => {
                self.touch_down = Some(at);
                false
            }
            0 => self
                .touch_down
                .take()
                .and_then(|down| at.duration_since(down).ok())
                .is_some_and(|held| held < TAP_TIMEOUT),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[KeyCode]) -> AttributeSet<KeyCode> {
        list.iter().copied().collect()
    }

    fn caps(name: &str, k: &[KeyCode], rel: &[RelativeAxisCode], abs: &[AbsoluteAxisCode], direct: bool) -> Capabilities {
        Capabilities {
            name: name.to_string(),
            keys: keys(k),
            relative_axes: rel.iter().copied().collect(),
            absolute_axes: abs.iter().copied().collect(),
            direct,
        }
    }

    const REL_XY: [RelativeAxisCode; 2] = [RelativeAxisCode::REL_X, RelativeAxisCode::REL_Y];

    #[test]
    fn mouse_is_watched() {
        let c = caps("mouse", &[KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT], &REL_XY, &[], false);
        assert!(is_watched(&c));
    }

    #[test]
    fn touchpad_is_watched() {
        let c = caps(
            "touchpad",
            &[KeyCode::BTN_LEFT, KeyCode::BTN_TOUCH, KeyCode::BTN_TOOL_FINGER],
            &[],
            &[AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y],
            false,
        );
        assert!(is_watched(&c));
    }

    #[test]
    fn keyboard_is_not_watched() {
        let c = caps("kbd", &[KeyCode::KEY_A, KeyCode::KEY_Z, KeyCode::KEY_ESC], &[], &[], false);
        assert!(!is_watched(&c));
    }

    #[test]
    fn keyboard_with_a_mouse_is_not_watched() {
        let c = caps("combo", &[KeyCode::KEY_Q, KeyCode::KEY_M, KeyCode::BTN_LEFT], &REL_XY, &[], false);
        assert!(!is_watched(&c));
    }

    #[test]
    fn pen_is_not_watched() {
        let c = caps(
            "pen",
            &[KeyCode::BTN_TOOL_PEN, KeyCode::BTN_TOUCH, KeyCode::BTN_STYLUS],
            &[],
            &[AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y],
            false,
        );
        assert!(!is_watched(&c));
        // Even with the finger tool declared too.
        let c = caps(
            "pen+touch",
            &[KeyCode::BTN_TOOL_PEN, KeyCode::BTN_TOUCH, KeyCode::BTN_TOOL_FINGER],
            &[],
            &[AbsoluteAxisCode::ABS_X],
            false,
        );
        assert!(!is_watched(&c));
    }

    #[test]
    fn touchscreen_is_not_watched() {
        let c = caps(
            "touchscreen",
            &[KeyCode::BTN_TOUCH, KeyCode::BTN_TOOL_FINGER],
            &[],
            &[AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y],
            true,
        );
        assert!(!is_watched(&c));
    }

    #[test]
    fn own_virtual_device_is_not_watched() {
        let c = caps(VIRTUAL_DEVICE_NAME, &[KeyCode::BTN_LEFT], &REL_XY, &[], false);
        assert!(!is_watched(&c));
    }

    // Real-looking sysfs maps: 64-bit words, most significant word first.
    const MOUSE_KEYS: &str = "30000 0 0 0 0";
    const TOUCHPAD_KEYS: &str = "e520 10000 0 0 0 0";

    #[test]
    fn bitmap_words_are_read_most_significant_first() {
        let codes = parse_bitmap(TOUCHPAD_KEYS);
        for key in [KeyCode::BTN_LEFT, KeyCode::BTN_TOUCH, KeyCode::BTN_TOOL_FINGER] {
            assert!(codes.contains(&key.code()), "{key:?}");
        }
        assert!(!codes.contains(&KeyCode::BTN_RIGHT.code()));
        assert_eq!(parse_bitmap(MOUSE_KEYS), vec![0x110, 0x111]);
        assert_eq!(parse_bitmap("1943"), vec![0, 1, 6, 8, 11, 12]);
        assert_eq!(parse_bitmap("0 0\n"), Vec::<u16>::new());
        assert_eq!(parse_bitmap(""), Vec::<u16>::new());
    }

    #[test]
    fn sysfs_texts_classify_like_the_real_devices() {
        let mouse = Capabilities::from_sysfs_texts("Mouse\n", MOUSE_KEYS, "1943\n", "0\n", "0\n");
        assert!(is_watched(&mouse));
        let touchpad = Capabilities::from_sysfs_texts("Touchpad\n", TOUCHPAD_KEYS, "0\n", "3\n", "5\n");
        assert!(!touchpad.direct);
        assert!(is_watched(&touchpad));
        let screen = Capabilities::from_sysfs_texts("Screen\n", TOUCHPAD_KEYS, "0\n", "3\n", "2\n");
        assert!(screen.direct && !is_watched(&screen));
        // Letter keys (KEY_A = 30, KEY_Q = 16) in the lowest word, plus a mouse.
        let keyboard = Capabilities::from_sysfs_texts("Kbd\n", "30000 0 0 0 40000000", "1943\n", "0\n", "0\n");
        assert!(!is_watched(&keyboard));
    }

    fn at(ms: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(1_000 + ms)
    }

    const LEFT: u16 = 0x110;
    const TOUCH: u16 = 0x14a;

    #[test]
    fn button_down_is_a_press() {
        let mut d = PressDetector::default();
        for button in [0x110, 0x111, 0x112, 0x113, 0x114] {
            assert!(d.feed_key(button, 1, at(0)));
        }
    }

    #[test]
    fn button_release_alone_is_nothing() {
        let mut d = PressDetector::default();
        assert!(!d.feed_key(LEFT, 0, at(0)));
    }

    #[test]
    fn repeat_is_ignored() {
        let mut d = PressDetector::default();
        assert!(!d.feed_key(LEFT, 2, at(0)));
    }

    #[test]
    fn short_touch_is_a_tap() {
        let mut d = PressDetector::default();
        assert!(!d.feed_key(TOUCH, 1, at(0)));
        assert!(d.feed_key(TOUCH, 0, at(179)));
    }

    #[test]
    fn long_touch_is_nothing() {
        let mut d = PressDetector::default();
        assert!(!d.feed_key(TOUCH, 1, at(0)));
        assert!(!d.feed_key(TOUCH, 0, at(180)));
        // A release without a recorded touch is nothing either.
        assert!(!d.feed_key(TOUCH, 0, at(190)));
    }

    #[test]
    fn non_key_events_are_ignored() {
        let mut d = PressDetector::default();
        assert!(!d.feed(&InputEvent::new(EventType::RELATIVE.0, 0, 1)));
        assert!(d.feed(&InputEvent::new(EventType::KEY.0, LEFT, 1)));
    }
}
