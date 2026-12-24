//! The pen pressure response curve. The owner of the curve is KWin: it applies
//! it to every tablet-tool axis event before the pressure reaches a client and
//! saves it itself (`TabletToolPressureCurve` in `kcminputrc`). This module only
//! reads and writes KWin's `pressureCurve` property of the pen's input device
//! (`org.kde.KWin.InputDevice`, the property Plasma's "Drawing Tablet" page edits),
//! so there is no second device, no grab and nothing to re-apply at login.
//!
//! The curve goes to the KWin tablet tool of every digitizer Sky Feather reads
//! (`pen_screen_mapper::active_pens`) and is read from the first of them.
//!
//! The device node (`eventN`) is not stable, so it is resolved on every call.

use crate::pen_screen_mapper;
use sky_feather_base::pens::tablet_instance::{instances, physical_device_of_event_node};
use sky_feather_base::pens::TabletId;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{OwnedValue, Value};
use zbus::MatchRule;

const SOURCE: &str = "PRESSURE";
const KWIN: &str = "org.kde.KWin";
const ROOT: &str = "/org/kde/KWin/InputDevice";
const DEVICE: &str = "org.kde.KWin.InputDevice";
const MANAGER: &str = "org.kde.KWin.InputDeviceManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const PROPERTY: &str = "pressureCurve";
/// Two curves closer than this in every coordinate are the same curve (KWin keeps six significant digits).
const SAME_CURVE_TOLERANCE: f64 = 1e-4;

/// The preset the app calls linear (the slider's middle step).
pub const LINEAR_PRESET: i32 = 3;

/// KWin's curve: a cubic Bezier from (0,0) to (1,1) with the two control points `p1` and `p2`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    pub p1: (f64, f64),
    pub p2: (f64, f64),
}

/// One source of truth for the presets: index = preset (0 = fast ... 3 = linear ... 6 = soft),
/// each a Bezier fitted to `y = x^gamma` with `Config::pressure_gamma` (max error 0.0004).
pub const PRESET_CURVES: [Curve; 7] = [
    Curve { p1: (0.223, 0.0), p2: (0.58, 0.074) },     // gamma 2.20
    Curve { p1: (0.031, 0.002), p2: (0.385, 0.015) },  // gamma 1.60
    Curve { p1: (0.015, 0.0), p2: (0.288, 0.112) },    // gamma 1.25
    Curve { p1: (0.0, 0.0), p2: (1.0, 1.0) },          // gamma 1.00, KWin's default
    Curve { p1: (0.0, 0.015), p2: (0.113, 0.29) },     // gamma 0.80
    Curve { p1: (0.002, 0.031), p2: (0.024, 0.375) },  // gamma 0.64
    Curve { p1: (0.0, 0.297), p2: (0.265, 0.633) },    // gamma 0.50
];

/// What a curve read from KWin means for the app's controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveKind {
    /// The straight line: the app's "Default".
    Linear,
    /// One of the six non-linear presets: "Custom" with that preset.
    Preset(i32),
    /// Anything else, e.g. drawn in System Settings.
    Other,
}

impl Curve {
    pub const LINEAR: Curve = PRESET_CURVES[LINEAR_PRESET as usize];

    /// The curve of a preset; an out-of-range preset counts as linear.
    pub fn of_preset(preset: i32) -> Curve {
        usize::try_from(preset).ok().and_then(|i| PRESET_CURVES.get(i)).copied().unwrap_or(Curve::LINEAR)
    }

    pub fn kind(&self) -> CurveKind {
        if self.same_as(&Curve::LINEAR) {
            return CurveKind::Linear;
        }
        PRESET_CURVES
            .iter()
            .position(|preset| self.same_as(preset))
            .and_then(|index| i32::try_from(index).ok())
            .map_or(CurveKind::Other, CurveKind::Preset)
    }

    fn same_as(&self, other: &Curve) -> bool {
        let close = |a: f64, b: f64| (a - b).abs() <= SAME_CURVE_TOLERANCE;
        close(self.p1.0, other.p1.0) && close(self.p1.1, other.p1.1) && close(self.p2.0, other.p2.0) && close(self.p2.1, other.p2.1)
    }

    /// Parses KWin's `"x1,y1;x2,y2;"`: at least two points, the first two are the control points.
    pub fn parse(text: &str) -> Result<Curve, PressureError> {
        let bad = || PressureError::BadCurve(text.to_owned());
        let mut points = Vec::with_capacity(2);
        for part in text.split(';').filter(|part| !part.trim().is_empty()) {
            let (x, y) = part.split_once(',').ok_or_else(bad)?;
            let coordinate = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(bad);
            points.push((coordinate(x)?, coordinate(y)?));
        }
        match points[..] {
            [p1, p2, ..] => Ok(Curve { p1, p2 }),
            _ => Err(bad()),
        }
    }

