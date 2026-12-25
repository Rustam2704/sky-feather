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

use crate::button_gesture::ButtonChange;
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Instant;

/// One decoded digitizer sample: position in the panel's raw units, raw
/// pressure and the layout's full-scale pressure. Used for the live readout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenData {
    pub x: i32,
    pub y: i32,
    pub pressure: i32,
    pub max_pressure: i32,
}

/// The events of the original, called on the reader threads (and by whoever stops or releases
/// a digitizer). All but `status_changed` are called under the locks of the reader, so that they
/// are heard in the order in which they were decided: a handler only posts to a queue, sets an
/// atomic or takes a short lock of its own, never waits and never comes back into the reader.
pub struct Handlers {
    /// Pen tip left the screen (commit on release), at the latest pen point.
    pub pen_tapped: Box<dyn Fn(Point) + Send + Sync>,
    /// The pen began (true) or stopped touching the screen. True comes before a button change
    /// of the same report, false after the tap that the lift makes. True with a point is the
    /// touch-down and where it was; true with `None` means the pen touches and the place is not
    /// known (yet); it may be followed by one with the point.
    pub pen_contact_changed: Box<dyn Fn(bool, Option<Point>) + Send + Sync>,
    /// Pen moved while hovering.
    pub pen_moved: Box<dyn Fn(Point) + Send + Sync>,
    pub pen_data_changed: Box<dyn Fn(PenData) + Send + Sync>,
    /// The pen came into range of a digitizer that did not see it. Called once per digitizer
    /// and approach, on the reader thread: it must not block.
    pub pen_entered_range: Box<dyn Fn() + Send + Sync>,
    /// The pen is in range of no digitizer any more. Used to dismiss the radial
    /// menu.
    pub pen_left_range: Box<dyn Fn() + Send + Sync>,
    /// The last argument is when the report was read, not when the button's news arrives.
    pub side_button_changed: Box<dyn Fn(i32, ButtonChange, Point, Instant) + Send + Sync>,
    pub status_changed: Box<dyn Fn(String) + Send + Sync>,
}

/// What one report produced; collected and dispatched under the digitizer's lock.
#[derive(Clone)]
enum Event {
    PenMoved(Point),
    PenData(PenData),
    InRange(TabletId, bool),
    /// The buttons this digitizer claims, a level; `Buttons::put_edges` turns it into changes.
    Buttons([bool; 2]),
    /// The time is that of the claim a press was raised from; `None`: that of the report.
    SideButton(i32, ButtonChange, Point, Option<Instant>),
    PenTapped(Point),
    /// A level while the pen touches, with the place if it is known; false once, at the lift.
    Contact(TabletId, bool, Option<Point>),
}

/// The decode state of one digitizer.
struct DigitizerState {
    id: TabletId,
    layout: PenReportLayout,
    button0: bool,
    button1: bool,
    /// The buttons down here that count as claimed: their press was seen with a point.
    held: [bool; 2],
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
            held: [false; 2],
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

    /// Nothing done here counts any more, but the buttons are not forgotten: one still down has to
    /// be seen up before it can be pressed again.
    fn mute(&mut self, events: &mut Vec<Event>) {
        self.held = [false; 2];
        events.push(Event::Buttons(self.held));
        self.release_tip(events);
        self.moved_x = i32::MIN;
        self.moved_y = i32::MIN;
    }

    /// The pen touches no more; this is no tap.
    fn release_tip(&mut self, events: &mut Vec<Event>) {
        if self.tip {
            self.tip = false;
            events.push(Event::Contact(self.id, false, None));
        }
    }

    /// Nobody let these buttons go: no report says what they do now.
    fn release_buttons(&mut self, events: &mut Vec<Event>) {
        self.button0 = false;
        self.button1 = false;
        self.held = [false; 2];
        events.push(Event::Buttons(self.held));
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
        let was_down = std::mem::replace(&mut self.tip, down);
        // Commit on release, not on press. If we acted on tip-down and closed the
        // overlay, the pen was still physically touching: the following contact
        // reports then landed on the window underneath and it began a drag-drop
        // (the blue move/copy cursor). Holding the commit until tip-up keeps the
        // whole press over our overlay, so nothing leaks to the app below.
        if down {
            // In every report, so a touch that was released or rejected meanwhile is known again.
            events.push(Event::Contact(self.id, true, self.last_pen_point));
        } else if was_down {
            if let Some(point) = self.last_pen_point {
                events.push(Event::PenTapped(point));
            }
            events.push(Event::Contact(self.id, false, None));
        }
    }

    fn update_buttons(&mut self, button0: bool, button1: bool, events: &mut Vec<Event>) {
        // A claim is decided at the press and lasts as long as the press does.
        let placed = self.last_pen_point.is_some();
        if button0 != self.button0 {
            self.button0 = button0;
            self.held[0] = button0 && placed;
        }
        if button1 != self.button1 {
            self.button1 = button1;
            self.held[1] = button1 && placed;
        }
        events.push(Event::Buttons(self.held));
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
    /// Who owns the pen now.
    fn owner(&self) -> Option<TabletId>;
}

/// Drops what a rejected report would tap, move or show; range changes pass. A touch stays,
/// without its place: this digitizer knows that the pen touches, not where. The buttons are
/// [`Buttons::merge`]'s business.
fn filter_rejected(events: &mut Vec<Event>) {
    events.retain_mut(|event| match event {
        Event::PenMoved(_) | Event::PenData(_) | Event::PenTapped(_) => false,
        Event::Contact(_, _, point) => {
            *point = None;
            true
        }
        _ => true,
    });
}

/// Where a digitizer's claims come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claims {
    /// A report; `placed` when its digitizer has a point, which a press needs.
    Report { placed: bool },
    /// A release made up for a digitizer that stopped, died or slept: no report says so.
    MadeUp,
}

#[derive(Default)]
struct Buttons {
    /// The buttons each digitizer claims as down, whether or not it owns the pen.
    reported: HashSet<(TabletId, i32)>,
    /// The claims the owner let go of (rule 2): they count for nothing until their own
    /// digitizer reports the button up, however often its level renews them.
    void: HashSet<(TabletId, i32)>,
    /// Where and when a report with a point last asserted each claim: a press raised from a
    /// claim belongs there, not where the report that raises it saw the pen.
    places: HashMap<(TabletId, i32), (Point, Instant)>,
    /// The buttons whose press was passed on and whose release was not yet.
    down: HashSet<i32>,
}

impl Buttons {
    /// Makes one button of what several digitizers claim: near the hinge both see the same pen.
    /// What is down is derived anew each time; returns the differences, `true` for a press.
    ///
    /// 1. The claims of `id` are set to `claims`. They are a level that every report renews:
    ///    rule 2 may drop the claim of a digitizer that is alive and right, when the owner is
    ///    one sample behind, and its next report brings the claim back.
    /// 2. A report of the `owner` that does not claim a button saw it up: the claims of all
    ///    others on it are dropped. If the owner itself claimed it until now (it saw the button
    ///    go up), those claims are also void until their digitizer reports the button up: one a
    ///    sample late would else renew its claim and press again when the owner leaves. The
    ///    price: should the owner drop the bit of a button still held and the pen then cross
    ///    to the other screen, the hold ends and only a new press starts it again; a second
    ///    action nobody chose is worse than a hold that ends. An owner that never claimed the
    ///    button voids nothing: the other may be a sample ahead and has to bridge.
    /// 3. A button is down when the owner claims it; while nobody owns the pen (the handover,
    ///    or one digitizer without an arbiter), when any digitizer claims it. A void claim
    ///    does not count.
    /// 4. What became down is a press, passed on only by a report with a point (else the next
    ///    such report brings it); what is down no more is a release.
    ///
    /// One case stays open on purpose: a digitizer that stays in range for ever without any
    /// report cannot be told from a hovering pen without a timer, so its claim still counts
    /// while nobody owns the pen.
    fn merge(&mut self, id: TabletId, claims: [bool; 2], owner: Option<TabletId>, from: Claims) -> Vec<(i32, bool)> {
        let mut edges = Vec::new();
        for (button, claimed) in (0..).zip(claims) {
            if claimed {
                self.reported.insert((id, button));
            } else {
                let claimed_until_now = self.reported.remove(&(id, button));
                let was_void = self.void.remove(&(id, button));
                if owner == Some(id) && from != Claims::MadeUp {
                    if claimed_until_now && !was_void {
                        self.void.extend(self.reported.iter().copied().filter(|&(_, held)| held == button));
                    }
                    self.reported.retain(|&(_, held)| held != button);
                }
            }
            let down = self.claims_that_count(button, owner).next().is_some();
            if !down {
                if self.down.remove(&button) {
                    edges.push((button, false));
                }
            } else if from == (Claims::Report { placed: true }) && self.down.insert(button) {
                edges.push((button, true));
            }
        }
        edges
    }

    /// The claims of `button` that make it down (rule 3).
    fn claims_that_count(&self, button: i32, owner: Option<TabletId>) -> impl Iterator<Item = (TabletId, i32)> + '_ {
        self.reported.iter().copied().filter(move |claim| {
            claim.1 == button && !self.void.contains(claim) && owner.is_none_or(|owner| owner == claim.0)
        })
    }

    /// Replaces, where it stands, the level event of `id` by the changes it makes. `point` and
    /// `read_at` are those of the report of `id`; a press takes the place of the latest claim
    /// that makes it, a release is where and when the report is.
    fn put_edges(&mut self, id: TabletId, owner: Option<TabletId>, from: Claims, point: Point, read_at: Instant, events: &mut Vec<Event>) {
        let level = events.iter().enumerate().find_map(|(at, event)| match event {
            Event::Buttons(claims) => Some((at, *claims)),
            _ => None,
        });
        let Some((at, claims)) = level else { return };
        for (button, claimed) in (0..).zip(claims) {
            if claimed && from == (Claims::Report { placed: true }) {
                self.places.insert((id, button), (point, read_at));
            } else {
                self.places.remove(&(id, button));
            }
        }
        let release = if from == Claims::MadeUp { ButtonChange::Cancelled } else { ButtonChange::Up };
        let edges = self.merge(id, claims, owner, from).into_iter().map(|(button, press)| {
            if !press {
                return Event::SideButton(button, release, point, None);
            }
            let claim = self
                .claims_that_count(button, owner)
                .filter_map(|claim| self.places.get(&claim).copied())
                .max_by_key(|&(_, at)| at);
            // A claim without a place: the point of this report, which has one (rule 4).
            let (point, at) = claim.map_or((point, None), |(point, at)| (point, Some(at)));
            Event::SideButton(button, ButtonChange::Down, point, at)
        });
        events.splice(at..=at, edges);
    }
}

