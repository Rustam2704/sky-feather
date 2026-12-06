//! Translation of `RawButtonReader.cs`.
//!
//! Reads the active pen's digitizer reports and turns them into position, tip,
//! side-button and live-data events. This is the single input path for the
//! whole app; nothing else opens the HID device directly.
//!
//! The Windows Raw Input path becomes Linux hidraw: `/dev/hidrawN` delivers the
//! same raw input reports (byte 0 = report id), one report per `read()`. Which
//! nodes to read and how to decode each report is supplied per pen through
//! [`RawButtonReader::configure`] as a list of hidraw nodes and a
//! [`PenReportLayout`]; reports are parsed at the offsets and masks the layout
//! describes.

use crate::pen_screen_mapper;
use sky_feather_base::localization::t;
use sky_feather_base::pens::PenReportLayout;
use sky_feather_base::{log, PenSample, Point};
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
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
    /// Pen moved while hovering.
    pub pen_moved: Box<dyn Fn(Point) + Send + Sync>,
    pub pen_data_changed: Box<dyn Fn(PenData) + Send + Sync>,
    /// The full decoded pen state from the same stream. Used to dismiss the
    /// radial menu when the pen leaves range.
    pub pen_changed: Box<dyn Fn(PenSample) + Send + Sync>,
    pub side_button_changed: Box<dyn Fn(i32, bool, Point) + Send + Sync>,
    pub status_changed: Box<dyn Fn(String) + Send + Sync>,
}

/// What one report produced; collected under the state lock and dispatched
/// after it is released, so a handler may call [`RawButtonReader::last_pen_point`].
enum Event {
    PenMoved(Point),
    PenData(PenData),
    PenChanged(PenSample),
    SideButton(i32, bool, Point),
    PenTapped(Point),
}

struct State {
    // Which layout to parse — set from the active pen's profile by `configure`;
    // until then no report is parsed.
    layout: Option<PenReportLayout>,
    button0: bool,
    button1: bool,
    tip: bool,
    moved_x: i32,
    moved_y: i32,
    /// The pen's latest position, mapped to the desktop. It is taken from the
    /// raw report, not from the OS pointer events, because the menu must open at
    /// the pen even while the pen hovers over another application.
    last_pen_point: Option<Point>,
}

