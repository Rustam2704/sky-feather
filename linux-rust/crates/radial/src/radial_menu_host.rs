//! Translation of `RadialMenuHost.cs`.
//!
//! Runs the radial menu on its own dedicated thread with its own event loop, the
//! way the Wacom service does (its symbols expose CRadialMenu / CCursorOverlay each
//! with a RadialMenuMsgPump / CursorOverlayMsgPump). Keeping the overlay off the
//! main thread means the high-rate HID processing there can never stall the
//! menu's rendering or input, which was the remaining source of laggy / "every
//! other tap" behaviour.
//!
//! Every public method is safe to call from any thread, including the HID reader
//! thread directly, because the work is marshalled onto this host's event loop
//! (the dispatcher's `BeginInvoke` is a `calloop::channel`). The `RadialWindow`
//! instance is only ever touched on that loop, so its state needs no locking.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use sky_feather_base::health::{self, Problem};
use sky_feather_base::{log, Config, Point};
use smithay_client_toolkit::reexports::calloop::{
    channel::{self, Channel, Event, Sender},
    EventLoop, LoopSignal,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::Connection;

use crate::radial_window::RadialWindow;

/// The work the host thread is asked to do (the lambdas given to `Post`).
enum Command {
    /// `Show(point, stamp)`: `stamp` is the host sequence number taken when the gesture that
    /// asks for the menu began (see `RadialMenuHost::stamp`).
    Show(Point, u64),
    Tap(Point),
    /// The pen began (true) or stopped touching the screen, and where it began when that
    /// is known.
    Contact(bool, Option<Point>),
    Close,
    Refresh(Box<Config>),
    /// Work of the caller, done in this queue's order; `true`: with the menu off the screen.
    Run(Owed, bool),
    Shutdown,
}

/// An action that is owed to its caller: it runs when the host thread reaches it, or when
/// the command is discarded unread (the thread ended before that, or had ended already), so
/// that a release is never lost.
struct Owed(Option<Box<dyn FnOnce() + Send>>);

impl Owed {
    fn run(&mut self) {
        if let Some(action) = self.0.take() {
            action();
        }
    }
}

impl Drop for Owed {
    fn drop(&mut self) {
        self.run();
    }
}

/// The host thread and the channel into its event loop.
struct Worker {
    sender: Sender<Command>,
    thread: Option<JoinHandle<()>>,
    /// Set by the thread once it is connected and serving its loop (a thread still
    /// connecting may be stuck in the compositor's answer and cannot be joined).
    serving: Arc<AtomicBool>,
}

/// The order of the host's requests. A `Close` is stamped when it is asked for, and a
/// `Show` carries the stamp of the gesture it belongs to; the thread that draws the menu
/// then drops a `Show` whose gesture began before the last `Close`, whichever of the two
/// reached the channel first.
#[derive(Default)]
struct Sequence {
    /// The last number given out.
    issued: AtomicU64,
    /// The newest stamp of a `Close`.
    last_close: AtomicU64,
}

impl Sequence {
    fn next(&self) -> u64 {
        self.issued.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn closed(&self) {
        let stamp = self.next();
        self.last_close.fetch_max(stamp, Ordering::SeqCst);
    }

    /// Whether a `Show` begun at `stamp` is older than the newest `Close`: the pen left
    /// range after the button went down, so the menu must not appear.
    fn is_stale(&self, stamp: u64) -> bool {
        stamp < self.last_close.load(Ordering::SeqCst)
    }
}

/// Whether the pen touches the screen. The host owns it and every host thread it starts
/// reads it, so a thread started again does not believe the pen is up.
#[derive(Default)]
pub struct PenContact {
    /// The number of times the pen began or stopped touching: odd while it touches. One
    /// read tells both whether it touches and, against an earlier one, whether it has since.
    changes: AtomicU64,
}

impl PenContact {
    /// Records the state; repeating the current one changes nothing.
    pub(crate) fn set(&self, on: bool) {
        // The error is the unchanged state, not a failure.
        let _ = self.changes.try_update(Ordering::SeqCst, Ordering::SeqCst, |changes| {
            (touches(changes) != on).then_some(changes + 1)
        });
    }

    pub(crate) fn changes(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }
}

/// Whether a value read from `PenContact::changes` means that the pen touches.
fn touches(changes: u64) -> bool {
    changes % 2 == 1
}

/// Why the menu is not shown under a touching pen.
const TOUCHING: &str = "the pen touches the screen";

pub struct RadialMenuHost {
    latest_hover: Arc<AtomicU64>,
    sequence: Arc<Sequence>,
    contact: Arc<PenContact>,
    /// The configuration the current (or the next) host thread draws from.
    config: Mutex<Config>,
    worker: Mutex<Worker>,
}

impl RadialMenuHost {
    pub fn new(config: Config) -> Self {
        let latest_hover = Arc::new(AtomicU64::new(0));
        let sequence = Arc::new(Sequence::default());
        let contact = Arc::new(PenContact::default());
        let worker = start_worker(config.clone(), &latest_hover, &sequence, &contact);
        Self { latest_hover, sequence, contact, config: Mutex::new(config), worker: Mutex::new(worker) }
    }

    /// A number for "now" in the order of this host's requests. The caller takes one when
    /// the gesture that will ask for the menu begins (the button goes down) and hands it to
    /// `show_from`.
    pub fn stamp(&self) -> u64 {
        self.sequence.next()
    }

    /// Shows the already-rendered menu at a point (global logical coordinates).
    pub fn show(&self, at: Point) {
        self.show_from(self.stamp(), at);
    }

    /// Shows the menu for a gesture that began at `stamp`; if `close` was asked for after
    /// that, or the pen touches the screen, the menu is not shown.
    pub fn show_from(&self, stamp: u64, at: Point) {
        // Refused here as well as where it is applied: a touch that ends while the command
        // waits in the channel must not let through a menu asked for under it.
        if touches(self.contact.changes()) {
            log::write("RADIAL", &format!("menu not shown: {TOUCHING}"));
            return;
        }
        self.post(Command::Show(at, stamp));
    }

    /// Highlights the sector under the hovering pen.
    pub fn hover(&self, point: Point) {
        self.latest_hover.store(pack(point), Ordering::SeqCst);
    }

    /// Commits a pen tap. The window runs an action for it only when the touch it ends
    /// began on the open menu (see `contact`).
    pub fn tap(&self, point: Point) {
        self.post(Command::Tap(point));
    }

    /// The pen began (`touching`) or stopped touching the screen. A touch-down carries its
    /// point (global logical coordinates, as `tap`), or `None` while the place is not known,
    /// and then a second call may bring it. The reader makes these calls one at a time, the
    /// lift after the `tap` of the same touch.
    ///
    /// While the pen touches, a request to show the menu is refused (`show_from`, and again
    /// where it is applied). The window cancels a menu that is not yet on the screen when the
    /// pen touches; on an open one, a touch that begins beside it closes it, and only a touch
    /// that began on it can run an action.
    pub fn contact(&self, touching: bool, at: Option<Point>) {
        // Recorded before the command is queued: whatever the host thread handles first
        // already sees it.
        self.contact.set(touching);
        self.post(Command::Contact(touching, at));
    }

    pub fn close(&self) {
        // Recorded before the command is queued: a `Show` that is applied after this
        // stamp is taken already sees it, one that was applied before is closed by the command.
        self.sequence.closed();
        self.post(Command::Close);
    }

    /// Runs `action` on the host thread, after the menu has been taken down and the
    /// compositor has confirmed it: a mouse button the action presses must not land on the
    /// menu. When the host thread has ended, the action runs at once on the calling thread.
    pub fn run_clear_of_menu(&self, action: Box<dyn FnOnce() + Send>) {
        self.queue(action, true);
    }

    /// Runs `action` behind what was queued before it and leaves the menu alone (the release
    /// of a held chord must come after its press). When the host thread has ended, the action
    /// runs at once on the calling thread.
    pub fn run_in_turn(&self, action: Box<dyn FnOnce() + Send>) {
        self.queue(action, false);
    }

    fn queue(&self, action: Box<dyn FnOnce() + Send>, clear_of_menu: bool) {
        // The lock ends with this statement: a refused command runs its action when it is
        // dropped, which must not happen under the lock. No thread is started for it.
        let refused = lock(&self.worker).sender.send(Command::Run(Owed(Some(action)), clear_of_menu));
        drop(refused);
    }

    /// Rebuilds the window from the new configuration. (The original re-reads its
    /// shared `Config` object; here the caller passes the new copy.)
    pub fn refresh(&self, config: Config) {
        *lock(&self.config) = config.clone();
        self.post(Command::Refresh(Box::new(config)));
    }

    /// Hands a command to the host thread. The host owns that thread. When it has ended
    /// (the compositor was not there, its connection broke, it panicked) the failed send is
    /// where that shows; the user's next request to show the menu then starts a new thread
    /// from the current configuration, so the menu works again as soon as the compositor
    /// does. Other commands need no thread and are dropped (`queue` does not come this way:
    /// its actions are never dropped).
    fn post(&self, command: Command) {
        let mut worker = lock(&self.worker);
        let Err(mpsc::SendError(command)) = worker.sender.send(command) else { return };
        if !asks_for_new_thread(&command) {
            return;
        }
        log::write("RADIAL", "radial menu thread has ended; starting it again");
        if let Some(thread) = worker.thread.take() {
            let _ = thread.join();
        }
        *worker = start_worker(lock(&self.config).clone(), &self.latest_hover, &self.sequence, &self.contact);
        if worker.sender.send(command).is_err() {
            log::write("RADIAL", "radial menu thread could not be started; command dropped");
        }
    }
}

/// Whether a command that found no thread starts one: only the user's request to show the menu.
fn asks_for_new_thread(command: &Command) -> bool {
    matches!(command, Command::Show(..))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Starts the host thread and returns at once: the thread connects to the compositor and
/// draws the menu's tiles on its own, and what is sent to it meanwhile waits in the channel.
/// (Waiting for it here would stop the caller - the UI thread, or the pen's reader thread -
/// for as long as the compositor takes to answer.)
fn start_worker(
    config: Config, latest_hover: &Arc<AtomicU64>, sequence: &Arc<Sequence>, contact: &Arc<PenContact>,
) -> Worker {
    let (sender, commands) = channel::channel::<Command>();
    let hover = Arc::clone(latest_hover);
    let sequence = Arc::clone(sequence);
    let contact = Arc::clone(contact);
    let serving = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&serving);
    let spawned = std::thread::Builder::new()
        .name("SkyFeather.RadialMenu".to_string())
        .spawn(move || thread_main(config, hover, sequence, contact, commands, &flag));
    let thread = match spawned {
        Ok(handle) => Some(handle),
        Err(e) => {
            log::write_err("RADIAL", "cannot start the radial menu thread", &e);
            health::report(Problem::RadialMenu, format!("its thread did not start: {e}"));
            None
        }
    };
    Worker { sender, thread, serving }
}

impl Drop for RadialMenuHost {
    fn drop(&mut self) {
        let worker = self.worker.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        // A failed send means the thread has already ended.
        let _ = worker.sender.send(Command::Shutdown);
        if let Some(thread) = worker.thread.take() {
            // A thread that is serving its loop, or has ended, is joined. One still waiting for
            // the compositor cannot be asked to stop: it is left to end with the process.
            if worker.serving.load(Ordering::SeqCst) || thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

pub(crate) fn pack(point: Point) -> u64 {
    ((point.x as u32 as u64) << 32) | (point.y as u32 as u64)
}

pub(crate) fn unpack(packed: u64) -> Point {
    Point::new((packed >> 32) as u32 as i32, packed as u32 as i32)
}

/// `ThreadMain`. When the Wayland connection or the layer-shell global is unavailable, or the
/// connection breaks later, the thread ends after reporting `Problem::RadialMenu`: the host starts
/// a new one on the next request to show the menu, and the problem is cleared when a thread serves
/// its loop.
fn thread_main(
    config: Config, latest_hover: Arc<AtomicU64>, sequence: Arc<Sequence>, contact: Arc<PenContact>,
    commands: Channel<Command>, serving: &AtomicBool,
) {
    let connected = RadialWindow::connect(config, latest_hover, Arc::clone(&contact));
    let (mut window, conn, event_queue) = match connected {
        Ok(connected) => connected,
        Err(e) => return unavailable(&format!("radial menu unavailable: {e}"), &e),
    };
    let mut event_loop: EventLoop<RadialWindow> = match EventLoop::try_new() {
        Ok(event_loop) => event_loop,
        Err(e) => return unavailable("radial menu event loop", &format!("its event loop did not start: {e}")),
    };
    let signal = event_loop.get_signal();
    let handle = event_loop.handle();
    window.set_loop_handle(handle.clone());
    let connection = conn.clone();
    let wired = WaylandSource::new(conn, event_queue)
        .insert(handle.clone())
        .map_err(|e| e.to_string())
        .and_then(|_| {
            handle
                .insert_source(commands, move |event, _, window| match event {
                    Event::Msg(command) => apply(window, command, &signal, &sequence, &contact),
                    Event::Closed => signal.stop(),
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
    if let Err(e) = wired {
        return unavailable(&format!("event loop setup failed: {e}"), &format!("its event loop did not start: {e}"));
    }
    serving.store(true, Ordering::SeqCst);
    health::clear(Problem::RadialMenu);
    let result = serve(&mut event_loop, &mut window, &connection);
    serving.store(false, Ordering::SeqCst);
    if let Err(e) = result {
        log::write("RADIAL", &format!("radial menu thread ends: {e}"));
        health::report(Problem::RadialMenu, e);
    }
    // The channel's receiver goes with the loop (whose last handle is the window's) when this
    // returns: the next send fails, which is what makes `post` start a new thread.
}

/// Runs the loop until it is stopped (`Ok`) or the Wayland connection is dead (`Err`). The
/// connection is asked after every turn: `WaylandSource` drops a protocol error met while reading,
/// and the closed socket then stays readable, so the loop would turn for ever.
fn serve<D>(event_loop: &mut EventLoop<'_, D>, data: &mut D, conn: &Connection) -> Result<(), String> {
    let signal = event_loop.get_signal();
    let backend = conn.backend();
    let result = event_loop.run(None, data, |_| {
        if backend.last_error().is_some() {
            signal.stop();
        }
    });
    match backend.last_error() {
        Some(error) => Err(format!("the Wayland connection was lost: {error}")),
        None => result.map_err(|e| format!("its event loop failed: {e}")),
    }
}

/// The menu cannot be drawn: the log gets `log_text`, the problem registry the short `detail`.
fn unavailable(log_text: &str, detail: &str) {
    log::write("RADIAL", log_text);
    health::report(Problem::RadialMenu, detail);
}

/// Why a `Show` of the gesture begun at `stamp` is not carried out; `None` when it is.
fn refusal(sequence: &Sequence, stamp: u64, contacts: u64) -> Option<&'static str> {
    if touches(contacts) {
        Some(TOUCHING)
    } else if sequence.is_stale(stamp) {
        Some("the pen left range after the button went down")
    } else {
        None
    }
}

/// Executes one command on the window (the lambdas of `Show`, `Tap`, `Close`,
/// `Refresh` and `Dispose`).
fn apply(window: &mut RadialWindow, command: Command, signal: &LoopSignal, sequence: &Sequence, contact: &PenContact) {
    match command {
        Command::Show(at, stamp) => {
            // Read once: the window compares this same value when the menu appears, so no
            // touch falls between the check and the window.
            let contacts = contact.changes();
            if let Some(why) = refusal(sequence, stamp, contacts) {
                log::write("RADIAL", &format!("menu not shown: {why}"));
                return;
            }
            window.hide_menu();
            window.show_at_cursor(at, contacts);
            window.start_hover_rendering();
        }
        // The hover rendering stops only if the tap takes the menu down (`hide_menu`).
        Command::Tap(point) => window.handle_pen_tap(point),
        Command::Contact(touching, at) => window.handle_pen_contact(touching, at),
        Command::Close => {
            window.stop_hover_rendering();
            window.hide_menu();
        }
        Command::Refresh(config) => {
            window.stop_hover_rendering();
            window.rebuild(*config);
        }
        Command::Run(mut action, clear_of_menu) => {
            if clear_of_menu {
                window.stop_hover_rendering();
                window.hide_menu();
                // Also with no menu open: one closed a moment ago may still be on the screen.
                window.wait_for_compositor();
            }
            action.run();
        }
        Command::Shutdown => {
            window.stop_hover_rendering();
            window.destroy();
            signal.stop();
        }
    }
}

/// The host is shared between threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RadialMenuHost>();
};

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use smithay_client_toolkit::reexports::client::{protocol::wl_registry, Dispatch, QueueHandle};

    use super::*;

    /// The state of a client that does nothing with what it is told.
    #[derive(Debug)]
    struct Silent;

    impl Dispatch<wl_registry::WlRegistry, ()> for Silent {
        fn event(
            _: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &(), _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    #[test]
    fn a_protocol_error_ends_the_loop_instead_of_turning_it_for_ever() {
        let (client, mut server) = UnixStream::pair().expect("socket pair");
        let conn = Connection::from_socket(client).expect("connection");
        let queue = conn.new_event_queue::<Silent>();
        let _registry = conn.display().get_registry(&queue.handle(), ()); // object 2
        conn.flush().expect("flush");
        // Read the request first (header and new id), so that the close below is a plain one.
        server.read_exact(&mut [0u8; 12]).expect("get_registry");
        // wl_display.error(object 2, code 1, "test"): sender, size and opcode, the arguments.
        let mut event = Vec::new();
        for word in [1u32, 28 << 16, 2, 1, 5] {
            event.extend_from_slice(&word.to_ne_bytes());
        }
        event.extend_from_slice(b"test\0\0\0\0");
        server.write_all(&event).expect("error event");
        drop(server);

        let (done, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let mut event_loop: EventLoop<Silent> = EventLoop::try_new().expect("event loop");
            WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).expect("wayland source");
            let _ = done.send(serve(&mut event_loop, &mut Silent, &conn));
        });
        let result = ended.recv_timeout(Duration::from_secs(10)).expect("the loop is still turning");
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn a_show_that_began_before_the_last_close_is_stale() {
        let sequence = Sequence::default();
        let pressed = sequence.next();
        sequence.closed(); // the pen left range after the press...
        assert!(sequence.is_stale(pressed)); // ...so the late Show of that press is dropped
        let pressed_again = sequence.next();
        assert!(!sequence.is_stale(pressed_again));
    }

    #[test]
    fn a_show_with_no_close_is_never_stale() {
        let sequence = Sequence::default();
        assert!(!sequence.is_stale(sequence.next()));
    }

    #[test]
    fn the_menu_opens_only_for_a_pen_above_the_screen() {
        let sequence = Sequence::default();
        let contact = PenContact::default();
        assert!(refusal(&sequence, sequence.next(), contact.changes()).is_none());
        contact.set(true);
        assert!(refusal(&sequence, sequence.next(), contact.changes()).is_some());
        contact.set(false);
        assert!(refusal(&sequence, sequence.next(), contact.changes()).is_none());
    }

    #[test]
    fn repeating_the_contact_state_changes_nothing() {
        let contact = PenContact::default();
        contact.set(false);
        assert_eq!(contact.changes(), 0);
        contact.set(true);
        let down = contact.changes();
        contact.set(true);
        assert_eq!(contact.changes(), down);
    }

    #[test]
    fn a_touch_and_lift_between_two_reads_is_seen() {
        let contact = PenContact::default();
        let before = contact.changes();
        contact.set(true);
        contact.set(false);
        assert_ne!(contact.changes(), before);
        assert!(!touches(contact.changes()));
    }

    #[test]
    fn a_new_reader_of_the_contact_sees_the_current_state() {
        let contact = Arc::new(PenContact::default());
        contact.set(true);
        let started_later = Arc::clone(&contact);
        assert!(touches(started_later.changes()));
    }

    #[test]
    fn an_older_close_does_not_lower_the_newest_one() {
        let sequence = Sequence::default();
        let pressed = sequence.next();
        sequence.closed();
        sequence.closed();
        assert!(sequence.is_stale(pressed));
        assert!(sequence.last_close.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn only_a_show_starts_a_new_thread() {
        assert!(asks_for_new_thread(&Command::Show(Point::new(0, 0), 1)));
        assert!(!asks_for_new_thread(&Command::Close));
        assert!(!asks_for_new_thread(&Command::Contact(true, Some(Point::new(0, 0)))));
        assert!(!asks_for_new_thread(&Command::Tap(Point::new(0, 0))));
        assert!(!asks_for_new_thread(&Command::Refresh(Box::default())));
        assert!(!asks_for_new_thread(&Command::Run(Owed(None), true)));
        assert!(!asks_for_new_thread(&Command::Shutdown));
    }

    /// A host with no thread of its own, and the receiving end of its channel.
    fn host_without_thread() -> (RadialMenuHost, Channel<Command>) {
        let (sender, commands) = channel::channel::<Command>();
        let worker = Worker { sender, thread: None, serving: Arc::default() };
        let host = RadialMenuHost {
            latest_hover: Arc::default(),
            sequence: Arc::default(),
            contact: Arc::default(),
            config: Mutex::default(),
            worker: Mutex::new(worker),
        };
        (host, commands)
    }

    /// An action that notes its `name` in `ran`.
    fn noting(ran: &Arc<Mutex<Vec<&'static str>>>, name: &'static str) -> Box<dyn FnOnce() + Send> {
        let ran = Arc::clone(ran);
        Box::new(move || lock(&ran).push(name))
    }

    #[test]
    fn with_the_thread_gone_an_action_runs_at_once_in_order() {
        let (host, commands) = host_without_thread();
        drop(commands);
        let ran = Arc::default();
        host.run_clear_of_menu(noting(&ran, "press"));
        assert_eq!(*lock(&ran), ["press"]);
        host.run_in_turn(noting(&ran, "release"));
        assert_eq!(*lock(&ran), ["press", "release"]);
    }

    #[test]
    fn actions_queued_to_a_thread_that_ends_before_them_still_run_in_order() {
        let (host, commands) = host_without_thread();
        let ran = Arc::default();
        host.run_clear_of_menu(noting(&ran, "press"));
        host.run_in_turn(noting(&ran, "release"));
        assert!(lock(&ran).is_empty());
        drop(commands);
        assert_eq!(*lock(&ran), ["press", "release"]);
    }
}