/// The log trace of each digitizer's own claims on the buttons. Before the merge gets another rule
/// for two digitizers, the lag between them has to be measured; this only writes down, it decides
/// nothing. Its own memory, not `Buttons::reported`: rule 2 of the merge drops and renews entries
/// there while the digitizer's reports say the same all along.
#[derive(Default)]
struct HingeTrace {
    /// What each digitizer's latest report claimed.
    claimed: HashSet<(TabletId, i32)>,
    /// The read time of the previous line.
    last: Option<Instant>,
}

impl HingeTrace {
    /// The lines for one report of `id`: one per button whose own claim changed, or on which the
    /// merge made a press or a release (`events`, after the merge) although it did not.
    fn lines(&mut self, id: TabletId, claims: [bool; 2], owner: Option<TabletId>, from: Claims, at: Instant, events: &[Event]) -> Vec<String> {
        let mut lines = Vec::new();
        for (button, claimed) in (0..).zip(claims) {
            let changed = if claimed { self.claimed.insert((id, button)) } else { self.claimed.remove(&(id, button)) };
            let made = events.iter().find_map(|event| match event {
                Event::SideButton(of, ButtonChange::Down, ..) if *of == button => Some("press"),
                Event::SideButton(of, ..) if *of == button => Some("release"),
                _ => None,
            });
            if !changed && made.is_none() {
                continue;
            }
            let still = if changed { "" } else { "still " };
            let word = if claimed { "claims" } else { "lets go" };
            let unsaid = if from == Claims::MadeUp { " (no report says so)" } else { "" };
            // The reader threads race for the lock: a line may be of an earlier read than the one before it.
            let since = self.last.replace(at).map_or_else(String::new, |last| {
                let ms = match at.checked_duration_since(last) {
                    Some(later) => later.as_secs_f64() * 1000.0,
                    None => -last.duration_since(at).as_secs_f64() * 1000.0,
                };
                format!("{ms:+.1} ms; ")
            });
            let owner = owner.map_or_else(|| "nobody".to_owned(), |owner| owner.to_string());
            let made = made.unwrap_or("nothing");
            lines.push(format!("{id} button {button} {still}{word}{unsaid}; {since}owner {owner}; merge: {made}"));
        }
        lines
    }
}

/// What the digitizers say of the one pen.
#[derive(Default)]
struct Pen {
    /// The digitizers that currently see the pen.
    in_range: HashSet<TabletId>,
    /// The digitizers the pen touches.
    touching: HashSet<TabletId>,
    /// The digitizer whose point of this touch was passed on.
    placed_by: Option<TabletId>,
    /// The side buttons of the one pen (see `Buttons::merge`).
    buttons: Buttons,
    /// Set only when several digitizers see the pen; `None` passes every event.
    arbiter: Option<Box<dyn DigitizerArbiter>>,
    /// Written only while an arbiter is set.
    trace: HingeTrace,
}

impl Pen {
    /// Merges the buttons of one report (or made-up release) of `id` under the present owner and,
    /// with an arbiter, returns the lines the trace has to say about it.
    fn put_edges(&mut self, id: TabletId, from: Claims, point: Point, at: Instant, events: &mut Vec<Event>) -> Vec<String> {
        let owner = self.arbiter.as_ref().and_then(|arbiter| arbiter.owner());
        // Read before the merge replaces the level by its changes.
        let level = events.iter().find_map(|event| match event {
            Event::Buttons(claims) => Some(*claims),
            _ => None,
        });
        self.buttons.put_edges(id, owner, from, point, at, events);
        match level {
            Some(claims) if self.arbiter.is_some() => self.trace.lines(id, claims, owner, from, at, events),
            _ => Vec::new(),
        }
    }
}

// Lock order: `Inner::running` -> a digitizer's state -> `Shared::pen` -> whatever a handler
// takes for a moment (the config, the menu host's channel). Nothing takes them the other way round.
struct Shared {
    handlers: Handlers,
    /// One lock for all of it, held while the handlers are called: the order in which it was
    /// decided is the order in which they hear it.
    pen: Mutex<Pen>,
    /// Whether the pens may be acted on (the session is in front and not locked). Kept where the
    /// reports are read, so a stuck UI thread does not delay it.
    usable: AtomicBool,
    /// Per hidraw node: the digitizer's keyword and whether the node reads.
    status: Mutex<NodeStatus>,
}

impl Shared {
    fn pen(&self) -> MutexGuard<'_, Pen> {
        self.pen.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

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

    /// One report of the digitizer of `state`, read at `at`: decoded and delivered under its
    /// lock, so no release of it can come between the two.
    fn take_report(
        &self,
        state: &Mutex<DigitizerState>,
        report: &[u8],
        map: &dyn Fn(i32, i32) -> Option<Point>,
        at: Instant,
        events: &mut Vec<Event>,
    ) {
        let mut state = lock(state);
        state.process_report(report, map, events);
        // Read under the state's lock: who closes the gate takes this lock afterwards, so it
        // releases whatever a report that still saw it open has pressed.
        if !self.usable.load(Ordering::SeqCst) {
            // The buttons are followed, nothing is told but the releases.
            events.clear();
            state.mute(events);
            self.deliver_release(&mut self.pen(), &state, events);
            return;
        }
        let mut pen = self.pen();
        Self::arbitrate(&mut pen, state.id, state.last_pen_point, at, events);
        self.dispatch(&mut pen, events, at);
    }

    /// Releases what the digitizer of `state` still holds and delivers that under its lock: it
    /// is `gone` (stopped or died), or else the machine woke from suspend.
    fn take_release(&self, state: &Mutex<DigitizerState>, gone: bool, events: &mut Vec<Event>) {
        let mut state = lock(state);
        if gone {
            state.release(events);
        } else {
            state.release_buttons(events);
            state.release_tip(events);
        }
        let mut pen = self.pen();
        // Before the owner is asked: what a dead owner claimed or not does not count.
        if gone {
            if let Some(arbiter) = pen.arbiter.as_mut() {
                arbiter.forget(state.id);
            }
        }
        self.deliver_release(&mut pen, &state, events);
    }

    /// Releases what the digitizer of `state` holds without forgetting which buttons are down
    /// (see [`DigitizerState::mute`]).
    fn take_mute(&self, state: &Mutex<DigitizerState>) {
        let mut state = lock(state);
        let mut events = Vec::new();
        state.mute(&mut events);
        self.deliver_release(&mut self.pen(), &state, &mut events);
    }

    /// Delivers a release that no report made; `state` and `pen` are locked by the caller.
    fn deliver_release(&self, pen: &mut Pen, state: &DigitizerState, events: &mut Vec<Event>) {
        let at = Instant::now();
        for line in pen.put_edges(state.id, Claims::MadeUp, state.last_pen_point.unwrap_or_default(), at, events) {
            log::write("HINGE", &line);
        }
        self.dispatch(pen, events, at);
    }

    /// Lets the arbiter, if one is set, drop the events of a report of `id` it rejects, and
    /// merges the buttons. `point` is where `id` last saw the pen, `at` when the report was read.
    fn arbitrate(pen: &mut Pen, id: TabletId, point: Option<Point>, at: Instant, events: &mut Vec<Event>) {
        let in_range = events.iter().rev().find_map(|event| match event {
            Event::InRange(event_id, on) if *event_id == id => Some(*on),
            _ => None,
        });
        let admitted = match pen.arbiter.as_mut() {
            Some(arbiter) => arbiter.admit(id, in_range),
            None => true,
        };
        if !admitted {
            filter_rejected(events);
        }
        let from = Claims::Report { placed: point.is_some() };
        for line in pen.put_edges(id, from, point.unwrap_or_default(), at, events) {
            log::write("HINGE", &line);
        }
    }

    /// Tells the arbiter, if one is set, that every digitizer of `ids` stopped reporting.
    fn forget_all(&self, ids: &[TabletId]) {
        if let Some(arbiter) = self.pen().arbiter.as_mut() {
            for &id in ids {
                arbiter.forget(id);
            }
        }
    }

    /// No digitizer sees the pen any more (the machine woke from suspend: a digitizer that went
    /// quiet in range never reports out of range). Clears the set and, if the pen was in range,
    /// reports that it left, so what the pen opened (the radial menu) closes.
    fn reset_range(&self) {
        let mut pen = self.pen();
        let was_in_range = !pen.in_range.is_empty();
        pen.in_range.clear();
        if was_in_range {
            (self.handlers.pen_left_range)();
        }
    }

