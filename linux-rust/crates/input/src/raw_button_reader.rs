//! Translation of `RawButtonReader.cs`.
//!
//! Reads the pen's digitizer reports and turns them into position, tip,
//! side-button and live-data events. This is the single input path for the
//! whole app; nothing else opens the HID device directly.
//!
//! The Windows Raw Input path becomes Linux hidraw: `/dev/hidrawN` delivers the
//! same raw input reports (byte 0 = report id), one report per `read()`. One
//! physical pen may be seen by several digitizers (one per screen). Each one is
//! supplied through [`RawButtonReader::configure`] as a [`PenInputBinding`]
//! (its hidraw nodes and the [`PenReportLayout`] to parse them by) and gets its
//! own decode state and its own screen mapping; reports are parsed at the
//! offsets and masks the layout describes.

use crate::pen_screen_mapper;
use sky_feather_base::health::{self, Problem};
use sky_feather_base::localization::t;
use sky_feather_base::pens::{PenInputBinding, PenReportLayout, TabletId};
use sky_feather_base::{log, Point};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// One decoded digitizer sample: position in the panel's raw units, raw
/// pressure and the layout's full-scale pressure. Used for the live readout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenData {
    pub x: i32,
    pub y: i32,
    pub pressure: i32,
    pub max_pressure: i32,
}

/// The events of the original, called on the reader threads.
pub struct Handlers {
    /// Pen tip left the screen (commit on release), at the latest pen point.
    pub pen_tapped: Box<dyn Fn(Point) + Send + Sync>,
    /// The pen began (true) or stopped touching the screen. True comes before a button change
    /// of the same report, false after the tap that the lift makes.
    pub pen_contact_changed: Box<dyn Fn(bool) + Send + Sync>,
    /// Pen moved while hovering.
    pub pen_moved: Box<dyn Fn(Point) + Send + Sync>,
    pub pen_data_changed: Box<dyn Fn(PenData) + Send + Sync>,
    /// The pen came into range of a digitizer that did not see it. Called once per digitizer
    /// and approach, on the reader thread: it must not block.
    pub pen_entered_range: Box<dyn Fn() + Send + Sync>,
    /// The pen is in range of no digitizer any more. Used to dismiss the radial
    /// menu.
    pub pen_left_range: Box<dyn Fn() + Send + Sync>,
    pub side_button_changed: Box<dyn Fn(i32, bool, Point) + Send + Sync>,
    pub status_changed: Box<dyn Fn(String) + Send + Sync>,
}

/// What one report produced; collected under the state lock and dispatched
/// after it is released.
#[derive(Clone)]
enum Event {
    PenMoved(Point),
    PenData(PenData),
    InRange(TabletId, bool),
    SideButton(i32, bool, Point),
    PenTapped(Point),
    Contact(TabletId, bool),
}

/// The decode state of one digitizer.
struct DigitizerState {
    id: TabletId,
    layout: PenReportLayout,
    button0: bool,
    button1: bool,
    tip: bool,
    moved_x: i32,
    moved_y: i32,
    /// The pen's latest position, mapped to the desktop. It is taken from the
    /// raw report, not from the OS pointer events, because the menu must open at
    /// the pen even while the pen hovers over another application. `None` while
    /// the output this digitizer is bound to is not present.
    last_pen_point: Option<Point>,
}

impl DigitizerState {
    /// A fresh state: nothing pressed, nothing seen.
    fn new(id: TabletId, layout: PenReportLayout) -> Self {
        Self {
            id,
            layout,
            button0: false,
            button1: false,
            tip: false,
            moved_x: i32::MIN,
            moved_y: i32::MIN,
            last_pen_point: None,
        }
    }

    /// Releases whatever this digitizer holds: buttons up, tip up, out of range.
    fn release(&mut self, events: &mut Vec<Event>) {
        self.release_buttons(events);
        self.release_tip(events);
        self.moved_x = i32::MIN;
        self.moved_y = i32::MIN;
        events.push(Event::InRange(self.id, false));
    }

    /// The pen touches no more; this is no tap.
    fn release_tip(&mut self, events: &mut Vec<Event>) {
        if self.tip {
            self.tip = false;
            events.push(Event::Contact(self.id, false));
        }
    }

    fn release_buttons(&mut self, events: &mut Vec<Event>) {
        let point = self.last_pen_point.unwrap_or_default();
        if self.button0 {
            self.button0 = false;
            events.push(Event::SideButton(0, false, point));
        }
        if self.button1 {
            self.button1 = false;
            events.push(Event::SideButton(1, false, point));
        }
    }

    /// False when `map` ignored the point (the digitizer's input is ignored); a
    /// (0, 0) report carries no position and leaves the state as it is.
    fn update_pen_point(&mut self, x: i32, y: i32, map: &dyn Fn(i32, i32) -> Option<Point>, events: &mut Vec<Event>) -> bool {
        if x == 0 && y == 0 {
            return true;
        }
        let Some(point) = map(x, y) else {
            // The mapper ignores this digitizer's input (e.g. its output is not present).
            self.last_pen_point = None;
            return false;
        };
        self.last_pen_point = Some(point);
        // Only report meaningful movement, so the radial highlight updates
        // smoothly without flooding the UI thread on every jittery report.
        if (point.x as i64 - self.moved_x as i64).abs() >= 2
            || (point.y as i64 - self.moved_y as i64).abs() >= 2
        {
            self.moved_x = point.x;
            self.moved_y = point.y;
            events.push(Event::PenMoved(point));
        }
        true
    }

    fn update_tip(&mut self, down: bool, events: &mut Vec<Event>) {
        if down == self.tip {
            return;
        }
        self.tip = down;
        // Commit on release, not on press. If we acted on tip-down and closed the
        // overlay, the pen was still physically touching: the following contact
        // reports then landed on the window underneath and it began a drag-drop
        // (the blue move/copy cursor). Holding the commit until tip-up keeps the
        // whole press over our overlay, so nothing leaks to the app below.
        if down {
            events.push(Event::Contact(self.id, true));
        } else {
            if let Some(point) = self.last_pen_point {
                events.push(Event::PenTapped(point));
            }
            events.push(Event::Contact(self.id, false));
        }
    }