    /// KWin's text form, decimal point always `.`, at most four decimals (`0`, `1`, `0.223`).
    pub fn serialize(&self) -> String {
        let number = |v: f64| {
            let text = format!("{:.4}", v.clamp(0.0, 1.0));
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        };
        format!("{},{};{},{};", number(self.p1.0), number(self.p1.1), number(self.p2.0), number(self.p2.1))
    }
}

#[derive(Debug)]
pub enum PressureError {
    /// No session bus, KWin not on it, or a call failed.
    Bus(String),
    /// KWin lists no tablet tool that belongs to one of Sky Feather's bound pens.
    NoDevice,
    /// KWin sent a curve string that could not be parsed (or we tried to send one).
    BadCurve(String),
}

impl fmt::Display for PressureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PressureError::Bus(message) => write!(f, "KWin D-Bus: {message}"),
            PressureError::NoDevice => write!(f, "KWin has no tablet tool of a pen Sky Feather reads"),
            PressureError::BadCurve(text) => write!(f, "unreadable pressure curve {text:?}"),
        }
    }
}

impl std::error::Error for PressureError {}

/// What `choose_devices` needs to know about one KWin input device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    path: String,
    tablet_tool: bool,
    vendor: u32,
    product: u32,
    /// Which of identical tablet tools this is (see `TabletId::instance`); 0 for any other device.
    instance: u16,
}

/// The tablet tools of the digitizers in `pens`, in KWin's order. Empty when none of
/// them is known to KWin: another tablet is never chosen in their place.
fn choose_devices<'a>(candidates: &'a [Candidate], pens: &[TabletId]) -> Vec<&'a Candidate> {
    let tools = || candidates.iter().filter(|c| c.tablet_tool);
    let is_pen = |c: &Candidate| {
        pens.iter().any(|pen| {
            u32::try_from(pen.vendor_id).is_ok_and(|v| v == c.vendor)
                && u32::try_from(pen.product_id).is_ok_and(|p| p == c.product)
                && pen.instance == c.instance
        })
    };
    tools().filter(|c| is_pen(c)).collect()
}

/// Gives the identical tablet tools (same vendor:product) their instance by the path of the
/// physical device (`physical[i]` belongs to `candidates[i]`), the rule the hidraw side and
/// the output binding number them with. Only tablet tools count, as in the binding reader.
fn number_twins(candidates: &mut [Candidate], physical: &[Option<PathBuf>]) {
    let tools: Vec<usize> = (0..candidates.len()).filter(|&i| candidates[i].tablet_tool).collect();
    let keys: Vec<(i32, i32, Option<&Path>)> = tools
        .iter()
        .map(|&i| {
            let id = |v: u32| i32::try_from(v).unwrap_or(0);
            (id(candidates[i].vendor), id(candidates[i].product), physical.get(i).and_then(|p| p.as_deref()))
        })
        .collect();
    let numbered = instances(&keys);
    for (&i, instance) in tools.iter().zip(numbered) {
        candidates[i].instance = instance;
    }
}

fn bus<E: fmt::Display>(context: &str) -> impl FnOnce(E) -> PressureError + '_ {
    move |e| PressureError::Bus(format!("{context}: {e}"))
}

fn find_devices(connection: &Connection) -> Result<Vec<String>, PressureError> {
    let names: Vec<String> = connection
        .call_method(Some(KWIN), ROOT, Some(PROPERTIES), "Get", &(MANAGER, "devicesSysNames"))
        .and_then(|reply| reply.body().deserialize::<OwnedValue>())
        .map_err(bus("devicesSysNames"))
        .and_then(|value| Vec::<String>::try_from(value).map_err(bus("devicesSysNames")))?;
    let mut candidates = Vec::new();
    let mut physical = Vec::new();
    for name in names {
        let path = format!("{ROOT}/{name}");
        // A device removed between the list and this call is simply skipped.
        let Ok(properties) = connection
            .call_method(Some(KWIN), path.as_str(), Some(PROPERTIES), "GetAll", &(DEVICE,))
            .and_then(|reply| reply.body().deserialize::<HashMap<String, OwnedValue>>())
        else {
            continue;
        };
        let value = |key: &str| properties.get(key).and_then(|v| v.try_clone().ok());
        candidates.push(Candidate {
            tablet_tool: value("tabletTool").and_then(|v| bool::try_from(v).ok()).unwrap_or(false),
            vendor: value("vendor").and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
            product: value("product").and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
            instance: 0,
            path,
        });
        physical.push(physical_device_of_event_node(&name));
    }
    number_twins(&mut candidates, &physical);
    let paths: Vec<String> =
        choose_devices(&candidates, &pen_screen_mapper::active_pens()).into_iter().map(|c| c.path.clone()).collect();
    if paths.is_empty() {
        return Err(PressureError::NoDevice);
    }
    Ok(paths)
}