    /// Calls the handlers; `pen` is the guard of `Shared::pen`, `at` when the events happened.
    fn dispatch(&self, pen: &mut Pen, events: &mut Vec<Event>, at: Instant) {
        let handlers = &self.handlers;
        for event in events.drain(..) {
            match event {
                Event::PenMoved(point) => (handlers.pen_moved)(point),
                Event::PenData(data) => (handlers.pen_data_changed)(data),
                Event::InRange(id, on) => {
                    let entered = on && !pen.in_range.contains(&id);
                    let left = range_left(&mut pen.in_range, id, on);
                    if entered {
                        (handlers.pen_entered_range)();
                    }
                    if left {
                        (handlers.pen_left_range)();
                    }
                }
                // Replaced by its changes before anything is dispatched.
                Event::Buttons(_) => {}
                Event::SideButton(index, change, point, claimed_at) => {
                    (handlers.side_button_changed)(index, change, point, claimed_at.unwrap_or(at));
                }
                Event::PenTapped(point) => (handlers.pen_tapped)(point),
                Event::Contact(id, true, point) => {
                    let first = pen.touching.is_empty();
                    pen.touching.insert(id);
                    if first || (point.is_some() && pen.placed_by.is_none()) {
                        if point.is_some() {
                            pen.placed_by = Some(id);
                        }
                        (handlers.pen_contact_changed)(true, point);
                    }
                }
                Event::Contact(id, false, _) => {
                    let removed = pen.touching.remove(&id);
                    if pen.placed_by == Some(id) {
                        pen.placed_by = None;
                    }
                    if removed && pen.touching.is_empty() {
                        (handlers.pen_contact_changed)(false, None);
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

/// The body of one reader thread.
type ReadLoop = Box<dyn FnOnce() + Send>;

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
        self.revive_with(shared, |body| std::thread::Builder::new().name("pen-reader".into()).spawn(body));
    }

    /// [`Digitizer::revive`] with the way a thread is made; a test stands in a refusal.
    fn revive_with(&mut self, shared: &Arc<Shared>, spawn: impl Fn(ReadLoop) -> io::Result<JoinHandle<()>>) {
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
            let (theirs, state) = (Arc::clone(shared), Arc::clone(&self.state));
            let keyword = self.binding.device_keyword.clone();
            let path = node.clone();
            let body = Box::new(move || read_node(&theirs, &state, &path, &keyword, stop));
            match spawn(body) {
                Ok(thread) => self.readers.push((node, thread)),
                Err(err) => {
                    log::write_err("RAW-PEN", &format!("No thread to read {}", node.display()), &err);
                    shared.set_node_status(&node, &self.binding.device_keyword, Some(false));
                }
            }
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
        shared.take_release(&self.state, true, &mut Vec::new());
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

/// The running digitizers and the state they share; also reached by the resume watcher and by
/// the [`UsableGate`].
struct Inner {
    shared: Arc<Shared>,
    running: Mutex<Vec<Digitizer>>,
}

impl Inner {
    /// Opens or closes the gate. Closing releases, on the calling thread, what is pressed or held.
    fn set_usable(&self, usable: bool) {
        if self.shared.usable.swap(usable, Ordering::SeqCst) == usable || usable {
            return;
        }
        {
            let running = self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let ids: Vec<TabletId> = running.iter().map(|digitizer| digitizer.binding.id).collect();
            self.shared.forget_all(&ids);
            for digitizer in running.iter() {
                self.shared.take_mute(&digitizer.state);
            }
        }
        // Last: a report that still saw the gate open is through by now.
        self.shared.reset_range();
    }

    /// `PrepareForSleep`. Going to sleep cancels what is pending or held, so that no hold runs out
    /// at waking before the wake-up is heard of.
    fn sleep_changed(&self, going_to_sleep: bool) {
        if !going_to_sleep {
            self.resumed();
            return;
        }
        let running = self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for digitizer in running.iter() {
            self.shared.take_mute(&digitizer.state);
        }
    }

    /// The screen map began to ignore the digitizer `id`: its screen went away. It holds nothing
    /// and owns the pen no more, as if it were gone; one that goes quiet with its screen would
    /// never report the pen out of range, and the other digitizers would stay rejected.
    fn ignored(&self, id: TabletId) {
        let running = self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for digitizer in running.iter().filter(|digitizer| digitizer.binding.id == id) {
            log::write("RAW-PEN", &format!("{} is ignored from now on: what it held is released", digitizer.binding.device_keyword));
            self.shared.take_release(&digitizer.state, true, &mut Vec::new());
        }
    }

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
            self.shared.take_release(&digitizer.state, false, &mut Vec::new());
            digitizer.revive(&self.shared);
        }
    }
}

pub struct RawButtonReader {
    inner: Arc<Inner>,
}

/// Says, from any thread, whether the pens may be acted on. Keeps nothing of the reader alive.
#[derive(Clone)]
pub struct UsableGate(Weak<Inner>);

impl UsableGate {
    /// While not usable no report does anything, and closing releases what is held before this
    /// returns. A button that is down then presses again only after it was seen up.
    pub fn set(&self, usable: bool) {
        if let Some(inner) = self.0.upgrade() {
            inner.set_usable(usable);
        }
    }
}

impl RawButtonReader {
    pub fn new(handlers: Handlers) -> Self {
        let inner = Arc::new(Inner {
            shared: Arc::new(Shared {
                handlers,
                pen: Mutex::default(),
                usable: AtomicBool::new(true),
                status: Mutex::new(HashMap::new()),
            }),
            running: Mutex::new(Vec::new()),
        });
        let weak = Arc::downgrade(&inner);
        let watching = crate::resume_watch::watch(move |going_to_sleep| {
            if let Some(inner) = weak.upgrade() {
                inner.sleep_changed(going_to_sleep);
            }
        });
        if let Err(err) = watching {
            log::write("RAW-PEN", &format!("resume from suspend is not watched ({err}); readers restart on the next device event"));
        }
        let weak = Arc::downgrade(&inner);
        pen_screen_mapper::on_ignored(move |id| {
            if let Some(inner) = weak.upgrade() {
                inner.ignored(id);
            }
        });
        Self { inner }
    }

    /// The handle that opens and closes the gate. Usable until told otherwise.
    pub fn gate(&self) -> UsableGate {
        UsableGate(Arc::downgrade(&self.inner))
    }

    /// What the gate says now.
    pub fn usable(&self) -> bool {
        self.inner.shared.usable.load(Ordering::SeqCst)
    }

    /// Sets (or with `None` removes) the arbiter that decides which digitizer's
    /// input counts when several see the pen. Without one every event passes.
    pub fn set_arbiter(&self, arbiter: Option<Box<dyn DigitizerArbiter>>) {
        let mut pen = self.inner.shared.pen();
        pen.arbiter = arbiter;
        // Other digitizers from here on: nothing of the old trace is about them.
        pen.trace = HingeTrace::default();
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

    // A state keeps its digitizer and layout for its whole life.
    let (id, layout) = {
        let state = lock(state);
        (state.id, state.layout)
    };
    let map = |x: i32, y: i32| pen_screen_mapper::map(id, x, y, layout.max_x, layout.max_y);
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
                let at = Instant::now();
                shared.take_report(state, &buffer[..length], &map, at, &mut events);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => {
                log::write_err("RAW-PEN", &format!("read failed on {}", node.display()), &err);
                break;
            }
        }
    }
    shared.set_node_status(node, keyword, status_after_exit(node.exists()));
    shared.take_release(state, true, &mut events);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_feather_base::pens::{PenCapabilities, PenProfileSource};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{OnceLock, TryLockError, Weak};
    use std::time::Duration;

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
        assert!(!events.iter().any(|e| matches!(e, Event::Buttons([true, _] | [_, true]))));
        assert!(!events.iter().any(|e| matches!(e, Event::PenTapped(_))));
        assert!(!events.iter().any(|e| matches!(e, Event::PenMoved(_))));

        let events = run(&|x, y| Some(Point::new(x, y)));
        assert!(events.iter().any(|e| matches!(e, Event::Buttons([true, _]))));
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
        fn owner(&self) -> Option<TabletId> {
            None
        }
    }

    fn shared(statuses: Arc<Mutex<Vec<String>>>) -> Shared {
        Shared {
            handlers: Handlers {
                pen_tapped: Box::new(|_| {}),
                pen_contact_changed: Box::new(|_, _| {}),
                pen_moved: Box::new(|_| {}),
                pen_data_changed: Box::new(|_| {}),
                pen_entered_range: Box::new(|| {}),
                pen_left_range: Box::new(|| {}),
                side_button_changed: Box::new(|_, _, _, _| {}),
                status_changed: Box::new(move |text| statuses.lock().unwrap().push(text)),
            },
            pen: Mutex::default(),
            usable: AtomicBool::new(true),
            status: Mutex::new(HashMap::new()),
        }
    }

    fn screen(x: i32, y: i32) -> Option<Point> {
        Some(Point::new(x, y))
    }

    /// Feeds one report the way a reader thread does.
    fn feed(shared: &Shared, state: &Mutex<DigitizerState>, bits: u8) {
        shared.take_report(state, &report(bits), &screen, Instant::now(), &mut Vec::new());
    }

    fn state(id: TabletId) -> Mutex<DigitizerState> {
        Mutex::new(DigitizerState::new(id, layout(6144.0)))
    }

    fn deliver(shared: &Shared, events: &[Event]) {
        shared.dispatch(&mut shared.pen(), &mut events.to_vec(), Instant::now());
    }

    /// A running digitizer without nodes: nothing reports unless the test feeds its state.
    fn idle_digitizer(state: Arc<Mutex<DigitizerState>>) -> Digitizer {
        let (stop_reader, stop_writer) = std::io::pipe().unwrap();
        Digitizer {
            binding: PenInputBinding { nodes: Vec::new(), ..binding(0x4063, "/dev/hidraw0", 6144.0) },
            state,
            stop: Some(stop_writer),
            stop_reader,
            readers: Vec::new(),
        }
    }

    /// Admits only the digitizer that owns the pen.
    struct Owner(Arc<Mutex<TabletId>>);

    impl DigitizerArbiter for Owner {
        fn admit(&mut self, id: TabletId, _in_range: Option<bool>) -> bool {
            *self.0.lock().unwrap() == id
        }
        fn forget(&mut self, _id: TabletId) {}
        fn owner(&self) -> Option<TabletId> {
            Some(*self.0.lock().unwrap())
        }
    }

    type Calls<T> = Arc<Mutex<Vec<T>>>;

    fn record_buttons(shared: &mut Shared) -> Calls<(i32, ButtonChange)> {
        let calls: Calls<(i32, ButtonChange)> = Arc::default();
        let seen = Arc::clone(&calls);
        shared.handlers.side_button_changed = Box::new(move |button, change, _, _| seen.lock().unwrap().push((button, change)));
        calls
    }

    fn record_contacts(shared: &mut Shared) -> Calls<(bool, Option<Point>)> {
        let calls: Calls<(bool, Option<Point>)> = Arc::default();
        let seen = Arc::clone(&calls);
        shared.handlers.pen_contact_changed = Box::new(move |on, at| seen.lock().unwrap().push((on, at)));
        calls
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
        shared.pen().in_range.extend([A, B]);
        shared.reset_range();
        assert_eq!(left.load(Ordering::SeqCst), 1);
        assert!(shared.pen().in_range.is_empty());
        shared.reset_range();
        assert_eq!(left.load(Ordering::SeqCst), 1);
        // A digitizer that reports the pen after waking starts from an empty set, so leaving closes again.
        deliver(&shared, &[Event::InRange(A, true), Event::InRange(A, false)]);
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
            deliver(&shared, events);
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
        // One digitizer with the real decode state; every report is fed the way a reader does.
        let state = state(A);
        let feed = |bits: u8| feed(&shared, &state, bits);
        feed(0x20); // hovering in range
        assert!(shared.pen().in_range.contains(&A));
        shared.reset_range(); // the machine resumed; the pen still hovers
        assert_eq!(left.load(Ordering::SeqCst), 1);
        feed(0x22); // the side button goes down: the report announces the pen in range again
        assert!(shared.pen().in_range.contains(&A));
        feed(0x00); // the pen leaves
        assert_eq!(left.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_button_held_into_suspend_is_cancelled_on_resume() {
        let mut shared = shared(Arc::default());
        let buttons = record_buttons(&mut shared);
        // Nothing reports after the resume, like a pen lifted away while the machine slept.
        let state = Arc::new(state(A));
        let digitizer = idle_digitizer(Arc::clone(&state));
        let inner = Inner { shared: Arc::new(shared), running: Mutex::new(vec![digitizer]) };
        let held = [(0, ButtonChange::Down), (0, ButtonChange::Cancelled)];
        feed(&inner.shared, &state, 0x22); // hovering, the first side button goes down
        inner.resumed();
        assert_eq!(*buttons.lock().unwrap(), held);
        // Nothing is held any more: a second resume has nothing to release.
        inner.resumed();
        assert_eq!(buttons.lock().unwrap().len(), 2);
        // A button that is still down in the next report is a new press.
        feed(&inner.shared, &state, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [held[0], held[1], held[0]]);
    }

    #[test]
    fn a_touch_that_goes_on_through_a_resume_is_on_again_with_the_next_report() {
        let mut shared = shared(Arc::default());
        let contacts = record_contacts(&mut shared);
        let state = Arc::new(state(A));
        let digitizer = idle_digitizer(Arc::clone(&state));
        let inner = Inner { shared: Arc::new(shared), running: Mutex::new(vec![digitizer]) };
        let at = Some(Point::new(100, 100));
        feed(&inner.shared, &state, 0x21);
        inner.resumed();
        feed(&inner.shared, &state, 0x21);
        assert_eq!(*contacts.lock().unwrap(), [(true, at), (false, None), (true, at)]);
    }

    #[test]
    fn contact_encloses_the_buttons_and_the_tap_of_a_touch() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut shared = shared(Arc::default());
        let (contact, button, tap) = (Arc::clone(&calls), Arc::clone(&calls), Arc::clone(&calls));
        shared.handlers.pen_contact_changed = Box::new(move |on, _| contact.lock().unwrap().push(if on { "touch" } else { "lift" }));
        shared.handlers.side_button_changed = Box::new(move |_, change, _, _| {
            button.lock().unwrap().push(if change == ButtonChange::Down { "down" } else { "up" })
        });
        shared.handlers.pen_tapped = Box::new(move |_| tap.lock().unwrap().push("tap"));
        let state = state(A);
        let feed = |bits: u8| {
            feed(&shared, &state, bits);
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
    fn a_touch_is_delivered_once_with_the_point_it_began_at() {
        let mut shared = shared(Arc::default());
        let contacts = record_contacts(&mut shared);
        let state = state(A);
        feed(&shared, &state, 0x21);
        feed(&shared, &state, 0x21);
        feed(&shared, &state, 0x21);
        feed(&shared, &state, 0x20);
        feed(&shared, &state, 0x20);
        assert_eq!(*contacts.lock().unwrap(), [(true, Some(Point::new(100, 100))), (false, None)]);
    }

    #[test]
    fn the_place_of_a_touch_comes_from_the_digitizer_that_owns_the_pen() {
        let mut shared = shared(Arc::default());
        let contacts = record_contacts(&mut shared);
        shared.pen().arbiter = Some(Box::new(Owner(Arc::new(Mutex::new(A)))));
        let (a, b) = (state(A), state(B));
        feed(&shared, &b, 0x21);
        feed(&shared, &b, 0x21);
        assert_eq!(*contacts.lock().unwrap(), [(true, None)]);
        feed(&shared, &a, 0x21);
        feed(&shared, &a, 0x21);
        feed(&shared, &b, 0x20);
        feed(&shared, &a, 0x20);
        let at = Some(Point::new(100, 100));
        assert_eq!(*contacts.lock().unwrap(), [(true, None), (true, at), (false, None)]);
    }

    #[test]
    fn a_press_the_non_owner_saw_first_counts_when_it_becomes_the_owner() {
        let mut shared = shared(Arc::default());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        shared.handlers.side_button_changed =
            Box::new(move |button, change, point, at| seen.lock().unwrap().push((button, change, point, at)));
        let owner = Arc::new(Mutex::new(A));
        shared.pen().arbiter = Some(Box::new(Owner(Arc::clone(&owner))));
        let b = state(B);
        feed(&shared, &b, 0x22);
        assert!(calls.lock().unwrap().is_empty());
        *owner.lock().unwrap() = B;
        let at = Instant::now() + Duration::from_secs(1);
        shared.take_report(&b, &report(0x22), &screen, at, &mut Vec::new());
        feed(&shared, &b, 0x22);
        assert_eq!(*calls.lock().unwrap(), [(0, ButtonChange::Down, Point::new(100, 100), at)]);
    }

    #[test]
    fn a_raised_press_comes_before_the_tap_of_its_report() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut shared = shared(Arc::default());
        let (button, tap) = (Arc::clone(&calls), Arc::clone(&calls));
        shared.handlers.side_button_changed = Box::new(move |_, _, _, _| button.lock().unwrap().push("down"));
        shared.handlers.pen_tapped = Box::new(move |_| tap.lock().unwrap().push("tap"));
        let owner = Arc::new(Mutex::new(A));
        shared.pen().arbiter = Some(Box::new(Owner(Arc::clone(&owner))));
        let b = state(B);
        feed(&shared, &b, 0x23);
        *owner.lock().unwrap() = B;
        feed(&shared, &b, 0x22);
        assert_eq!(*calls.lock().unwrap(), ["down", "tap"]);
    }

    #[test]
    fn handlers_are_called_under_the_pen_lock_and_the_digitizers_lock() {
        let digitizer = Arc::new(state(A));
        let slot: Arc<OnceLock<Weak<Shared>>> = Arc::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let check = {
            let (digitizer, slot, calls) = (Arc::clone(&digitizer), Arc::clone(&slot), Arc::clone(&calls));
            Arc::new(move || {
                let shared = slot.get().and_then(Weak::upgrade).unwrap();
                assert!(matches!(shared.pen.try_lock(), Err(TryLockError::WouldBlock)));
                assert!(matches!(digitizer.try_lock(), Err(TryLockError::WouldBlock)));
                calls.fetch_add(1, Ordering::SeqCst);
            })
        };
        let mut shared = shared(Arc::default());
        let (button, contact) = (Arc::clone(&check), Arc::clone(&check));
        shared.handlers.side_button_changed = Box::new(move |_, _, _, _| button());
        shared.handlers.pen_contact_changed = Box::new(move |_, _| contact());
        let shared = Arc::new(shared);
        slot.set(Arc::downgrade(&shared)).unwrap();
        feed(&shared, &digitizer, 0x23); // touch and press
        shared.take_release(&digitizer, false, &mut Vec::new()); // cancel and lift
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn an_eraser_touch_is_a_touch() {
        // The lower button of the ELAN pens: Invert (0x08) above the screen, Eraser (0x10) on it.
        let layout = PenReportLayout { button0_mask: 0x18, button1_mask: 0x04, tip_mask: 0x02, in_range_mask: 0x01, ..layout(6144.0) };
        let mut state = DigitizerState::new(A, layout);
        let mut was = false;
        let mut feed = |bits: u8| -> Vec<&'static str> {
            let mut events = Vec::new();
            state.process_report(&report(bits), &|x, y| Some(Point::new(x, y)), &mut events);
            events.iter().filter_map(|event| match event {
                Event::Contact(_, on, _) => Some(if *on { "touch" } else { "lift" }),
                Event::Buttons([down, _]) => {
                    (std::mem::replace(&mut was, *down) != *down).then_some(if *down { "down" } else { "up" })
                }
                _ => None,
            }).collect()
        };
        assert_eq!(feed(0x09), ["down"]);
        assert_eq!(feed(0x11), ["touch"]);
        assert_eq!(feed(0x09), ["lift"]);
        assert_eq!(feed(0x01), ["up"]);
    }

    #[test]
    fn a_stopped_digitizer_cancels_its_button_and_does_not_keep_the_pen_on_the_screen() {
        let mut shared = shared(Arc::default());
        let contacts = record_contacts(&mut shared);
        let buttons = record_buttons(&mut shared);
        shared.handlers.pen_tapped = Box::new(|_| panic!("this is no tap"));
        let state = Arc::new(state(A));
        let digitizer = idle_digitizer(Arc::clone(&state));
        feed(&shared, &state, 0x23);
        digitizer.stop(&shared);
        assert_eq!(*contacts.lock().unwrap(), [(true, Some(Point::new(100, 100))), (false, None)]);
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down), (0, ButtonChange::Cancelled)]);
    }

    #[test]
    fn a_button_two_digitizers_hold_is_cancelled_only_when_both_let_go() {
        let mut shared = shared(Arc::default());
        let buttons = record_buttons(&mut shared);
        let (a, b) = (state(A), state(B));
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        shared.take_release(&a, true, &mut Vec::new());
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down)]);
        shared.take_release(&b, true, &mut Vec::new());
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down), (0, ButtonChange::Cancelled)]);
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
        shared.pen().arbiter = Some(Box::new(Forgets(Arc::clone(&forgotten))));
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
        a_node_the_system_gives_no_thread_is_reported();
    }

    /// Part of the test above: the registry is shared.
    fn a_node_the_system_gives_no_thread_is_reported() {
        let shared = Arc::new(shared(Arc::default()));
        // Any path that exists: the refused thread never opens it.
        let node = std::env::current_exe().unwrap();
        let mut digitizer = idle_digitizer(Arc::new(state(A)));
        digitizer.binding.nodes = vec![node.clone()];
        digitizer.revive_with(&shared, |_| Err(io::Error::from(io::ErrorKind::WouldBlock)));
        assert!(digitizer.readers.is_empty());
        assert!(health::active().contains(&(Problem::PenReader, "kw16483".to_owned())));
        shared.set_node_status(&node, "kw16483", None);
    }

    /// A reader, its one digitizer's state and the button changes it tells.
    type Gated = (Arc<Inner>, Arc<Mutex<DigitizerState>>, Calls<(i32, ButtonChange)>);

    /// A reader with one digitizer that reports only what the test feeds, and the changes it tells.
    fn gated() -> Gated {
        let mut shared = shared(Arc::default());
        let buttons = record_buttons(&mut shared);
        let state = Arc::new(state(A));
        let digitizer = idle_digitizer(Arc::clone(&state));
        let inner = Inner { shared: Arc::new(shared), running: Mutex::new(vec![digitizer]) };
        (Arc::new(inner), state, buttons)
    }

    const PRESSED_THEN_CANCELLED: [(i32, ButtonChange); 2] = [(0, ButtonChange::Down), (0, ButtonChange::Cancelled)];

    #[test]
    fn closing_the_gate_from_another_thread_cancels_what_is_held_at_once() {
        let (inner, state, buttons) = gated();
        feed(&inner.shared, &state, 0x22);
        let gate = UsableGate(Arc::downgrade(&inner));
        std::thread::spawn(move || gate.set(false)).join().unwrap();
        assert_eq!(*buttons.lock().unwrap(), PRESSED_THEN_CANCELLED);
        assert!(inner.shared.pen().in_range.is_empty());
    }

    #[test]
    fn nothing_is_told_while_the_gate_is_closed() {
        let (inner, state, buttons) = gated();
        let inner_shared = &inner.shared;
        inner.set_usable(false);
        // Press, touch, lift and release.
        for bits in [0x20, 0x22, 0x23, 0x22, 0x20] {
            feed(inner_shared, &state, bits);
        }
        assert!(buttons.lock().unwrap().is_empty());
        assert!(inner_shared.pen().in_range.is_empty());
        assert!(inner_shared.pen().touching.is_empty());
        inner.set_usable(true);
        feed(inner_shared, &state, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down)]);
    }

    #[test]
    fn a_button_that_stays_down_across_a_closed_gate_presses_only_after_a_release() {
        // Held before the gate closed (with and without a report in between), and pressed while closed.
        for (before, during) in [(0x22, Some(0x22)), (0x22, None), (0x20, Some(0x22))] {
            let (inner, state, buttons) = gated();
            feed(&inner.shared, &state, before);
            inner.set_usable(false);
            if let Some(bits) = during {
                feed(&inner.shared, &state, bits);
            }
            inner.set_usable(true);
            let told = buttons.lock().unwrap().len();
            feed(&inner.shared, &state, 0x22);
            assert_eq!(buttons.lock().unwrap().len(), told);
            feed(&inner.shared, &state, 0x20);
            feed(&inner.shared, &state, 0x22);
            assert_eq!(buttons.lock().unwrap()[told..], [(0, ButtonChange::Down)]);
        }
    }

    #[test]
    fn going_to_sleep_cancels_what_is_held_and_waking_reads_the_button_anew() {
        let (inner, state, buttons) = gated();
        feed(&inner.shared, &state, 0x22);
        inner.sleep_changed(true);
        assert_eq!(*buttons.lock().unwrap(), PRESSED_THEN_CANCELLED);
        // A report that is still read before the freeze starts no new hold.
        feed(&inner.shared, &state, 0x22);
        assert_eq!(buttons.lock().unwrap().len(), 2);
        inner.sleep_changed(false);
        feed(&inner.shared, &state, 0x22);
        assert_eq!(buttons.lock().unwrap()[2..], [(0, ButtonChange::Down)]);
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
            Event::Buttons([false, true]),
            Event::PenTapped(point),
            Event::InRange(B, false),
            Event::Contact(B, true, Some(point)),
        ];
        filter_rejected(&mut events);
        assert_eq!(events.len(), 4);
        assert!(matches!(events[3], Event::Contact(id, true, None) if id == B));
        assert!(matches!(events[0], Event::InRange(id, true) if id == B));
        assert!(matches!(events[1], Event::Buttons([false, true])));
        assert!(matches!(events[2], Event::InRange(id, false) if id == B));
    }

    #[test]
    fn two_digitizers_that_see_one_button_press_and_release_it_once() {
        let mut buttons = Buttons::default();
        let mut edges = |id: TabletId, down: bool, owner: Option<TabletId>| {
            buttons.merge(id, [false, down], owner, Claims::Report { placed: true })
        };
        // Near the hinge: B does not own the pen; its press and release change nothing.
        assert_eq!(edges(A, true, Some(A)), [(1, true)]);
        assert!(edges(B, true, Some(A)).is_empty());
        assert!(edges(B, false, Some(A)).is_empty());
        // The pen crosses to B with the button held: A leaves, the hold goes on until B lets go.
        assert!(edges(B, true, Some(A)).is_empty());
        assert!(edges(A, false, None).is_empty());
        assert_eq!(edges(B, false, Some(B)), [(1, false)]);
        // B reports the press before A, the owner.
        assert!(edges(B, true, Some(A)).is_empty());
        assert_eq!(edges(A, true, Some(A)), [(1, true)]);
        assert_eq!(edges(A, false, Some(A)), [(1, false)]);
        // B's late release of a press that the owner already let go is nothing.
        assert!(edges(B, false, Some(A)).is_empty());
        assert!(buttons.reported.is_empty() && buttons.down.is_empty());
    }

    /// The first digitizer in range owns the pen until it reports out of range.
    struct Hinge(Option<TabletId>);

    impl DigitizerArbiter for Hinge {
        fn admit(&mut self, id: TabletId, in_range: Option<bool>) -> bool {
            if self.0.is_none() && in_range == Some(true) {
                self.0 = Some(id);
            }
            let admitted = self.0.is_none_or(|owner| owner == id);
            if admitted && in_range == Some(false) {
                self.0 = None;
            }
            admitted
        }
        fn forget(&mut self, id: TabletId) {
            if self.0 == Some(id) {
                self.0 = None;
            }
        }
        fn owner(&self) -> Option<TabletId> {
            self.0
        }
    }

    type State = Mutex<DigitizerState>;
    type Changes = Calls<(i32, ButtonChange)>;

    #[test]
    fn a_digitizer_whose_screen_went_away_gives_the_pen_up_without_a_report() {
        let (shared, _, _, buttons) = hinge();
        let (main, lower) = (Arc::new(state(A)), Arc::new(state(B)));
        let mut of_lower = idle_digitizer(Arc::clone(&lower));
        of_lower.binding.id = B;
        let inner = Inner { shared: Arc::new(shared), running: Mutex::new(vec![idle_digitizer(Arc::clone(&main)), of_lower]) };
        // The pen hovers over the lower screen, which is switched off; its digitizer says no more.
        feed(&inner.shared, &lower, 0x20);
        // The pen goes to the main screen: the lower digitizer still owns it, the press is dropped.
        feed(&inner.shared, &main, 0x22);
        feed(&inner.shared, &main, 0x20);
        assert!(buttons.lock().unwrap().is_empty());
        inner.ignored(B);
        feed(&inner.shared, &main, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down)]);
    }

    #[test]
    fn a_digitizer_whose_screen_went_away_lets_go_of_what_it_held() {
        let (shared, _, _, buttons) = hinge();
        let lower = Arc::new(state(B));
        let mut of_lower = idle_digitizer(Arc::clone(&lower));
        of_lower.binding.id = B;
        let inner = Inner { shared: Arc::new(shared), running: Mutex::new(vec![of_lower]) };
        feed(&inner.shared, &lower, 0x22);
        inner.ignored(A); // another digitizer: nothing of this one changes
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down)]);
        inner.ignored(B);
        assert_eq!(*buttons.lock().unwrap(), [(0, ButtonChange::Down), (0, ButtonChange::Cancelled)]);
        assert!(inner.shared.pen().in_range.is_empty());
    }

    /// Two digitizers at the hinge and the button changes that are passed on.
    fn hinge() -> (Shared, State, State, Changes) {
        let mut shared = shared(Arc::default());
        let buttons = record_buttons(&mut shared);
        shared.pen().arbiter = Some(Box::new(Hinge(None)));
        (shared, state(A), state(B), buttons)
    }

    const DOWN: (i32, ButtonChange) = (0, ButtonChange::Down);
    const UP: (i32, ButtonChange) = (0, ButtonChange::Up);
    const CANCELLED: (i32, ButtonChange) = (0, ButtonChange::Cancelled);

    #[test]
    fn crossing_with_a_held_button_makes_no_change() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x00);
        feed(&shared, &b, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
        feed(&shared, &b, 0x20);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP]);
    }

    #[test]
    fn an_owner_one_sample_behind_does_not_release_the_button_at_the_crossing() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x20);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x20);
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x00);
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
    }

    #[test]
    fn a_press_only_the_non_owner_sees_counts_once_when_the_owner_leaves() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x20);
        feed(&shared, &b, 0x22);
        feed(&shared, &b, 0x22);
        assert!(buttons.lock().unwrap().is_empty());
        feed(&shared, &a, 0x00);
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
        feed(&shared, &b, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
    }

    #[test]
    fn the_owners_release_overrules_a_quiet_digitizer_and_the_button_lives_on() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22); // and then B is quiet
        feed(&shared, &a, 0x20);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP]);
        feed(&shared, &a, 0x22);
        feed(&shared, &a, 0x20);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP, DOWN, UP]);
    }

    #[test]
    fn an_overruled_claim_raises_nothing_when_the_owner_leaves() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x20);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x20);
        feed(&shared, &a, 0x00);
        assert!(buttons.lock().unwrap().is_empty());
    }

    #[test]
    fn a_click_the_other_digitizer_sees_a_sample_late_counts_once() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x20);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x00);
        feed(&shared, &b, 0x20);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP]);
    }

    #[test]
    fn a_quiet_digitizers_claim_stays_overruled_when_the_owner_leaves() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22); // and then B is quiet
        feed(&shared, &a, 0x20);
        feed(&shared, &a, 0x00);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP]);
    }

    #[test]
    fn a_void_claim_counts_again_after_its_digitizer_reported_the_button_up() {
        // B's claim is voided by A's release; B reports up and presses again, bridging for A.
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x20);
        feed(&shared, &b, 0x20);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x00);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP, DOWN]);
        feed(&shared, &b, 0x20);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP, DOWN, UP]);

        // The same with B as the owner: void while it goes on claiming, good after its release.
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        feed(&shared, &a, 0x20);
        feed(&shared, &a, 0x00);
        feed(&shared, &b, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP]);
        feed(&shared, &b, 0x20);
        feed(&shared, &b, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP, DOWN]);
    }

    #[test]
    fn a_press_raised_when_the_owner_leaves_is_where_and_when_the_claimant_saw_it() {
        let mut shared = shared(Arc::default());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        shared.handlers.side_button_changed =
            Box::new(move |button, change, point, at| seen.lock().unwrap().push((button, change, point, at)));
        shared.pen().arbiter = Some(Box::new(Hinge(None)));
        let (a, b) = (state(A), state(B));
        feed(&shared, &a, 0x20);
        let at = Instant::now();
        // B is another screen: the same raw position is another point of the desktop.
        shared.take_report(&b, &report(0x22), &|x, y| Some(Point::new(x + 1000, y)), at, &mut Vec::new());
        assert!(calls.lock().unwrap().is_empty());
        shared.take_report(&a, &report(0x00), &screen, at + Duration::from_millis(4), &mut Vec::new());
        assert_eq!(*calls.lock().unwrap(), [(0, ButtonChange::Down, Point::new(1100, 100), at)]);
    }

    #[test]
    fn a_made_up_release_of_the_only_claimant_cancels_once() {
        let (shared, a, _, buttons) = hinge();
        feed(&shared, &a, 0x22);
        shared.take_release(&a, true, &mut Vec::new());
        assert_eq!(*buttons.lock().unwrap(), [DOWN, CANCELLED]);
    }

    #[test]
    fn a_made_up_release_of_a_non_owner_leaves_the_owners_hold() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        shared.take_release(&b, true, &mut Vec::new());
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
    }

    #[test]
    fn a_dead_owner_leaves_the_hold_to_the_other_claimant() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x22);
        feed(&shared, &b, 0x22);
        shared.take_release(&a, true, &mut Vec::new());
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
        feed(&shared, &b, 0x00);
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP]);
    }

    #[test]
    fn a_press_without_a_point_never_becomes_a_claim() {
        let (shared, a, _, buttons) = hinge();
        shared.take_report(&a, &report(0x22), &|_, _| None, Instant::now(), &mut Vec::new());
        feed(&shared, &a, 0x22);
        assert!(buttons.lock().unwrap().is_empty());
    }

    #[test]
    fn a_report_without_a_point_raises_no_press_and_the_next_with_one_does() {
        let (shared, a, b, buttons) = hinge();
        feed(&shared, &a, 0x20);
        feed(&shared, &b, 0x22);
        // A loses its output: it is out of range and has no point to press at.
        shared.take_report(&a, &report(0x20), &|_, _| None, Instant::now(), &mut Vec::new());
        assert!(buttons.lock().unwrap().is_empty());
        feed(&shared, &b, 0x22);
        assert_eq!(*buttons.lock().unwrap(), [DOWN]);
    }

    #[test]
    fn one_digitizer_without_an_arbiter_presses_and_releases() {
        let mut shared = shared(Arc::default());
        let buttons = record_buttons(&mut shared);
        let a = state(A);
        for bits in [0x22, 0x20, 0x02, 0x00] {
            feed(&shared, &a, bits);
        }
        assert_eq!(*buttons.lock().unwrap(), [DOWN, UP, DOWN, UP]);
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

    /// One report the way `Shared::arbitrate` treats it, at `ms` after `base`; returns the trace.
    fn traced(pen: &mut Pen, state: &State, bits: u8, base: Instant, ms: u64) -> Vec<String> {
        let mut state = lock(state);
        let mut events = Vec::new();
        state.process_report(&report(bits), &screen, &mut events);
        if let Some(arbiter) = pen.arbiter.as_mut() {
            arbiter.admit(state.id, Some(bits & 0x20 != 0));
        }
        let from = Claims::Report { placed: true };
        pen.put_edges(state.id, from, Point::new(100, 100), base + Duration::from_millis(ms), &mut events)
    }

    #[test]
    fn with_an_arbiter_every_change_of_an_own_claim_and_every_edge_is_traced() {
        let mut pen = Pen { arbiter: Some(Box::new(Hinge(None))), ..Pen::default() };
        let (a, b) = (state(A), state(B));
        let base = Instant::now();
        let mut feed = |state: &State, bits: u8, ms: u64| traced(&mut pen, state, bits, base, ms);
        assert!(feed(&a, 0x20, 0).is_empty());
        assert!(feed(&b, 0x20, 1).is_empty());
        assert_eq!(feed(&a, 0x22, 10), ["04F3:4063 button 0 claims; owner 04F3:4063; merge: press"]);
        assert_eq!(feed(&b, 0x22, 14), ["04F3:4068 button 0 claims; +4.0 ms; owner 04F3:4063; merge: nothing"]);
        assert_eq!(feed(&a, 0x20, 30), ["04F3:4063 button 0 lets go; +16.0 ms; owner 04F3:4063; merge: release"]);
        // The merge dropped B's claim and takes it again here; B's reports say nothing new.
        assert!(feed(&b, 0x22, 34).is_empty());
        assert_eq!(feed(&b, 0x20, 40), ["04F3:4068 button 0 lets go; +10.0 ms; owner 04F3:4063; merge: nothing"]);
        assert_eq!(feed(&b, 0x22, 50), ["04F3:4068 button 0 claims; +10.0 ms; owner 04F3:4063; merge: nothing"]);
        // A leaves and B's claim begins to count.
        assert_eq!(feed(&a, 0x00, 58), ["04F3:4063 button 0 still lets go; +8.0 ms; owner nobody; merge: press"]);
        // A made-up release, read before the line above was.
        let mut events = Vec::new();
        lock(&b).release_buttons(&mut events);
        let at = base + Duration::from_millis(55);
        assert_eq!(
            pen.put_edges(B, Claims::MadeUp, Point::new(100, 100), at, &mut events),
            ["04F3:4068 button 0 lets go (no report says so); -3.0 ms; owner nobody; merge: release"]
        );
    }

    #[test]
    fn without_an_arbiter_nothing_is_traced() {
        let mut pen = Pen::default();
        let a = state(A);
        let base = Instant::now();
        for (ms, bits) in (0..).zip([0x22, 0x20, 0x26, 0x00]) {
            assert!(traced(&mut pen, &a, bits, base, ms).is_empty());
        }
    }
}