    fn update_buttons(&mut self, button0: bool, button1: bool, events: &mut Vec<Event>) {
        if button0 != self.button0 {
            self.button0 = button0;
            if button0 {
                if let Some(point) = self.last_pen_point {
                    events.push(Event::SideButton(0, true, point));
                }
            } else {
                events.push(Event::SideButton(0, false, self.last_pen_point.unwrap_or_default()));
            }
        }
        if button1 != self.button1 {
            self.button1 = button1;
            if button1 {
                if let Some(point) = self.last_pen_point {
                    events.push(Event::SideButton(1, true, point));
                }
            } else {
                events.push(Event::SideButton(1, false, self.last_pen_point.unwrap_or_default()));
            }
        }
    }

    /// Decodes one report (the loop body of the original's WndProc). `map` turns a
    /// raw coordinate into a desktop point, `None` when the input is to be ignored.
    fn process_report(&mut self, report: &[u8], map: &dyn Fn(i32, i32) -> Option<Point>, events: &mut Vec<Event>) {
        let layout = self.layout;
        // Layout offsets count from the report id byte (Raw Input's framing). hidraw
        // delivers that byte only for devices that number their reports; a layout with
        // report id 0 describes an unnumbered device, whose data starts at byte 0.
        let id_bytes = usize::from(layout.report_id != 0);
        if id_bytes == 1 && report.first() != Some(&layout.report_id) {
            return;
        }
        let byte = |offset: usize| (offset + id_bytes).checked_sub(1).and_then(|index| report.get(index)).copied();
        let Some(bits) = byte(layout.status_byte_offset) else { return };
        let word = |offset: usize| i32::from(byte(offset).unwrap_or(0)) | i32::from(byte(offset + 1).unwrap_or(0)) << 8;
        if byte(layout.y_offset + 1).is_some() {
            let x = word(layout.x_offset);
            let y = word(layout.y_offset);
            let pressure = match layout.pressure_offset {
                Some(offset) if byte(offset + 1).is_some() => word(offset),
                _ => 0,
            };
            if self.update_pen_point(x, y, map, events) {
                events.push(Event::PenData(PenData {
                    x,
                    y,
                    pressure,
                    max_pressure: layout.max_pressure,
                }));
                events.push(Event::InRange(self.id, bits & layout.in_range_mask != 0));
            } else {
                // An ignored digitizer does not hold the pen in range and shows no live data.
                events.push(Event::InRange(self.id, false));
            }
        }
        // A touch that begins in the report that changes a button is there before the button.
        let tip = bits & (layout.tip_mask | layout.eraser_mask) != 0;
        if tip {
            self.update_tip(true, events);
        }
        self.update_buttons(bits & layout.button0_mask != 0, bits & layout.button1_mask != 0, events);
        if !tip {
            self.update_tip(false, events);
        }
    }
}

fn lock(state: &Mutex<DigitizerState>) -> MutexGuard<'_, DigitizerState> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Updates the set of digitizers that see the pen; true when it goes from
/// non-empty to empty (the pen left range of every digitizer).
fn range_left(set: &mut HashSet<TabletId>, id: TabletId, on: bool) -> bool {
    if on {
        set.insert(id);
        false
    } else {
        set.remove(&id) && set.is_empty()
    }
}

/// Every reading node's state: its digitizer's keyword and whether it could be opened.
type NodeStatus = HashMap<PathBuf, (String, bool)>;

/// The keywords of the digitizers with a node that could not be read, sorted and
/// without repeats; `None` when every node reads or none is known.
fn failed_keywords(status: &NodeStatus) -> Option<Result<(), Vec<String>>> {
    if status.is_empty() {
        return None;
    }
    let mut failed: Vec<String> =
        status.values().filter(|(_, ok)| !ok).map(|(keyword, _)| keyword.clone()).collect();
    failed.sort();
    failed.dedup();
    Some(if failed.is_empty() { Ok(()) } else { Err(failed) })
}

/// Decides, when one pen is seen by several digitizers, whose input counts. Set only on machines with 2+ digitizers.
pub trait DigitizerArbiter: Send {
    /// One report of `id` was decoded; `in_range` is its in-range state if the report carried one.
    /// Returns whether this report's presses, taps, moves and live data pass.
    fn admit(&mut self, id: TabletId, in_range: Option<bool>) -> bool;
    /// `id` stopped (removed, died or reconfigured): it no longer owns anything.
    fn forget(&mut self, id: TabletId);
}

/// Drops what a rejected report would tap, move or show; range changes pass. The buttons are
/// [`Shared::merge_buttons`]' business.
fn filter_rejected(events: &mut Vec<Event>) {
    events.retain(|event| {
        !matches!(event, Event::PenMoved(_) | Event::PenData(_) | Event::PenTapped(_))
    });
}

#[derive(Default)]
struct Buttons {
    /// What each digitizer reports as down, whether or not it owns the pen.
    reported: HashSet<(TabletId, i32)>,
    /// The buttons whose press was passed on and whose release was not yet.
    down: HashSet<i32>,
}

struct Shared {
    handlers: Handlers,
    /// The digitizers that currently see the pen.
    in_range: Mutex<HashSet<TabletId>>,
    /// The digitizers the pen touches.
    touching: Mutex<HashSet<TabletId>>,
    /// The side buttons of the one pen (see `merge_buttons`).
    buttons: Mutex<Buttons>,
    /// Per hidraw node: the digitizer's keyword and whether the node reads.
    status: Mutex<NodeStatus>,
    /// Set only when several digitizers see the pen; `None` passes every event.
    arbiter: Mutex<Option<Box<dyn DigitizerArbiter>>>,
}