fn read_curve(connection: &Connection, path: &str) -> Result<Curve, PressureError> {
    let text: String = connection
        .call_method(Some(KWIN), path, Some(PROPERTIES), "Get", &(DEVICE, PROPERTY))
        .and_then(|reply| reply.body().deserialize::<OwnedValue>())
        .map_err(bus(PROPERTY))
        .and_then(|value| String::try_from(value).map_err(bus(PROPERTY)))?;
    Curve::parse(&text)
}

/// The curve KWin applies to the pen now, read from the first device. With several
/// devices the others are read too, and a disagreement is logged (nothing is written).
fn read() -> Result<Curve, PressureError> {
    let connection = Connection::session().map_err(bus("session bus"))?;
    let paths = find_devices(&connection)?;
    let curve = read_curve(&connection, &paths[0])?;
    if paths.len() > 1 {
        let mut curves = vec![(paths[0].as_str(), Ok(curve))];
        curves.extend(paths[1..].iter().map(|path| (path.as_str(), read_curve(&connection, path))));
        let differs = curves.iter().any(|(_, other)| other.as_ref().is_ok_and(|other| !other.same_as(&curve)));
        if differs {
            let list: Vec<String> = curves
                .iter()
                .map(|(path, answer)| match answer {
                    Ok(c) => format!("{path}={}", c.serialize()),
                    Err(err) => format!("{path}=<{err}>"),
                })
                .collect();
            sky_feather_base::log::write(SOURCE, &format!("tablet devices disagree: {}", list.join(", ")));
        }
    }
    Ok(curve)
}

/// Makes KWin apply `curve` to every pen device; KWin saves it to `kcminputrc` itself.
/// Every device is tried; the first error (if any) is returned after the rest were tried.
pub fn write(curve: &Curve) -> Result<(), PressureError> {
    let connection = Connection::session().map_err(bus("session bus"))?;
    let text = curve.serialize();
    let mut first_error = None;
    for path in find_devices(&connection)? {
        let written = connection
            .call_method(Some(KWIN), path.as_str(), Some(PROPERTIES), "Set", &(DEVICE, PROPERTY, Value::from(text.as_str())))
            .map(|_| ())
            .map_err(bus(PROPERTY));
        match written {
            Ok(()) => sky_feather_base::log::write(SOURCE, &format!("curve {text} written to {path}")),
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// True for the messages that mean "KWin's list of input devices may have changed":
/// `deviceAdded` / `deviceRemoved` of its device manager, and KWin (re)appearing on the bus.
fn devices_changed(interface: &str, member: &str, name_owner_change: impl FnOnce() -> Option<(String, String)>) -> bool {
    match (interface, member) {
        (MANAGER, "deviceAdded" | "deviceRemoved") => true,
        (BUS, "NameOwnerChanged") => name_owner_change().is_some_and(|(name, new_owner)| name == KWIN && !new_owner.is_empty()),
        _ => false,
    }
}

/// The two signal subscriptions: KWin's device manager (`devices_changed` picks the members),
/// and KWin's bus name changing owner.
fn match_rules() -> zbus::Result<[MatchRule<'static>; 2]> {
    let devices = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(KWIN)?
        .path(ROOT)?
        .interface(MANAGER)?
        .build();
    let owner = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(BUS)?
        .path(BUS_PATH)?
        .interface(BUS)?
        .member("NameOwnerChanged")?
        .arg(0, KWIN)?
        .build();
    Ok([devices, owner])
}

/// Calls `on_change` (on a background thread) whenever KWin adds or removes an input device,
/// or KWin itself restarts, so the pen KWin knows about is picked up the moment KWin knows it.
/// The signals are subscribed before this returns; the threads then live as long as the process.
pub fn watch_devices(on_change: impl Fn() + Send + 'static) -> Result<(), PressureError> {
    let connection = Connection::session().map_err(bus("session bus"))?;
    // The iterators are made here, not in the threads: a signal sent before a thread runs is
    // queued in its iterator, and without one it would be dropped.
    let [devices, owner] = match_rules().map_err(bus("match rule"))?;
    let device_signals = MessageIterator::for_match_rule(devices, &connection, Some(64)).map_err(bus("subscribe"))?;
    let owner_signals = MessageIterator::for_match_rule(owner, &connection, Some(8)).map_err(bus("subscribe"))?;
    let on_change = Arc::new(Mutex::new(on_change));
    for (name, signals) in [("kwin-devices", device_signals), ("kwin-owner", owner_signals)] {
        let on_change = Arc::clone(&on_change);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                for message in signals.flatten() {
                    let header = message.header();
                    let (Some(interface), Some(member)) = (header.interface(), header.member()) else { continue };
                    let owner_change =
                        || message.body().deserialize::<(String, String, String)>().ok().map(|(name, _, new)| (name, new));
                    if devices_changed(interface.as_str(), member.as_str(), owner_change) {
                        let on_change = on_change.lock().unwrap_or_else(PoisonError::into_inner);
                        on_change();
                    }
                }
                sky_feather_base::log::write(SOURCE, &format!("{name} watcher ended"));
            })
            .map_err(bus("watcher thread"))?;
    }
    Ok(())
}

/// What the Pressure controls show for the answer of KWin's `pressureCurve` read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Controls {
    /// The Default/Custom toggle can be used (KWin has a pen to write to).
    pub enabled: bool,
    /// The toggle's state: Custom.
    pub custom: bool,
    /// The slider position to show; `None` leaves the slider where it is.
    pub preset: Option<i32>,
}