impl State {
    fn reset_input(&mut self, events: &mut Vec<Event>) {
        self.release_buttons(events);
        self.tip = false;
        self.moved_x = i32::MIN;
        self.moved_y = i32::MIN;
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

    fn update_pen_point(&mut self, x: i32, y: i32, events: &mut Vec<Event>) {
        if x == 0 && y == 0 {
            return;
        }
        let Some(layout) = &self.layout else { return };
        let point = pen_screen_mapper::map(x, y, layout.max_x, layout.max_y);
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
        if !down {
            if let Some(point) = self.last_pen_point {
                events.push(Event::PenTapped(point));
            }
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

    /// Decodes one report (the loop body of the original's WndProc).
    fn process_report(&mut self, report: &[u8], events: &mut Vec<Event>) {
        let Some(layout) = self.layout else { return };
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
            self.update_pen_point(x, y, events);
            events.push(Event::PenData(PenData {
                x,
                y,
                pressure,
                max_pressure: layout.max_pressure,
            }));
            events.push(Event::PenChanged(PenSample {
                x,
                y,
                pressure,
                tip: bits & layout.tip_mask != 0,
                barrel: bits & layout.button1_mask != 0,
                eraser: false,
                barrel2: false,
                invert: false,
                in_range: bits & layout.in_range_mask != 0,
                tilt_x: 0,
                tilt_y: 0,
                scan_time: 0,
            }));
        }
        self.update_buttons(bits & layout.button0_mask != 0, bits & layout.button1_mask != 0, events);
        self.update_tip(bits & layout.tip_mask != 0, events);
    }
}

struct Shared {
    handlers: Handlers,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn dispatch(&self, events: &mut Vec<Event>) {
        let handlers = &self.handlers;
        for event in events.drain(..) {
            match event {
                Event::PenMoved(point) => (handlers.pen_moved)(point),
                Event::PenData(data) => (handlers.pen_data_changed)(data),
                Event::PenChanged(sample) => (handlers.pen_changed)(sample),
                Event::SideButton(index, down, point) => (handlers.side_button_changed)(index, down, point),
                Event::PenTapped(point) => (handlers.pen_tapped)(point),
            }
        }
    }

    fn release_buttons(&self) {
        let mut events = Vec::new();
        self.state().release_buttons(&mut events);
        self.dispatch(&mut events);
    }
}

/// The running reader threads of one `configure` call. Dropping the write end
/// of the stop pipe wakes every thread's `poll`; the threads are then joined.
struct Running {
    nodes: Vec<PathBuf>,
    layout: PenReportLayout,
    stop: Option<PipeWriter>,
    threads: Vec<JoinHandle<()>>,
}

impl Running {
    fn stop(mut self) {
        drop(self.stop.take());
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

pub struct RawButtonReader {
    shared: Arc<Shared>,
    running: Mutex<Option<Running>>,
}

impl RawButtonReader {
    pub fn new(handlers: Handlers) -> Self {
        let state = State {
            layout: None,
            button0: false,
            button1: false,
            tip: false,
            moved_x: i32::MIN,
            moved_y: i32::MIN,
            last_pen_point: None,
        };
        Self {
            shared: Arc::new(Shared { handlers, state: Mutex::new(state) }),
            running: Mutex::new(None),
        }
    }

    /// Binds the reader to the active pen: which hidraw nodes to read and the
    /// layout to parse them by. Stops the previous reader threads, resets the
    /// button/tip/movement state, starts one thread per node. Safe to call at
    /// any time (e.g. on hotplug).
    pub fn configure(&self, nodes: Vec<PathBuf>, layout: PenReportLayout) {
        let mut running = self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Nothing to do when the same nodes are already being read by the same layout:
        // a hot-plug of some other HID device must not restart the pen's readers (and
        // lose the state of a pen that is touching the screen).
        let unchanged = running.as_ref().is_some_and(|current| {
            current.nodes == nodes && current.layout == layout && current.threads.iter().all(|thread| !thread.is_finished())
        });
        if unchanged {
            return;
        }
        if let Some(previous) = running.take() {
            previous.stop();
        }
        let mut events = Vec::new();
        {
            let mut state = self.shared.state();
            state.layout = Some(layout);
            state.reset_input(&mut events);
        }
        self.shared.dispatch(&mut events);
        let (stop_reader, stop_writer) = match std::io::pipe() {
            Ok(pair) => pair,
            Err(err) => {
                log::write_err("RAW-PEN", "Could not create the stop pipe", &err);
                (self.shared.handlers.status_changed)(t("ButtonsRegisterFailed"));
                return;
            }
        };
        let mut threads = Vec::new();
        for node in &nodes {
            let node = node.clone();
            let stop = match stop_reader.try_clone() {
                Ok(stop) => stop,
                Err(err) => {
                    log::write_err("RAW-PEN", "Could not clone the stop pipe", &err);
                    continue;
                }
            };
            let shared = Arc::clone(&self.shared);
            threads.push(std::thread::spawn(move || read_node(&shared, &node, stop)));
        }
        *running = Some(Running { nodes, layout, stop: Some(stop_writer), threads });
    }

    /// The pen's latest position on the desktop.
    pub fn last_pen_point(&self) -> Option<Point> {
        self.shared.state().last_pen_point
    }
}

impl Drop for RawButtonReader {
    fn drop(&mut self) {
        let running = self.running.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(running) = running.take() {
            running.stop();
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

/// One reader thread: opens the node read-only and feeds every report to the
/// shared state machine until stopped or the device goes away.
fn read_node(shared: &Shared, node: &PathBuf, stop: PipeReader) {
    let mut file = match File::open(node) {
        Ok(file) => file,
        Err(err) => {
            log::write("RAW-PEN", &format!("Could not open hidraw node {}: {err}", node.display()));
            (shared.handlers.status_changed)(t("ButtonsRegisterFailed"));
            return;
        }
    };
    log::write("RAW-PEN", &format!("Reading hidraw node {}", node.display()));
    (shared.handlers.status_changed)(t("ButtonsRawInput"));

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
                shared.state().process_report(&buffer[..length], &mut events);
                shared.dispatch(&mut events);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => {
                log::write_err("RAW-PEN", &format!("read failed on {}", node.display()), &err);
                break;
            }
        }
    }
    shared.release_buttons();
}