impl Shared {
    /// Records the state of one node (`None` removes it) and, when that changed
    /// anything, reports the status of all of them.
    fn set_node_status(&self, node: &Path, keyword: &str, ok: Option<bool>) {
        self.update_status(|status| match ok {
            Some(ok) => status.insert(node.to_path_buf(), (keyword.to_owned(), ok)) != Some((keyword.to_owned(), ok)),
            None => status.remove(node).is_some(),
        });
    }

    /// Forgets the status of every node that is not in `wanted` (its digitizer is gone).
    fn prune_status(&self, wanted: &HashSet<PathBuf>) {
        self.update_status(|status| {
            let before = status.len();
            status.retain(|node, _| wanted.contains(node));
            status.len() != before
        });
    }

    /// Applies `change` (true when it changed anything) and then reports the aggregate: a
    /// lasting failure goes to the problem registry, naming the pens that do not read, and
    /// is cleared when every known node reads (or none is known); the one-off "raw input OK"
    /// message goes to the status line.
    fn update_status(&self, change: impl FnOnce(&mut NodeStatus) -> bool) {
        // The registry is told while the status lock is still held: two threads that change
        // the status cannot publish their aggregates out of order. The registry's listener only
        // posts to the UI thread and never takes this lock.
        let all_read = {
            let mut status = self.status.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if !change(&mut status) {
                return;
            }
            match failed_keywords(&status) {
                None => {
                    health::clear(Problem::PenReader);
                    false
                }
                Some(Ok(())) => {
                    health::clear(Problem::PenReader);
                    true
                }
                Some(Err(failed)) => {
                    health::report(Problem::PenReader, failed.join(", "));
                    false
                }
            }
        };
        if all_read {
            (self.handlers.status_changed)(t("ButtonsRawInput"));
        }
    }

    /// Lets the arbiter, if one is set, drop the events of a report of `id` it rejects.
    fn arbitrate(&self, id: TabletId, events: &mut Vec<Event>) {
        let mut arbiter = self.arbiter.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(arbiter) = arbiter.as_mut() else {
            self.merge_buttons(id, true, events);
            return;
        };
        let in_range = events.iter().rev().find_map(|event| match event {
            Event::InRange(event_id, on) if *event_id == id => Some(*on),
            _ => None,
        });
        let admitted = arbiter.admit(id, in_range);
        self.merge_buttons(id, admitted, events);
        if !admitted {
            filter_rejected(events);
        }
    }

    /// Makes one button of what several digitizers report: near the hinge both see the same pen.
    /// It goes down with the first press that is `admitted` and up when no digitizer reports it
    /// down any more, so a hold goes on while the pen crosses from one screen to the other,
    /// whichever of them reported the press first.
    fn merge_buttons(&self, id: TabletId, admitted: bool, events: &mut Vec<Event>) {
        let mut buttons = self.buttons.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Buttons { reported, down } = &mut *buttons;
        events.retain(|event| match event {
            Event::SideButton(button, true, _) => {
                reported.insert((id, *button));
                admitted && down.insert(*button)
            }
            Event::SideButton(button, false, _) => {
                reported.remove(&(id, *button));
                !reported.iter().any(|(_, held)| held == button) && down.remove(button)
            }
            _ => true,
        });
    }

    /// What a digitizer that stops, dies or wakes from suspend still held.
    fn deliver_release(&self, id: TabletId, events: &mut Vec<Event>) {
        self.merge_buttons(id, false, events);
        self.dispatch(events);
    }

    /// Tells the arbiter, if one is set, that `id` stopped.
    fn forget(&self, id: TabletId) {
        self.forget_all(&[id]);
    }

    /// Tells the arbiter, if one is set, that every digitizer of `ids` stopped reporting.
    fn forget_all(&self, ids: &[TabletId]) {
        if let Some(arbiter) = self.arbiter.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_mut() {
            for &id in ids {
                arbiter.forget(id);
            }
        }
    }

    /// No digitizer sees the pen any more (the machine woke from suspend: a digitizer that went
    /// quiet in range never reports out of range). Clears the set and, if the pen was in range,
    /// reports that it left, so what the pen opened (the radial menu) closes.
    fn reset_range(&self) {
        let was_in_range = {
            let mut set = self.in_range.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let was = !set.is_empty();
            set.clear();
            was
        };
        if was_in_range {
            (self.handlers.pen_left_range)();
        }
    }

    fn dispatch(&self, events: &mut Vec<Event>) {
        let handlers = &self.handlers;
        for event in events.drain(..) {
            match event {
                Event::PenMoved(point) => (handlers.pen_moved)(point),
                Event::PenData(data) => (handlers.pen_data_changed)(data),
                Event::InRange(id, on) => {
                    let (entered, left) = {
                        let mut set = self.in_range.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        (on && !set.contains(&id), range_left(&mut set, id, on))
                    };
                    if entered {
                        (handlers.pen_entered_range)();
                    }
                    if left {
                        (handlers.pen_left_range)();
                    }
                }
                Event::SideButton(index, down, point) => (handlers.side_button_changed)(index, down, point),
                Event::PenTapped(point) => (handlers.pen_tapped)(point),
                Event::Contact(id, on) => {
                    let changed = {
                        let mut set = self.touching.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        let before = set.is_empty();
                        if on { set.insert(id) } else { set.remove(&id) };
                        set.is_empty() != before
                    };
                    if changed {
                        (handlers.pen_contact_changed)(on);
                    }
                }
            }
        }
    }
}

/// The running reader threads of one digitizer, one per node. Dropping the write end of
/// the stop pipe wakes every thread's `poll`; the threads are then joined. A node whose
/// thread ended on its own (it could not be opened, or its device hung up) is started again
/// in place by [`Digitizer::revive`], without touching the other nodes.
struct Digitizer {
    binding: PenInputBinding,
    state: Arc<Mutex<DigitizerState>>,
    stop: Option<PipeWriter>,
    /// The read end of the stop pipe, cloned for every thread that is (re)started.
    stop_reader: PipeReader,
    readers: Vec<(PathBuf, JoinHandle<()>)>,
}