impl Controls {
    /// KWin's curve is the truth: linear is Default, a preset is Custom with that preset, any
    /// other curve (drawn in System Settings) is Custom with the slider left alone. Without a
    /// readable curve the toggle is disabled.
    pub fn from_kwin(answer: &Result<Curve, PressureError>) -> Controls {
        match answer.as_ref().map(Curve::kind) {
            Ok(CurveKind::Linear) => Controls { enabled: true, custom: false, preset: None },
            Ok(CurveKind::Preset(preset)) => Controls { enabled: true, custom: true, preset: Some(preset) },
            Ok(CurveKind::Other) => Controls { enabled: true, custom: true, preset: None },
            Err(_) => Controls { enabled: false, custom: false, preset: None },
        }
    }
}

/// Receives the answer of a queued read.
type Answer = Box<dyn FnOnce(Result<Curve, PressureError>) + Send>;

enum Command {
    Write(Curve),
    Read(Answer),
}

/// Of a run of consecutive writes only the newest is kept. A read is a fence: the writes
/// before it stay before it and the writes behind it stay behind it.
fn newest_of_each_run(commands: impl Iterator<Item = Command>) -> Vec<Command> {
    let mut kept: Vec<Command> = Vec::new();
    for command in commands {
        match (kept.last_mut(), command) {
            (Some(Command::Write(last)), Command::Write(newer)) => *last = newer,
            (_, command) => kept.push(command),
        }
    }
    kept
}

/// The writer thread's loop, until the queue closes. A panic of `write` or `read` is that
/// command's error: it does not end the thread, and a read is answered all the same.
fn serve(
    pending: &Receiver<Command>,
    mut write: impl FnMut(Curve) -> Result<(), PressureError>,
    mut read: impl FnMut() -> Result<Curve, PressureError>,
    on_written: impl Fn(Result<(), &PressureError>),
) {
    let panicked = |what: &str| PressureError::Bus(format!("the pressure curve {what} panicked"));
    while let Ok(first) = pending.recv() {
        for command in newest_of_each_run(std::iter::once(first).chain(pending.try_iter())) {
            match command {
                Command::Write(curve) => {
                    let written = panic::catch_unwind(AssertUnwindSafe(|| write(curve)))
                        .unwrap_or_else(|_| Err(panicked("write")));
                    on_written(written.as_ref().map(|_| ()));
                }
                Command::Read(done) => {
                    let answer =
                        panic::catch_unwind(AssertUnwindSafe(&mut read)).unwrap_or_else(|_| Err(panicked("read")));
                    if panic::catch_unwind(AssertUnwindSafe(move || done(answer))).is_err() {
                        sky_feather_base::log::write(SOURCE, "the receiver of a pressure curve read panicked");
                    }
                }
            }
        }
    }
}