/// Randomized runs of the merge behind the hinge arbiter; seeds are fixed, so a failure repeats.
#[cfg(test)]
mod hinge_random {
    use super::*;
    use std::time::Duration;

    const IDS: [TabletId; 3] = [TabletId::new(0x04F3, 0x4063), TabletId::new(0x04F3, 0x4068), TabletId::new(0x04F3, 0x4069)];

    struct Rng(u64);
    impl Rng {
        fn new(seed: u64) -> Self {
            Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        }
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }
    }

    /// The real `multipen::HingeArbiter`, line by line.
    struct Hinge(Option<TabletId>);
    impl DigitizerArbiter for Hinge {
        fn admit(&mut self, id: TabletId, in_range: Option<bool>) -> bool {
            match self.0 {
                Some(owner) if owner == id => {
                    if in_range == Some(false) {
                        self.0 = None;
                    }
                    true
                }
                Some(_) => false,
                None => {
                    if in_range == Some(true) {
                        self.0 = Some(id);
                    }
                    true
                }
            }
        }
        fn forget(&mut self, id: TabletId) {
            if self.0 == Some(id) {
                self.0 = None;
            }
        }
        fn owner(&self) -> Option<TabletId> {
            self.0
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Call {
        Side(i32, ButtonChange, Point, Option<Instant>),
        Contact(bool, Option<Point>),
        Tap(Point),
        Entered,
        Left,
    }
    type Log = Arc<Mutex<Vec<Call>>>;

    fn shared(log: &Log) -> Shared {
        let (a, b, c, d, e) = (log.clone(), log.clone(), log.clone(), log.clone(), log.clone());
        Shared {
            handlers: Handlers {
                pen_tapped: Box::new(move |p| a.lock().unwrap().push(Call::Tap(p))),
                pen_contact_changed: Box::new(move |on, p| b.lock().unwrap().push(Call::Contact(on, p))),
                pen_moved: Box::new(|_| {}),
                pen_data_changed: Box::new(|_| {}),
                pen_entered_range: Box::new(move || c.lock().unwrap().push(Call::Entered)),
                pen_left_range: Box::new(move || d.lock().unwrap().push(Call::Left)),
                side_button_changed: Box::new(move |i, ch, p, at| e.lock().unwrap().push(Call::Side(i, ch, p, Some(at)))),
                status_changed: Box::new(|_| {}),
            },
            pen: Mutex::default(),
            usable: AtomicBool::new(true),
            status: Mutex::new(HashMap::new()),
        }
    }

    fn layout() -> PenReportLayout {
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
            max_y: 10000.0,
            pressure_offset: None,
            max_pressure: 0,
            in_range_mask: 0x20,
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        /// `len` 6 is whole; less than 2 carries nothing, 2..6 only the status byte.
        Rep { d: usize, bits: u8, x: u8, mapped: bool, bad_id: bool, len: usize },
        Resume,
        Death(usize),
        ArbOff,
        ArbOn,
    }

    fn point_of(d: usize, x: u8) -> Point {
        Point::new(x as i32 + d as i32 * 1000, x as i32)
    }

    #[allow(clippy::too_many_arguments)]
    fn feed(shared: &Shared, state: &Mutex<DigitizerState>, d: usize, bits: u8, x: u8, mapped: bool, bad_id: bool, len: usize, at: Instant) {
        let full = [if bad_id { 8 } else { 7 }, bits, x, 0, x, 0];
        let map = |x: i32, _y: i32| mapped.then(|| point_of(d, x as u8));
        shared.take_report(state, &full[..len], &map, at, &mut Vec::new());
    }

    fn random_op(rng: &mut Rng, n: usize, last: &mut [u8; 3], extras: bool) -> Op {
        let d = rng.below(n as u64) as usize;
        match rng.below(100) {
            0..=2 => Op::Resume,
            3..=6 => Op::Death(d),
            7..=8 if extras => Op::ArbOff,
            9..=10 if extras => Op::ArbOn,
            _ => {
                // Levels persist: flip one bit now and then.
                for bit in [0x01u8, 0x02, 0x04, 0x10, 0x20] {
                    let p = match bit {
                        0x20 => 18,
                        0x10 => 4,
                        0x01 => 12,
                        _ => 22,
                    };
                    if rng.chance(p) {
                        last[d] ^= bit;
                    }
                }
                Op::Rep {
                    d,
                    bits: last[d],
                    x: if rng.chance(6) { 0 } else { 1 + rng.below(200) as u8 },
                    mapped: !rng.chance(10),
                    bad_id: rng.chance(3),
                    len: if rng.chance(8) { rng.below(6) as usize } else { 6 },
                }
            }
        }
    }

    fn shrink(ops: &[Op], run: &dyn Fn(&[Op]) -> Result<(), String>) -> (Vec<Op>, String) {
        let mut ops = ops.to_vec();
        let mut message = run(&ops).unwrap_err();
        let mut i = 0;
        while i < ops.len() {
            let mut shorter = ops.clone();
            shorter.remove(i);
            match run(&shorter) {
                Err(m) => {
                    ops = shorter;
                    message = m;
                    i = 0;
                }
                Ok(()) => i += 1,
            }
        }
        (ops, message)
    }

    /// Exact reference for one digitizer without an arbiter.
    fn single(ops: &[Op]) -> Result<(), String> {
        let log: Log = Arc::default();
        let shared = shared(&log);
        let state = Mutex::new(DigitizerState::new(IDS[0], layout()));
        let base = Instant::now();
        let (mut point, mut bit, mut claim, mut out) = (None::<Point>, [false; 2], [false; 2], [false; 2]);
        let (mut tip, mut in_range, mut touching, mut placed) = (false, false, false, false);
        for (step, &op) in ops.iter().enumerate() {
            let at = base + Duration::from_millis(step as u64);
            let mut want = Vec::new();
            log.lock().unwrap().clear();
            match op {
                Op::Rep { bits, x, mapped, bad_id, len, .. } => {
                    feed(&shared, &state, 0, bits, x, mapped, bad_id, len, at);
                    if !bad_id && len >= 2 {
                        if len == 6 {
                            let mut on = bits & 0x20 != 0;
                            if x != 0 {
                                point = mapped.then(|| point_of(0, x));
                                on &= mapped;
                            }
                            if on && !in_range {
                                want.push(Call::Entered);
                            }
                            if !on && in_range {
                                want.push(Call::Left);
                            }
                            in_range = on;
                        }
                        let now_tip = bits & 0x11 != 0;
                        if now_tip && (!touching || (point.is_some() && !placed)) {
                            touching = true;
                            placed |= point.is_some();
                            want.push(Call::Contact(true, point));
                        }
                        for b in 0..2 {
                            let down = bits & (2 << b) != 0;
                            if down != bit[b] {
                                bit[b] = down;
                                claim[b] = down && point.is_some();
                            }
                            if let (true, false, Some(place)) = (claim[b], out[b], point) {
                                out[b] = true;
                                want.push(Call::Side(b as i32, ButtonChange::Down, place, Some(at)));
                            } else if !claim[b] && out[b] {
                                out[b] = false;
                                want.push(Call::Side(b as i32, ButtonChange::Up, point.unwrap_or_default(), None));
                            }
                        }
                        if !now_tip && tip {
                            if let Some(p) = point {
                                want.push(Call::Tap(p));
                            }
                            if touching {
                                want.push(Call::Contact(false, None));
                            }
                            touching = false;
                            placed = false;
                        }
                        tip = now_tip;
                    }
                }
                Op::Resume | Op::Death(_) => {
                    let gone = matches!(op, Op::Death(_));
                    if !gone {
                        shared.reset_range();
                        shared.forget_all(&[IDS[0]]);
                        if in_range {
                            want.push(Call::Left);
                            in_range = false;
                        }
                    }
                    shared.take_release(&state, gone, &mut Vec::new());
                    for (b, was_down) in out.into_iter().enumerate() {
                        if was_down {
                            want.push(Call::Side(b as i32, ButtonChange::Cancelled, point.unwrap_or_default(), None));
                        }
                    }
                    (bit, claim, out) = ([false; 2], [false; 2], [false; 2]);
                    if tip && touching {
                        want.push(Call::Contact(false, None));
                    }
                    (tip, touching, placed) = (false, false, false);
                    if in_range {
                        want.push(Call::Left);
                        in_range = false;
                    }
                }
                Op::ArbOff | Op::ArbOn => {}
            }
            let got: Vec<Call> = log
                .lock()
                .unwrap()
                .iter()
                .map(|&c| match c {
                    Call::Side(i, ch, p, _) if ch != ButtonChange::Down => Call::Side(i, ch, p, None),
                    c => c,
                })
                .collect();
            if got != want {
                return Err(format!("step {step} {op:?}: got {got:?} want {want:?}"));
            }
        }
        Ok(())
    }

    /// The invariants (a)-(h) for `n` digitizers behind the hinge arbiter.
    fn invariants(n: usize, ops: &[Op], stats: &std::cell::Cell<u32>) -> Result<(), String> {
        let log: Log = Arc::default();
        let shared = shared(&log);
        shared.pen().arbiter = Some(Box::new(Hinge(None)));
        let states: Vec<_> = (0..n).map(|d| Mutex::new(DigitizerState::new(IDS[d], layout()))).collect();
        let base = Instant::now();
        let mut point = [None::<Point>; 3];
        let mut bit = [[false; 2]; 3];
        let mut tip = [false; 3];
        // The latest report of the digitizer had no point: its claim has no place.
        let mut unplaced = [false; 3];
        let mut range = [false; 3];
        let (mut since, mut out) = ([false; 2], [false; 2]);
        // 0 no contact, 1 true without place, 2 true with place
        let mut contact = 0;
        let mut sources: Vec<(usize, Point, Instant)> = Vec::new();
        for (step, &op) in ops.iter().enumerate() {
            let at = base + Duration::from_millis(step as u64);
            let fail = |why: &str, got: &[Call]| Err(format!("{why} at step {step} {op:?}; calls {got:?}"));
            log.lock().unwrap().clear();
            let had = range.iter().any(|&r| r);
            let (mut entered, mut released, mut tapper, mut owner_before) = (false, false, None, None);
            match op {
                Op::Rep { d, bits, x, mapped, bad_id, len } => {
                    owner_before = shared.pen().arbiter.as_ref().and_then(|a| a.owner());
                    feed(&shared, &states[d], d, bits, x, mapped, bad_id, len, at);
                    if !bad_id && len >= 2 {
                        if len == 6 {
                            let mut on = bits & 0x20 != 0;
                            if x != 0 {
                                point[d] = mapped.then(|| point_of(d, x));
                                on &= mapped;
                            }
                            entered = on && !range[d];
                            range[d] = on;
                        }
                        unplaced[d] = point[d].is_none();
                        for b in 0..2 {
                            bit[d][b] = bits & (2 << b) != 0;
                            since[b] |= bit[d][b];
                            if let (true, Some(p)) = (bit[d][b], point[d]) {
                                sources.push((b, p, at));
                            }
                        }
                        if tip[d] && bits & 0x11 == 0 {
                            tapper = Some(d);
                        }
                        tip[d] = bits & 0x11 != 0;
                    }
                }
                Op::Resume => {
                    released = true;
                    shared.reset_range();
                    shared.forget_all(&IDS[..n]);
                    for s in &states {
                        shared.take_release(s, false, &mut Vec::new());
                    }
                    (bit, tip, range) = ([[false; 2]; 3], [false; 3], [false; 3]);
                }
                Op::Death(d) => {
                    released = true;
                    shared.take_release(&states[d], true, &mut Vec::new());
                    (bit[d], tip[d], range[d]) = ([false; 2], false, false);
                }
                Op::ArbOff => shared.pen().arbiter = None,
                Op::ArbOn => shared.pen().arbiter = Some(Box::new(Hinge(None))),
            }
            let got = log.lock().unwrap().clone();
            for &call in &got {
                match call {
                    Call::Side(i, ch, p, t) => {
                        let b = i as usize;
                        if ch == ButtonChange::Down {
                            if out[b] {
                                return fail("(a) Down twice", &got);
                            }
                            if released {
                                return fail("(d) Down from a release", &got);
                            }
                            if !since[b] && !(0..n).any(|d| bit[d][b]) {
                                return fail("(b) Down nobody reported", &got);
                            }
                            let bare = (0..n).any(|d| bit[d][b] && unplaced[d]) && t == Some(at);
                            if !bare && !sources.iter().any(|&(sb, sp, st)| sb == b && sp == p && Some(st) == t) {
                                return fail("(h) Down point/time", &got);
                            }
                            out[b] = true;
                        } else {
                            if !out[b] {
                                return fail("(a) release without Down", &got);
                            }
                            if released != (ch == ButtonChange::Cancelled) {
                                return fail("(d) wrong kind of release", &got);
                            }
                            out[b] = false;
                            since[b] = false;
                        }
                    }
                    Call::Contact(on, p) => {
                        let next = match (on, p) {
                            (false, _) => 0,
                            (true, None) => 1,
                            (true, Some(_)) => 2,
                        };
                        if (next == 0 && contact == 0) || (next != 0 && next <= contact) {
                            // A second placed touch-down is allowed once the first digitizer lifted.
                            if !(next == 2 && contact == 2) {
                                return fail("(f) contact sequence", &got);
                            }
                            stats.set(stats.get() + 1);
                        }
                        contact = next;
                    }
                    Call::Tap(_) => {
                        let ok = tapper.is_some_and(|d| owner_before.is_none_or(|o| o == IDS[d]));
                        if !ok {
                            return fail("(g) tap", &got);
                        }
                    }
                    Call::Entered | Call::Left => {}
                }
            }
            let has = range.iter().any(|&r| r);
            let lefts = got.iter().filter(|c| **c == Call::Left).count();
            if lefts != usize::from(had && !has) {
                return fail("(e) left", &got);
            }
            if got.contains(&Call::Entered) != entered {
                return fail("(e) entered", &got);
            }
            for b in 0..2 {
                if out[b] && !(0..n).any(|d| bit[d][b]) {
                    return fail("(c) stuck button", &got);
                }
            }
            if contact != 0 && !tip.iter().any(|&t| t) {
                return fail("(f) contact stuck", &got);
            }
        }
        Ok(())
    }

    fn drive(n: usize, extras: bool, sequences: u64, run: &dyn Fn(&[Op]) -> Result<(), String>) {
        for seed in 0..sequences {
            let mut rng = Rng::new(seed);
            let mut last = [0x20u8; 3];
            let steps = 5 + rng.below(36) as usize;
            let ops: Vec<Op> = (0..steps).map(|_| random_op(&mut rng, n, &mut last, extras)).collect();
            if run(&ops).is_err() {
                let (short, message) = shrink(&ops, run);
                panic!("seed {seed}: {message}\n seed shortest {short:?}");
            }
        }
    }

    #[test]
    fn one_digitizer_matches_the_edge_detector() {
        drive(1, false, 1_500, &single);
    }

    #[test]
    fn two_digitizers_keep_the_invariants() {
        let second = std::cell::Cell::new(0);
        drive(2, false, 1_500, &|ops| invariants(2, ops, &second));
        println!("seed second placed touch-downs: {}", second.get());
    }

    #[test]
    fn three_digitizers_keep_the_invariants() {
        let second = std::cell::Cell::new(0);
        drive(3, false, 800, &|ops| invariants(3, ops, &second));
    }

    #[test]
    fn arbiter_removed_and_set_keeps_the_invariants() {
        let second = std::cell::Cell::new(0);
        drive(2, true, 1_200, &|ops| invariants(2, ops, &second));
    }

    /// One real pen over two overlapping screens, each digitizer sampling it `lag` steps late.
    #[test]
    fn a_physical_pen_over_the_hinge() {
        let mut differ = [0u32; 3];
        let mut split_holds = 0;
        let mut shortest: [Option<(usize, u64, String)>; 3] = [None, None, None];
        // Extra presses raised by a report that says the pen left (bits 0) or by one that says "up".
        const CASES: u64 = 1_000;
        for seed in 0..CASES {
            let mut rng = Rng::new(seed ^ 0xABCD);
            let lag = [rng.below(4) as usize, rng.below(4) as usize];
            let steps = 20 + rng.below(60) as usize;
            let (mut x, mut v) = (rng.below(201) as i32, 4i32);
            let (mut down, mut hold) = (false, 6u64);
            let mut truth = Vec::new();
            let mut presses = 0;
            let mut nth = Vec::new();
            for t in 0..steps + 12 {
                if rng.chance(15) {
                    v = rng.below(13) as i32 - 6;
                }
                x = (x + v).clamp(0, 200);
                if hold > 0 {
                    hold -= 1;
                } else if t < steps && (down || t + 8 <= steps) {
                    down = !down;
                    presses += u32::from(down);
                    // A person holds a button far longer than the digitizers lag (8+ samples).
                    hold = if down { 8 + rng.below(30) } else { 8 + rng.below(12) };
                }
                if t >= steps {
                    down = false;
                }
                truth.push((x, down));
                nth.push(presses);
            }
            let log: Log = Arc::default();
            let shared = shared(&log);
            shared.pen().arbiter = Some(Box::new(Hinge(None)));
            let states = [Mutex::new(DigitizerState::new(IDS[0], layout())), Mutex::new(DigitizerState::new(IDS[1], layout()))];
            let mut seen = [false; 2];
            let mut trace = String::new();
            let (mut splits, mut cut_at) = (0u32, None);
            let base = Instant::now();
            for t in 0..truth.len() {
                let first = rng.below(2) as usize;
                for d in [first, 1 - first] {
                    let (x, down) = truth[t.saturating_sub(lag[d])];
                    let visible = if d == 0 { x <= 120 } else { x >= 80 };
                    if !visible && !seen[d] {
                        continue;
                    }
                    seen[d] = visible;
                    let bits = if visible { 0x20 | if down { 2 } else { 0 } } else { 0 };
                    let before = log.lock().unwrap().len();
                    feed(&shared, &states[d], d, bits, 1 + x as u8, true, false, 6, base + Duration::from_millis(t as u64));
                    let new: Vec<_> = log.lock().unwrap()[before..]
                        .iter()
                        .filter_map(|c| match c {
                            Call::Side(_, ch, ..) => Some(*ch),
                            _ => None,
                        })
                        .collect();
                    let of = nth[t.saturating_sub(lag[d])];
                    for change in &new {
                        if *change == ButtonChange::Up {
                            // The owner leaves while the button is truly held.
                            cut_at = (bits == 0 && down).then_some(of);
                        } else if cut_at.take() == Some(of) {
                            splits += 1;
                        }
                    }
                    trace += &format!("t{t} {}:x{x} {bits:02x} {new:?}; ", ['A', 'B'][d]);
                }
            }
            let calls = log.lock().unwrap().clone();
            let downs = calls.iter().filter(|c| matches!(c, Call::Side(_, ButtonChange::Down, ..))).count() as u32;
            let ups = calls.iter().filter(|c| matches!(c, Call::Side(_, ButtonChange::Up, ..))).count() as u32;
            let class = if downs < presses {
                Some(0)
            } else if downs > presses + splits {
                Some(1)
            } else if ups != downs {
                Some(2)
            } else {
                None
            };
            split_holds += splits;
            if let Some(class) = class {
                differ[class] += 1;
                if shortest[class].as_ref().is_none_or(|s| trace.len() < s.0) {
                    shortest[class] = Some((trace.len(), seed, format!("steps {}", steps)));
                    shortest[class] = Some((trace.len(), seed, format!("lag {lag:?} true presses {presses} downs {downs} ups {ups}: {trace}")));
                }
            }
        }
        for (class, case) in shortest.iter().enumerate() {
            if let Some((_, seed, text)) = case {
                let cut: Vec<&str> = text.split("; ").collect();
                println!("seed {seed} class {class}: {}", cut.iter().take(24).copied().collect::<Vec<_>>().join("; "));
            }
        }
        println!("seed [lost, extra, unreleased] of {CASES}: {differ:?}, holds split by the leaving owner: {split_holds}");
        // Extra presses (a press the lagging digitizer has not seen yet when the owner leaves is
        // released and pressed again) are only counted: without a delay nothing can tell.
        assert_eq!(differ, [0; 3], "seed: lost, extra or unreleased");
    }

    #[test]
    fn random_bytes_and_layouts_never_panic() {
        for seed in 0..2_000u64 {
            let mut rng = Rng::new(seed ^ 0x5555);
            let mut l = layout();
            l.report_id = if rng.chance(30) { 0 } else { 7 };
            l.status_byte_offset = rng.below(65) as _;
            l.x_offset = rng.below(65) as _;
            l.y_offset = rng.below(65) as _;
            l.pressure_offset = rng.chance(50).then(|| rng.below(65) as _);
            l.in_range_mask = rng.next() as u8;
            l.button0_mask = rng.next() as u8;
            l.button1_mask = rng.next() as u8;
            l.tip_mask = rng.next() as u8;
            let sizes = [0.0, 1e-300, 1.0, 65535.0, 1e300, f64::NAN];
            l.max_x = sizes[rng.below(6) as usize];
            l.max_y = sizes[rng.below(6) as usize];
            let mapping = crate::pen_screen_mapper::PenMapping { left: -5000, top: 0, width: rng.below(3) as i32 * 4000, height: 1000, orientation: 1 + rng.below(4) as u32 };
            let map = |x: i32, y: i32| Some(mapping.to_screen(x, y, l.max_x, l.max_y));
            let mut state = DigitizerState::new(IDS[0], l);
            let log: Log = Arc::default();
            let shared = shared(&log);
            let mutex = Mutex::new(DigitizerState::new(IDS[0], l));
            for _ in 0..20 {
                let len = rng.below(71) as usize;
                let fill = rng.below(3);
                let mut report: Vec<u8> = (0..len).map(|_| if fill == 0 { 0xFF } else { rng.next() as u8 }).collect();
                if let Some(first) = report.first_mut() {
                    if rng.chance(70) {
                        *first = 7;
                    }
                }
                state.process_report(&report, &map, &mut Vec::new());
                shared.take_report(&mutex, &report, &map, Instant::now(), &mut Vec::new());
            }
        }
    }

    // The next two show the open finding H-1 of the bug hunt of 2026-12-24: one click at the hinge gives two
    // actions when the second digitizer is later than the click lasts. The "HINGE" trace of real clicks at the
    // hinge would settle it: it shows whether the lag is ever that long.

    /// One click, seen by the non-owner a sample late, as the pen leaves the owner: two presses.
    #[test]
    #[ignore = "open finding H-1: needs the HINGE trace of real clicks to show whether the lag is that long"]
    fn defect_late_claim_after_the_owners_release() {
        let log: Log = Arc::default();
        let shared = shared(&log);
        shared.pen().arbiter = Some(Box::new(Hinge(None)));
        let (a, b) = (Mutex::new(DigitizerState::new(IDS[0], layout())), Mutex::new(DigitizerState::new(IDS[1], layout())));
        let f = |s: &Mutex<DigitizerState>, d: usize, bits: u8| feed(&shared, s, d, bits, 100, true, false, 6, Instant::now());
        f(&a, 0, 0x20);
        f(&b, 1, 0x20);
        f(&a, 0, 0x22); // the click as the owner sees it
        f(&a, 0, 0x20);
        f(&b, 1, 0x22); // the same click, a sample late: not void, nothing to void at the release
        f(&a, 0, 0x00); // the pen leaves the owner
        f(&b, 1, 0x20);
        let changes: Vec<ButtonChange> = log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|c| match c {
                Call::Side(_, change, ..) => Some(*change),
                _ => None,
            })
            .collect();
        assert_eq!(changes, [ButtonChange::Down, ButtonChange::Up], "seed none (fixed sequence): one click");
    }

    /// The other digitizer's reader is late by a whole click: its queue is read when the owner has left.
    #[test]
    #[ignore = "open finding H-1: needs the HINGE trace of real clicks to show whether the lag is that long"]
    fn defect_late_backlog_after_the_owner_left() {
        let log: Log = Arc::default();
        let shared = shared(&log);
        shared.pen().arbiter = Some(Box::new(Hinge(None)));
        let (a, b) = (Mutex::new(DigitizerState::new(IDS[0], layout())), Mutex::new(DigitizerState::new(IDS[1], layout())));
        let f = |s: &Mutex<DigitizerState>, d: usize, bits: u8| feed(&shared, s, d, bits, 100, true, false, 6, Instant::now());
        for bits in [0x20, 0x22, 0x20, 0x00] {
            f(&a, 0, bits);
        }
        for bits in [0x20, 0x22, 0x20, 0x00] {
            f(&b, 1, bits);
        }
        let downs = log.lock().unwrap().iter().filter(|c| matches!(c, Call::Side(_, ButtonChange::Down, ..))).count();
        assert_eq!(downs, 1, "seed none (fixed sequence): one click");
    }
}