/// Whether a node's reader thread has to be started: none runs and the node exists (a
/// node that is gone is removed by udev's event, not read).
fn needs_reader(running: bool, node_exists: bool) -> bool {
    !running && node_exists
}

/// What a reader that ended on its own leaves in the node status: a node that still exists
/// cannot be read (reported, and started again on the next event); one that is gone is removed.
fn status_after_exit(node_exists: bool) -> Option<bool> {
    node_exists.then_some(false)
}

impl Digitizer {
    /// Starts one reader thread per node of `binding`, on a fresh state.
    fn start(shared: &Arc<Shared>, binding: PenInputBinding) -> Option<Self> {
        let (stop_reader, stop_writer) = match std::io::pipe() {
            Ok(pair) => pair,
            Err(err) => {
                log::write_err("RAW-PEN", "Could not create the stop pipe", &err);
                for node in &binding.nodes {
                    shared.set_node_status(node, &binding.device_keyword, Some(false));
                }
                return None;
            }
        };
        let state = Arc::new(Mutex::new(DigitizerState::new(binding.id, binding.layout)));
        let mut digitizer = Self { binding, state, stop: Some(stop_writer), stop_reader, readers: Vec::new() };
        digitizer.revive(shared);
        if digitizer.readers.is_empty() {
            log::write("RAW-PEN", &format!("no hidraw node of {} could be read", digitizer.binding.device_keyword));
            return None;
        }
        Some(digitizer)
    }

    /// Starts the reader of every node that has none running. A node that failed to open is
    /// tried again; the readers that run are left alone.
    fn revive(&mut self, shared: &Arc<Shared>) {
        for node in self.binding.nodes.clone() {
            let position = self.readers.iter().position(|(path, _)| *path == node);
            let running = position.is_some_and(|i| !self.readers[i].1.is_finished());
            if !needs_reader(running, node.exists()) {
                continue;
            }
            let stop = match self.stop_reader.try_clone() {
                Ok(stop) => stop,
                Err(err) => {
                    log::write_err("RAW-PEN", "Could not clone the stop pipe", &err);
                    continue;
                }
            };
            if let Some(i) = position {
                let _ = self.readers.remove(i).1.join();
            }
            let (shared, state) = (Arc::clone(shared), Arc::clone(&self.state));
            let keyword = self.binding.device_keyword.clone();
            let path = node.clone();
            let thread = std::thread::spawn(move || read_node(&shared, &state, &path, &keyword, stop));
            self.readers.push((node, thread));
        }
    }

    /// Stops the threads, then releases what this digitizer held.
    fn stop(mut self, shared: &Shared) {
        drop(self.stop.take());
        for (_, thread) in self.readers.drain(..) {
            let _ = thread.join();
        }
        // A node that could not be opened keeps its failed entry until its digitizer stops.
        for node in &self.binding.nodes {
            shared.set_node_status(node, &self.binding.device_keyword, None);
        }
        let mut events = Vec::new();
        lock(&self.state).release(&mut events);
        shared.deliver_release(self.binding.id, &mut events);
        shared.forget(self.binding.id);
    }
}

/// Which running digitizers to stop (indexes into `current`) and which wanted
/// bindings to start (indexes into `wanted`). A running digitizer is kept whenever its
/// binding is wanted unchanged: whether its readers run is [`Digitizer::revive`]'s business,
/// so one node that cannot be read never tears down a healthy one.
fn reconcile(current: &[&PenInputBinding], wanted: &[PenInputBinding]) -> (Vec<usize>, Vec<usize>) {
    let stop = (0..current.len()).filter(|&i| !wanted.contains(current[i])).collect();
    let start = (0..wanted.len()).filter(|&j| !current.iter().any(|&binding| *binding == wanted[j])).collect();
    (stop, start)
}

/// The running digitizers and the state they share; also reached by the resume watcher.
struct Inner {
    shared: Arc<Shared>,
    running: Mutex<Vec<Digitizer>>,
}

impl Inner {
    /// The machine woke from suspend. No digitizer owns the pen or sees it any more (one that
    /// went quiet without an out-of-range report would keep both for good), a button let go while
    /// the machine slept is up (no report says so, and its key would stay down), and a reader
    /// whose device hung up or errored while its node stayed starts again.
    fn resumed(&self) {
        self.shared.reset_range();
        let mut running = self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let ids: Vec<TabletId> = running.iter().map(|digitizer| digitizer.binding.id).collect();
        self.shared.forget_all(&ids);
        for digitizer in running.iter_mut() {
            let mut events = Vec::new();
            {
                let mut state = lock(&digitizer.state);
                state.release_buttons(&mut events);
                state.release_tip(&mut events);
            }
            self.shared.deliver_release(digitizer.binding.id, &mut events);
            digitizer.revive(&self.shared);
        }
    }
}

pub struct RawButtonReader {
    inner: Arc<Inner>,
}

impl RawButtonReader {
    pub fn new(handlers: Handlers) -> Self {
        let inner = Arc::new(Inner {
            shared: Arc::new(Shared {
                handlers,
                in_range: Mutex::new(HashSet::new()),
                touching: Mutex::new(HashSet::new()),
                buttons: Mutex::default(),
                status: Mutex::new(HashMap::new()),
                arbiter: Mutex::new(None),
            }),
            running: Mutex::new(Vec::new()),
        });
        let weak = Arc::downgrade(&inner);
        let watching = crate::resume_watch::watch(move || {
            if let Some(inner) = weak.upgrade() {
                inner.resumed();
            }
        });
        if let Err(err) = watching {
            log::write("RAW-PEN", &format!("resume from suspend is not watched ({err}); readers restart on the next device event"));
        }
        Self { inner }
    }

    /// Sets (or with `None` removes) the arbiter that decides which digitizer's
    /// input counts when several see the pen. Without one every event passes.
    pub fn set_arbiter(&self, arbiter: Option<Box<dyn DigitizerArbiter>>) {
        *self.inner.shared.arbiter.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = arbiter;
    }