/// Writes and reads curves one after another on its own thread, so a slider drag cannot reorder
/// them, a read never answers with a curve older than a write queued before it, and the UI thread
/// never waits for the bus. Of a burst of writes only the newest is written.
/// The outcome of each write is handed to `on_written` (called on the writer thread); a failure is logged too.
pub struct CurveWriter {
    queue: Sender<Command>,
}

impl CurveWriter {
    pub fn start(on_written: impl Fn(Result<(), &PressureError>) + Send + 'static) -> CurveWriter {
        let (queue, pending) = mpsc::channel::<Command>();
        let spawned = std::thread::Builder::new().name("pressure-curve".into()).spawn(move || {
            serve(&pending, |curve| write(&curve), read, |written| {
                if let Err(err) = written {
                    sky_feather_base::log::write_err(SOURCE, "Writing the pressure curve failed", err);
                }
                on_written(written);
            });
        });
        if let Err(err) = spawned {
            sky_feather_base::log::write_err(SOURCE, "Writer thread did not start", &err);
        }
        CurveWriter { queue }
    }

    pub fn set(&self, curve: Curve) {
        // The only failure is a writer thread that never started, already logged.
        let _ = self.queue.send(Command::Write(curve));
    }

    /// Reads KWin's curve after every write queued so far. `done` is called exactly once, on
    /// the writer thread; on the caller's if there is no writer thread, with an error.
    pub fn read(&self, done: impl FnOnce(Result<Curve, PressureError>) + Send + 'static) {
        if let Err(mpsc::SendError(Command::Read(done))) = self.queue.send(Command::Read(Box::new(done))) {
            done(Err(PressureError::Bus("the pressure curve thread is not running".into())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cubic Bezier from (0,0) to (1,1); returns the y at the given x by bisection on t.
    fn bezier_y(curve: &Curve, x: f64) -> f64 {
        let at = |t: f64, a: f64, b: f64| {
            let u = 1.0 - t;
            3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
        };
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            if at(mid, curve.p1.0, curve.p2.0) < x { lo = mid } else { hi = mid }
        }
        at((lo + hi) / 2.0, curve.p1.1, curve.p2.1)
    }

    #[test]
    fn presets_follow_the_gamma_of_the_config() {
        for (preset, curve) in PRESET_CURVES.iter().enumerate() {
            let gamma = sky_feather_base::Config::pressure_gamma(i32::try_from(preset).unwrap_or(-1));
            let worst = (0..=200)
                .map(|i| {
                    let x = f64::from(i) / 200.0;
                    (bezier_y(curve, x) - x.powf(gamma)).abs()
                })
                .fold(0.0, f64::max);
            assert!(worst < 0.002, "preset {preset} deviates by {worst}");
        }
    }

    /// What the writer thread does with `commands` queued before it looks, in order.
    /// `R` asks for a read; the read answers with the preset written last.
    fn served(commands: &[Option<i32>]) -> Vec<String> {
        const R: Option<i32> = None;
        let (queue, pending) = mpsc::channel();
        let calls = Arc::new(Mutex::new(Vec::new()));
        for &command in commands {
            let calls = Arc::clone(&calls);
            let command = match command {
                R => Command::Read(Box::new(move |answer: Result<Curve, PressureError>| {
                    calls.lock().unwrap().push(format!("answer {:?}", answer.map(|c| c.kind()).ok()));
                })),
                Some(preset) => Command::Write(Curve::of_preset(preset)),
            };
            queue.send(command).unwrap();
        }
        drop(queue);
        let kwin = std::cell::Cell::new(Curve::LINEAR);
        serve(
            &pending,
            |curve| {
                kwin.set(curve);
                calls.lock().unwrap().push(format!("write {:?}", curve.kind()));
                Ok(())
            },
            || Ok(kwin.get()),
            |_| {},
        );
        let calls = calls.lock().unwrap().clone();
        calls
    }

    #[test]
    fn a_read_sees_the_newest_write_queued_before_it() {
        assert_eq!(served(&[Some(1), Some(2), None]), ["write Preset(2)", "answer Some(Preset(2))"]);
    }

    #[test]
    fn a_write_queued_behind_a_read_is_not_pulled_in_front_of_it() {
        assert_eq!(served(&[None, Some(1)]), ["answer Some(Linear)", "write Preset(1)"]);
        assert_eq!(
            served(&[Some(1), None, Some(2)]),
            ["write Preset(1)", "answer Some(Preset(1))", "write Preset(2)"]
        );
    }

    #[test]
    fn a_panic_answers_the_read_with_an_error_and_the_thread_goes_on() {
        let (queue, pending) = mpsc::channel();
        let (answers, received) = mpsc::channel();
        for _ in 0..2 {
            let answers = answers.clone();
            queue.send(Command::Read(Box::new(move |answer| answers.send(answer).unwrap()))).unwrap();
        }
        drop(queue);
        let mut reads = 0;
        serve(
            &pending,
            |_| Ok(()),
            || {
                reads += 1;
                assert!(reads > 1, "the first read panics");
                Ok(Curve::LINEAR)
            },
            |_| {},
        );
        assert!(matches!(received.try_recv(), Ok(Err(PressureError::Bus(_)))));
        assert!(matches!(received.try_recv(), Ok(Ok(curve)) if curve == Curve::LINEAR));
    }

    #[test]
    fn a_failed_write_and_the_good_one_after_it_are_told_in_that_order() {
        let (queue, pending) = mpsc::channel();
        queue.send(Command::Write(Curve::of_preset(1))).unwrap();
        // A fence, so both writes are made.
        queue.send(Command::Read(Box::new(|_| {}))).unwrap();
        queue.send(Command::Write(Curve::of_preset(2))).unwrap();
        drop(queue);
        let mut writes = 0;
        let told = std::cell::RefCell::new(Vec::new());
        serve(
            &pending,
            |_| {
                writes += 1;
                if writes == 1 { Err(PressureError::NoDevice) } else { Ok(()) }
            },
            || Ok(Curve::LINEAR),
            |written| told.borrow_mut().push(written.is_ok()),
        );
        assert_eq!(told.into_inner(), [false, true]);
    }

    #[test]
    fn a_read_without_a_writer_thread_answers_with_an_error() {
        let (queue, pending) = mpsc::channel();
        drop(pending);
        let (answers, received) = mpsc::channel();
        CurveWriter { queue }.read(move |answer| answers.send(answer).unwrap());
        assert!(matches!(received.try_recv(), Ok(Err(PressureError::Bus(_)))));
    }

    #[test]
    fn serializes_like_kwin() {
        assert_eq!(Curve::LINEAR.serialize(), "0,0;1,1;");
        assert_eq!(PRESET_CURVES[0].serialize(), "0.223,0;0.58,0.074;");
        assert_eq!(PRESET_CURVES[6].serialize(), "0,0.297;0.265,0.633;");
    }

    #[test]
    fn parses_what_it_serializes() {
        for curve in PRESET_CURVES {
            assert_eq!(Curve::parse(&curve.serialize()).ok(), Some(curve));
        }
    }

    #[test]
    fn parse_accepts_kwin_forms_and_rejects_junk() {
        assert_eq!(Curve::parse("0.25,0.5;0.75,0.5").ok(), Some(Curve { p1: (0.25, 0.5), p2: (0.75, 0.5) }));
        assert_eq!(Curve::parse("0,0;1,1;1,1;").ok(), Some(Curve::LINEAR));
        assert!(Curve::parse("").is_err());
        assert!(Curve::parse("0,0;").is_err());
        assert!(Curve::parse("0,0;abc,1;").is_err());
        assert!(Curve::parse("0,0;1;").is_err());
        assert!(Curve::parse("0,0;inf,1;").is_err());
    }

    #[test]
    fn serialize_clamps_and_trims() {
        let curve = Curve { p1: (-0.5, 0.123_456), p2: (1.7, 0.5) };
        assert_eq!(curve.serialize(), "0,0.1235;1,0.5;");
    }

    #[test]
    fn kind_tells_linear_presets_and_other() {
        assert_eq!(Curve::LINEAR.kind(), CurveKind::Linear);
        for preset in [0, 1, 2, 4, 5, 6] {
            assert_eq!(Curve::of_preset(preset).kind(), CurveKind::Preset(preset));
        }
        assert_eq!(Curve { p1: (0.3, 0.1), p2: (0.7, 0.9) }.kind(), CurveKind::Other);
        assert_eq!(Curve::of_preset(9), Curve::LINEAR);
        assert_eq!(Curve::of_preset(-1), Curve::LINEAR);
    }

    fn tool(path: &str, tablet_tool: bool, vendor: u32, product: u32) -> Candidate {
        Candidate { path: path.into(), tablet_tool, vendor, product, instance: 0 }
    }

    fn paths(chosen: Vec<&Candidate>) -> Vec<&str> {
        chosen.into_iter().map(|c| c.path.as_str()).collect()
    }

    const MAIN: TabletId = TabletId::new(0x04F3, 0x4063);
    const LOWER: TabletId = TabletId::new(0x04F3, 0x4068);

    #[test]
    fn devices_of_two_bound_pens_both_chosen_in_kwin_order() {
        let all = [
            tool("/lower", true, 0x04F3, 0x4068),
            tool("/other", true, 0x04F3, 0x422B),
            tool("/main", true, 0x04F3, 0x4063),
        ];
        assert_eq!(paths(choose_devices(&all, &[MAIN, LOWER])), vec!["/lower", "/main"]);
        assert_eq!(paths(choose_devices(&all, &[MAIN])), vec!["/main"]);
    }

    #[test]
    fn a_tablet_that_is_none_of_the_bound_pens_is_never_chosen() {
        let all = [tool("/a", false, 0x04F3, 0x422B), tool("/b", true, 1, 2), tool("/c", true, 0x04F3, 0x422B)];
        // No bound pens: nothing, whatever tablets KWin has.
        assert!(choose_devices(&all, &[]).is_empty());
        // Bound pens unknown to KWin: nothing, not the first tool and not a preferred model.
        assert!(choose_devices(&all, &[MAIN, LOWER]).is_empty());
        assert!(choose_devices(&all[..2], &[MAIN]).is_empty());
        assert!(choose_devices(&[], &[MAIN]).is_empty());
    }

    #[test]
    fn identical_tablet_tools_are_told_apart_by_the_physical_device() {
        let mut all = [
            tool("/b", true, 0x04F3, 0x4063),
            tool("/a", true, 0x04F3, 0x4063),
            tool("/touch", false, 0x04F3, 0x4063),
            tool("/lower", true, 0x04F3, 0x4068),
        ];
        let physical = [
            Some(PathBuf::from("/sys/devices/b/i2c-ELAN9008:00")),
            Some(PathBuf::from("/sys/devices/a/i2c-ELAN9008:00")),
            Some(PathBuf::from("/sys/devices/c/i2c-ELAN9008:00")),
            Some(PathBuf::from("/sys/devices/d/i2c-ELAN9009:00")),
        ];
        number_twins(&mut all, &physical);
        assert_eq!(all.iter().map(|c| c.instance).collect::<Vec<_>>(), vec![1, 0, 0, 0]);
        let second = TabletId { instance: 1, ..MAIN };
        assert_eq!(paths(choose_devices(&all, &[second])), vec!["/b"]);
        assert_eq!(paths(choose_devices(&all, &[MAIN])), vec!["/a"]);
        assert_eq!(paths(choose_devices(&all, &[MAIN, second, LOWER])), vec!["/b", "/a", "/lower"]);
    }

    #[test]
    fn non_tablet_devices_are_never_chosen() {
        let all = [tool("/kbd", false, 0x04F3, 0x4063), tool("/touch", false, 0x04F3, 0x4068)];
        assert!(choose_devices(&all, &[MAIN]).is_empty());
        assert!(choose_devices(&all, &[]).is_empty());
        let mixed = [tool("/kbd", false, 0x04F3, 0x4063), tool("/pen", true, 0x04F3, 0x4063)];
        assert_eq!(paths(choose_devices(&mixed, &[MAIN])), vec!["/pen"]);
    }

    #[test]
    fn controls_follow_kwin() {
        let on = |custom, preset| Controls { enabled: true, custom, preset };
        assert_eq!(Controls::from_kwin(&Ok(Curve::LINEAR)), on(false, None));
        assert_eq!(Controls::from_kwin(&Ok(Curve::of_preset(5))), on(true, Some(5)));
        assert_eq!(Controls::from_kwin(&Ok(Curve { p1: (0.3, 0.1), p2: (0.7, 0.9) })), on(true, None));
        let off = Controls { enabled: false, custom: false, preset: None };
        assert_eq!(Controls::from_kwin(&Err(PressureError::NoDevice)), off);
        assert_eq!(Controls::from_kwin(&Err(PressureError::Bus("x".into()))), off);
    }

    #[test]
    fn only_device_changes_and_kwin_appearing_count() {
        let none = || None;
        assert!(devices_changed(MANAGER, "deviceAdded", none));
        assert!(devices_changed(MANAGER, "deviceRemoved", none));
        assert!(!devices_changed(MANAGER, "other", none));
        let owner = |name: &'static str, new: &'static str| move || Some((name.to_owned(), new.to_owned()));
        assert!(devices_changed(BUS, "NameOwnerChanged", owner(KWIN, ":1.42")));
        assert!(!devices_changed(BUS, "NameOwnerChanged", owner(KWIN, "")));
        assert!(!devices_changed(BUS, "NameOwnerChanged", owner("org.other", ":1.1")));
        assert!(!devices_changed(BUS, "NameOwnerChanged", none));
    }

    /// Live: installs the watcher and waits 5 s; no device is touched. `cargo test -p sky-feather-input -- --ignored --nocapture live_watch`
    #[test]
    #[ignore = "talks to the real KWin"]
    fn live_watch() {
        watch_devices(|| println!("KWIN_DEVICES_CHANGED")).expect("match rules accepted");
        println!("KWIN_WATCH_INSTALLED");
        std::thread::sleep(std::time::Duration::from_secs(5));
    }

    /// Live: prints the curve KWin applies. `cargo test -p sky-feather-input -- --ignored --nocapture live_read`
    #[test]
    #[ignore = "talks to the real KWin"]
    fn live_read() {
        println!("KWIN_CURVE={}", read().map(|c| c.serialize()).unwrap_or_else(|e| e.to_string()));
    }

    /// Live: writes the curve of `SF_PRESSURE_CURVE` through `write` and reads it back.
    #[test]
    #[ignore = "changes the real pen curve of KWin"]
    fn live_write() {
        let text = std::env::var("SF_PRESSURE_CURVE").expect("set SF_PRESSURE_CURVE");
        let curve = Curve::parse(&text).expect("parse");
        write(&curve).expect("write");
        let back = read().expect("read back");
        println!("KWIN_CURVE_AFTER={}", back.serialize());
        assert_eq!(back, curve);
    }
}

#[cfg(test)]
mod curve_random {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545F4914F6CDD1D)
        }
    }