    /// Binds the reader to the given digitizers. A digitizer whose binding is unchanged
    /// keeps running (a hot-plug of some other HID device must not lose the state of a pen
    /// that is touching the screen); only its nodes that are not being read are started
    /// again. A removed or changed one is stopped and released; a new one starts on a fresh
    /// state. An empty list stops everything. Safe to call at any time (e.g. on hotplug).
    pub fn configure(&self, bindings: Vec<PenInputBinding>) {
        let shared = &self.inner.shared;
        let mut running = self.inner.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (stop, start) = {
            let current: Vec<&PenInputBinding> = running.iter().map(|digitizer| &digitizer.binding).collect();
            reconcile(&current, &bindings)
        };
        for index in stop.into_iter().rev() {
            running.remove(index).stop(shared);
        }
        for digitizer in running.iter_mut() {
            digitizer.revive(shared);
        }
        let wanted: HashSet<PathBuf> = bindings.iter().flat_map(|binding| binding.nodes.iter().cloned()).collect();
        for (index, binding) in bindings.into_iter().enumerate() {
            if start.contains(&index) {
                if let Some(digitizer) = Digitizer::start(shared, binding) {
                    running.push(digitizer);
                }
            }
        }
        shared.prune_status(&wanted);
    }
}

impl Drop for RawButtonReader {
    fn drop(&mut self) {
        let mut running = self.inner.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for digitizer in running.drain(..) {
            digitizer.stop(&self.inner.shared);
        }
    }
}

/// Result of [`poll_with_stop`].
pub(crate) struct PollResult {
    /// The stop pipe was closed or written to.
    pub stopped: bool,
    /// `revents` of the watched descriptor.
    pub revents: i16,
}