    #[test]
    fn parse_never_panics_and_answers_finite_points() {
        let mut rng = Rng(31);
        let atoms = ["0", "1", ".", ",", ";", " ", "-", "e", "9999999999", "inf", "NaN", "é", "0.5", "+", "\n", "1e400"];
        for case in 0..100_000 {
            let mut text: String = if rng.next().is_multiple_of(2) { "0.223,0;0.58,0.074;".into() } else { String::new() };
            for _ in 0..rng.next() % 12 {
                let at = rng.next() as usize % (text.chars().count() + 1);
                let byte = text.char_indices().nth(at).map_or(text.len(), |c| c.0);
                if rng.next().is_multiple_of(4) && byte < text.len() {
                    text.remove(byte);
                } else {
                    text.insert_str(byte, atoms[rng.next() as usize % atoms.len()]);
                }
            }
            if let Ok(c) = Curve::parse(&text) {
                assert!([c.p1.0, c.p1.1, c.p2.0, c.p2.1].iter().all(|v| v.is_finite()), "seed 31 case {case}: {text:?}");
                assert!(Curve::parse(&c.serialize()).is_ok(), "seed 31 case {case}: {text:?}");
            }
        }
    }

    #[test]
    fn valid_curves_survive_the_text_and_presets_are_monotonic() {
        let mut rng = Rng(32);
        let unit = |rng: &mut Rng| (rng.next() % 10_000_001) as f64 / 1e7;
        for case in 0..100_000 {
            let c = Curve { p1: (unit(&mut rng), unit(&mut rng)), p2: (unit(&mut rng), unit(&mut rng)) };
            let back = Curve::parse(&c.serialize()).unwrap();
            assert!(c.same_as(&back), "seed 32 case {case}: {c:?} {back:?}");
        }
        for preset in 0..7 {
            let c = Curve::of_preset(preset);
            let back = Curve::parse(&c.serialize());
            let want = Controls::from_kwin(&Ok(c));
            assert_eq!(Controls::from_kwin(&back), want, "preset {preset}");
            assert_eq!(want.preset, (preset != LINEAR_PRESET).then_some(preset));
            // KWin keeps six significant digits
            let six = format!("{:.6},{:.6};{:.6},{:.6};", c.p1.0, c.p1.1, c.p2.0, c.p2.1);
            assert_eq!(Controls::from_kwin(&Curve::parse(&six)), want);
            let at = |t: f64, a: f64, b: f64| 3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t;
            let mut last = (0.0, 0.0);
            for i in 1..=10_000 {
                let t = i as f64 / 10_000.0;
                let now = (at(t, c.p1.0, c.p2.0), at(t, c.p1.1, c.p2.1));
                assert!(now.0 >= last.0 && now.1 >= last.1, "preset {preset} t {t}");
                last = now;
            }
        }
    }
}