/// Blocks (no timeout) until `fd` has an event or the stop pipe fires.
pub(crate) fn poll_with_stop(fd: RawFd, stop: RawFd) -> io::Result<PollResult> {
    let mut fds = [
        libc::pollfd { fd, events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: stop, events: libc::POLLIN, revents: 0 },
    ];
    loop {
        // SAFETY: `fds` is a valid array of two initialised `pollfd`s that
        // outlives the call; the length passed matches the array.
        let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if result >= 0 {
            return Ok(PollResult { stopped: fds[1].revents != 0, revents: fds[0].revents });
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// One reader thread: opens the node read-only and feeds every report to its
/// digitizer's state machine until stopped or the device goes away.
fn read_node(shared: &Shared, state: &Mutex<DigitizerState>, node: &Path, keyword: &str, stop: PipeReader) {
    let mut file = match File::open(node) {
        Ok(file) => file,
        Err(err) => {
            log::write("RAW-PEN", &format!("Could not open hidraw node {}: {err}", node.display()));
            shared.set_node_status(node, keyword, Some(false));
            return;
        }
    };
    log::write("RAW-PEN", &format!("Reading hidraw node {} ({keyword})", node.display()));
    shared.set_node_status(node, keyword, Some(true));

    let mut buffer = [0u8; 4096];
    let mut events = Vec::new();
    loop {
        let polled = match poll_with_stop(file.as_raw_fd(), stop.as_raw_fd()) {
            Ok(polled) => polled,
            Err(err) => {
                log::write_err("RAW-PEN", &format!("poll failed on {}", node.display()), &err);
                break;
            }
        };
        if polled.stopped {
            shared.set_node_status(node, keyword, None);
            return;
        }
        if polled.revents & libc::POLLIN == 0 {
            // POLLERR / POLLHUP / POLLNVAL without data: the device is gone.
            log::write("RAW-PEN", &format!("hidraw node {} hung up; reader stopped", node.display()));
            break;
        }
        match file.read(&mut buffer) {
            Ok(0) => {
                log::write("RAW-PEN", &format!("hidraw node {} closed; reader stopped", node.display()));
                break;
            }
            Ok(length) => {
                // One read() returns exactly one report.
                let id = {
                    let mut state = lock(state);
                    let (id, layout) = (state.id, state.layout);
                    let map = |x: i32, y: i32| pen_screen_mapper::map(id, x, y, layout.max_x, layout.max_y);
                    state.process_report(&buffer[..length], &map, &mut events);
                    id
                };
                shared.arbitrate(id, &mut events);
                shared.dispatch(&mut events);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => {
                log::write_err("RAW-PEN", &format!("read failed on {}", node.display()), &err);
                break;
            }
        }
    }
    shared.set_node_status(node, keyword, status_after_exit(node.exists()));
    let id = {
        let mut state = lock(state);
        state.release(&mut events);
        state.id
    };
    shared.deliver_release(id, &mut events);
    shared.forget(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_feather_base::pens::{PenCapabilities, PenProfileSource};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const A: TabletId = TabletId::new(0x04F3, 0x4063);
    const B: TabletId = TabletId::new(0x04F3, 0x4068);

    fn layout(max_y: f64) -> PenReportLayout {
        PenReportLayout {
            report_id: 7,
            status_byte_offset: 1,
            button0_mask: 0x02,
            button1_mask: 0x04,
            tip_mask: 0x01,
            eraser_mask: 0x10,
            x_offset: 2,
            y_offset: 4,
            max_x: 20000.0,
            max_y,
            pressure_offset: None,
            max_pressure: 0,
            in_range_mask: 0x20,
        }
    }

    fn binding(product_id: i32, node: &str, max_y: f64) -> PenInputBinding {
        PenInputBinding {
            device_keyword: format!("kw{product_id}"),
            id: TabletId::new(0x04F3, product_id),
            capabilities: PenCapabilities::new("pen", 2, 0, 0, 0, PenProfileSource::Builtin),
            layout: layout(max_y),
            nodes: vec![PathBuf::from(node)],
        }
    }

    #[test]
    fn reconcile_keeps_unchanged_digitizers_whatever_their_readers_do() {
        let live = binding(1, "/dev/hidraw0", 100.0);
        let dead = binding(2, "/dev/hidraw1", 100.0);
        let changed_old = binding(3, "/dev/hidraw2", 100.0);
        let changed_new = binding(3, "/dev/hidraw2", 200.0);
        let removed = binding(4, "/dev/hidraw3", 100.0);
        let added = binding(5, "/dev/hidraw4", 100.0);
        let current = [&live, &dead, &changed_old, &removed];
        let wanted = vec![live.clone(), dead.clone(), changed_new, added];
        let (stop, start) = reconcile(&current, &wanted);
        // Only the changed and the removed one are stopped; a digitizer is never stopped for its readers' state.
        assert_eq!(stop, vec![2, 3]);
        assert_eq!(start, vec![2, 3]);
        let (stop, start) = reconcile(&current, &[]);
        assert_eq!(stop, vec![0, 1, 2, 3]);
        assert!(start.is_empty());
    }

    fn report(bits: u8) -> [u8; 6] {
        [7, bits, 100, 0, 100, 0]
    }

    fn run(map: &dyn Fn(i32, i32) -> Option<Point>) -> Vec<Event> {
        let mut state = DigitizerState::new(B, layout(6144.0));
        let mut events = Vec::new();
        // In range with the tip down, then the tip up with the lower button down.
        state.process_report(&report(0x21), map, &mut events);
        state.process_report(&report(0x22), map, &mut events);
        events
    }

    #[test]
    fn disabled_output_suppresses_press_tap_and_move() {
        let events = run(&|_, _| None);
        assert!(!events.iter().any(|e| matches!(e, Event::SideButton(_, true, _))));
        assert!(!events.iter().any(|e| matches!(e, Event::PenTapped(_))));
        assert!(!events.iter().any(|e| matches!(e, Event::PenMoved(_))));

        let events = run(&|x, y| Some(Point::new(x, y)));
        assert!(events.iter().any(|e| matches!(e, Event::SideButton(0, true, _))));
        assert!(events.iter().any(|e| matches!(e, Event::PenTapped(_))));
        assert!(events.iter().any(|e| matches!(e, Event::PenMoved(_))));
    }

    #[test]
    fn ignored_digitizer_is_out_of_range_without_live_data() {
        // Both reports have the in-range bit set.
        let events = run(&|_, _| None);
        assert!(!events.iter().any(|e| matches!(e, Event::PenData(_))));
        assert!(!events.iter().any(|e| matches!(e, Event::InRange(_, true))));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::InRange(id, false) if *id == B)).count(), 2);

        let events = run(&|x, y| Some(Point::new(x, y)));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::PenData(_))).count(), 2);
        assert!(events.iter().any(|e| matches!(e, Event::InRange(id, true) if *id == B)));
        assert!(!events.iter().any(|e| matches!(e, Event::InRange(_, false))));
    }

    #[test]
    fn a_reader_is_started_only_for_an_existing_node_without_a_running_reader() {
        assert!(needs_reader(false, true));
        // Running: left alone, so a healthy node of the digitizer keeps reading.
        assert!(!needs_reader(true, true));
        // Gone: udev's event removes the digitizer; nothing to open.
        assert!(!needs_reader(false, false));
    }

    #[test]
    fn a_reader_that_ended_with_its_node_still_there_is_a_failure() {
        assert_eq!(status_after_exit(true), Some(false));
        assert_eq!(status_after_exit(false), None);
    }

    struct Forgets(Arc<Mutex<Vec<TabletId>>>);

    impl DigitizerArbiter for Forgets {
        fn admit(&mut self, _id: TabletId, _in_range: Option<bool>) -> bool {
            true
        }
        fn forget(&mut self, id: TabletId) {
            self.0.lock().unwrap().push(id);
        }
    }

    fn shared(statuses: Arc<Mutex<Vec<String>>>) -> Shared {
        Shared {
            handlers: Handlers {
                pen_tapped: Box::new(|_| {}),
                pen_contact_changed: Box::new(|_| {}),
                pen_moved: Box::new(|_| {}),
                pen_data_changed: Box::new(|_| {}),
                pen_entered_range: Box::new(|| {}),
                pen_left_range: Box::new(|| {}),
                side_button_changed: Box::new(|_, _, _| {}),
                status_changed: Box::new(move |text| statuses.lock().unwrap().push(text)),
            },
            in_range: Mutex::new(HashSet::new()),
            touching: Mutex::new(HashSet::new()),
            buttons: Mutex::default(),
            status: Mutex::new(HashMap::new()),
            arbiter: Mutex::new(None),
        }
    }

    #[test]
    fn resume_clears_the_in_range_set_and_reports_the_pen_gone_once() {
        let left = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&left);
        let mut shared = shared(Arc::default());
        shared.handlers.pen_left_range = Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        // Nothing in range: nothing to report.
        shared.reset_range();
        assert_eq!(left.load(Ordering::SeqCst), 0);
        // Two digitizers that saw the pen when the machine went to sleep: one report, set empty.
        {
            let mut set = shared.in_range.lock().unwrap();
            set.insert(A);
            set.insert(B);
        }
        shared.reset_range();
        assert_eq!(left.load(Ordering::SeqCst), 1);
        assert!(shared.in_range.lock().unwrap().is_empty());
        shared.reset_range();
        assert_eq!(left.load(Ordering::SeqCst), 1);
        // A digitizer that reports the pen after waking starts from an empty set, so leaving closes again.
        let mut events = vec![Event::InRange(A, true), Event::InRange(A, false)];
        shared.dispatch(&mut events);
        assert_eq!(left.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn each_digitizer_reports_entering_range_on_its_own_rising_edge() {
        let entered = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&entered);
        let mut shared = shared(Arc::default());
        shared.handlers.pen_entered_range = Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let after = |events: &[Event]| {
            shared.dispatch(&mut events.to_vec());
            entered.load(Ordering::SeqCst)
        };
        // A digitizer that never saw the pen reports out of range: nothing.
        assert_eq!(after(&[Event::InRange(A, false)]), 0);
        // Rising edge: once; further reports in range: nothing.
        assert_eq!(after(&[Event::InRange(A, true)]), 1);
        assert_eq!(after(&[Event::InRange(A, true), Event::InRange(A, true)]), 1);
        // The other digitizer while the first still holds the pen: its own edge.
        assert_eq!(after(&[Event::InRange(B, true)]), 2);
        assert_eq!(after(&[Event::InRange(B, true), Event::InRange(A, true)]), 2);
        // Leaving asks for nothing; returning asks again.
        assert_eq!(after(&[Event::InRange(A, false)]), 2);
        assert_eq!(after(&[Event::InRange(A, true)]), 3);
    }

    #[test]
    fn a_pen_that_hovers_through_a_resume_still_closes_the_menu_when_it_leaves() {
        let left = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&left);
        let mut shared = shared(Arc::default());
        shared.handlers.pen_left_range = Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let map = |x: i32, y: i32| Some(Point::new(x, y));
        // One digitizer with the real decode state; every report is fed the way a reader does.
        let mut state = DigitizerState::new(A, layout(6144.0));
        let mut feed = |bits: u8| {
            let mut events = Vec::new();
            state.process_report(&report(bits), &map, &mut events);
            shared.dispatch(&mut events);
        };
        feed(0x20); // hovering in range
        assert!(shared.in_range.lock().unwrap().contains(&A));
        shared.reset_range(); // the machine resumed; the pen still hovers
        assert_eq!(left.load(Ordering::SeqCst), 1);
        feed(0x22); // the side button goes down: the report announces the pen in range again
        assert!(shared.in_range.lock().unwrap().contains(&A));
        feed(0x00); // the pen leaves
        assert_eq!(left.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_button_held_into_suspend_is_released_on_resume() {
        let buttons = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&buttons);
        let mut shared = shared(Arc::default());
        shared.handlers.side_button_changed = Box::new(move |button, down, _| seen.lock().unwrap().push((button, down)));
        let (stop_reader, stop_writer) = std::io::pipe().unwrap();
        // No node: nothing reports after the resume, like a pen lifted away while the machine slept.
        let digitizer = Digitizer {
            binding: PenInputBinding { nodes: Vec::new(), ..binding(0x4063, "/dev/hidraw0", 6144.0) },
            state: Arc::new(Mutex::new(DigitizerState::new(A, layout(6144.0)))),
            stop: Some(stop_writer),
            stop_reader,
            readers: Vec::new(),
        };
        let state = Arc::clone(&digitizer.state);
        let inner = Inner { shared: Arc::new(shared), running: Mutex::new(vec![digitizer]) };
        let map = |x: i32, y: i32| Some(Point::new(x, y));
        let feed = |bits: u8| {
            let mut events = Vec::new();
            lock(&state).process_report(&report(bits), &map, &mut events);
            inner.shared.arbitrate(A, &mut events);
            inner.shared.dispatch(&mut events);
        };
        feed(0x22); // hovering, the first side button goes down
        inner.resumed();
        assert_eq!(*buttons.lock().unwrap(), vec![(0, true), (0, false)]);
        // Nothing is held any more: a second resume has nothing to release.
        inner.resumed();
        assert_eq!(buttons.lock().unwrap().len(), 2);
        // A button that is still down in the next report is a new press.
        feed(0x22);
        assert_eq!(*buttons.lock().unwrap(), vec![(0, true), (0, false), (0, true)]);
    }

    #[test]
    fn contact_encloses_the_buttons_and_the_tap_of_a_touch() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut shared = shared(Arc::default());
        let (contact, button, tap) = (Arc::clone(&calls), Arc::clone(&calls), Arc::clone(&calls));
        shared.handlers.pen_contact_changed = Box::new(move |on| contact.lock().unwrap().push(if on { "touch" } else { "lift" }));
        shared.handlers.side_button_changed = Box::new(move |_, down, _| button.lock().unwrap().push(if down { "down" } else { "up" }));
        shared.handlers.pen_tapped = Box::new(move |_| tap.lock().unwrap().push("tap"));
        let map = |x: i32, y: i32| Some(Point::new(x, y));
        let mut state = DigitizerState::new(A, layout(6144.0));
        let mut feed = |bits: u8| {
            let mut events = Vec::new();
            state.process_report(&report(bits), &map, &mut events);
            shared.dispatch(&mut events);
            std::mem::take(&mut *calls.lock().unwrap())
        };
        assert_eq!(feed(0x21), ["touch"]);
        assert_eq!(feed(0x25), ["down"]);
        assert_eq!(feed(0x21), ["up"]);
        assert_eq!(feed(0x20), ["tap", "lift"]);
        // Both change in one report.
        assert_eq!(feed(0x25), ["touch", "down"]);
        assert_eq!(feed(0x20), ["up", "tap", "lift"]);
    }

    #[test]
    fn an_eraser_touch_is_a_touch() {
        // The lower button of the ELAN pens: Invert (0x08) above the screen, Eraser (0x10) on it.
        let layout = PenReportLayout { button0_mask: 0x18, button1_mask: 0x04, tip_mask: 0x02, in_range_mask: 0x01, ..layout(6144.0) };
        let mut state = DigitizerState::new(A, layout);
        let mut feed = |bits: u8| -> Vec<&'static str> {
            let mut events = Vec::new();
            state.process_report(&report(bits), &|x, y| Some(Point::new(x, y)), &mut events);
            events.iter().filter_map(|event| match event {
                Event::Contact(_, on) => Some(if *on { "touch" } else { "lift" }),
                Event::SideButton(0, down, _) => Some(if *down { "down" } else { "up" }),
                _ => None,
            }).collect()
        };
        assert_eq!(feed(0x09), ["down"]);
        assert_eq!(feed(0x11), ["touch"]);
        assert_eq!(feed(0x09), ["lift"]);
        assert_eq!(feed(0x01), ["up"]);
    }

    #[test]
    fn a_stopped_digitizer_does_not_keep_the_pen_on_the_screen() {
        let contacts = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&contacts);
        let mut shared = shared(Arc::default());
        shared.handlers.pen_contact_changed = Box::new(move |on| seen.lock().unwrap().push(on));
        shared.handlers.pen_tapped = Box::new(|_| panic!("this is no tap"));
        let mut state = DigitizerState::new(A, layout(6144.0));
        let mut events = Vec::new();
        state.process_report(&report(0x21), &|x, y| Some(Point::new(x, y)), &mut events);
        state.release(&mut events);
        shared.dispatch(&mut events);
        assert_eq!(*contacts.lock().unwrap(), [true, false]);
    }

    #[test]
    fn twins_are_two_digitizers_for_range_and_arbiter() {
        let twin = TabletId { instance: 1, ..A };
        let mut set = HashSet::new();
        assert!(!range_left(&mut set, A, true));
        assert!(!range_left(&mut set, twin, true));
        // The first twin leaving does not close the menu while the other still sees the pen.
        assert!(!range_left(&mut set, A, false));
        assert!(range_left(&mut set, twin, false));
    }

    #[test]
    fn resume_frees_every_digitizer_in_the_arbiter() {
        let forgotten = Arc::new(Mutex::new(Vec::new()));
        let shared = shared(Arc::default());
        *shared.arbiter.lock().unwrap() = Some(Box::new(Forgets(Arc::clone(&forgotten))));
        shared.forget_all(&[A, B]);
        assert_eq!(*forgotten.lock().unwrap(), vec![A, B]);
    }

    // One test only: the problem registry is process-global.
    #[test]
    fn a_lasting_reader_failure_is_a_problem_and_the_ok_message_is_one_off() {
        let statuses = Arc::new(Mutex::new(Vec::new()));
        let shared = shared(Arc::clone(&statuses));
        let (main, lower) = (Path::new("/dev/hidraw0"), Path::new("/dev/hidraw1"));
        shared.set_node_status(main, "main", Some(true));
        assert!(health::active().iter().all(|(problem, _)| *problem != Problem::PenReader));
        // The second node cannot be read: the problem names its pen; the status text is not used for it.
        shared.set_node_status(lower, "lower", Some(false));
        assert!(health::active().contains(&(Problem::PenReader, "lower".to_owned())));
        assert_eq!(statuses.lock().unwrap().len(), 1);
        // It reads again: the problem is cleared by the same owner and the OK message follows.
        shared.set_node_status(lower, "lower", Some(true));
        assert!(health::active().iter().all(|(problem, _)| *problem != Problem::PenReader));
        assert_eq!(statuses.lock().unwrap().len(), 2);
        // A failed node of a digitizer that is gone is pruned.
        shared.set_node_status(lower, "lower", Some(false));
        shared.prune_status(&HashSet::from([main.to_path_buf()]));
        assert!(health::active().iter().all(|(problem, _)| *problem != Problem::PenReader));
    }

    #[test]
    fn status_is_ok_only_when_every_node_reads() {
        let mut status = NodeStatus::new();
        assert_eq!(failed_keywords(&status), None);
        status.insert(PathBuf::from("/dev/hidraw0"), ("main".into(), true));
        assert_eq!(failed_keywords(&status), Some(Ok(())));
        status.insert(PathBuf::from("/dev/hidraw1"), ("lower".into(), false));
        status.insert(PathBuf::from("/dev/hidraw2"), ("lower".into(), false));
        status.insert(PathBuf::from("/dev/hidraw3"), ("alpha".into(), false));
        assert_eq!(failed_keywords(&status), Some(Err(vec!["alpha".to_owned(), "lower".to_owned()])));
        status.retain(|_, (_, ok)| *ok);
        assert_eq!(failed_keywords(&status), Some(Ok(())));
    }

    #[test]
    fn rejected_report_keeps_only_buttons_and_range() {
        let point = Point::new(1, 2);
        let data = PenData { x: 1, y: 2, pressure: 3, max_pressure: 4 };
        let mut events = vec![
            Event::PenMoved(point),
            Event::PenData(data),
            Event::InRange(B, true),
            Event::SideButton(1, false, point),
            Event::PenTapped(point),
            Event::InRange(B, false),
        ];
        filter_rejected(&mut events);
        assert_eq!(events.len(), 3);
        assert!(matches!(events[0], Event::InRange(id, true) if id == B));
        assert!(matches!(events[1], Event::SideButton(1, false, _)));
        assert!(matches!(events[2], Event::InRange(id, false) if id == B));
    }

    #[test]
    fn two_digitizers_that_see_one_button_press_and_release_it_once() {
        let shared = shared(Arc::default());
        let passes = |id: TabletId, admitted: bool, down: bool| {
            let mut events = vec![Event::SideButton(1, down, Point::new(1, 2))];
            shared.merge_buttons(id, admitted, &mut events);
            !events.is_empty()
        };
        // Near the hinge: B does not own the pen; its press and release change nothing.
        assert!(passes(A, true, true));
        assert!(!passes(B, false, true));
        assert!(!passes(B, false, false));
        // The pen crosses to B with the button held: A lets go, the hold goes on until B does.
        assert!(!passes(B, false, true));
        assert!(!passes(A, true, false));
        assert!(passes(B, true, false));
        // The same when B reports the press before A, the owner.
        assert!(!passes(B, false, true));
        assert!(passes(A, true, true));
        assert!(!passes(A, true, false));
        assert!(passes(B, true, false));
        // A press that never counted has no release.
        assert!(!passes(B, false, true));
        assert!(!passes(B, true, false));
        let buttons = shared.buttons.lock().unwrap();
        assert!(buttons.reported.is_empty() && buttons.down.is_empty());
    }

    #[test]
    fn menu_closes_only_when_no_digitizer_sees_pen() {
        let mut set = HashSet::new();
        assert!(!range_left(&mut set, A, true));
        assert!(!range_left(&mut set, B, true));
        assert!(!range_left(&mut set, A, false));
        assert!(range_left(&mut set, B, false));
        assert!(!range_left(&mut set, B, false));
    }
}
