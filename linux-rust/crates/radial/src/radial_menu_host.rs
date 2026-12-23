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

use crate::radial_window::RadialWindow;

/// The work the host thread is asked to do (the lambdas given to `Post`).
enum Command {
    /// `Show(point, stamp)`: `stamp` is the host sequence number taken when the gesture that
    /// asks for the menu began (see `RadialMenuHost::stamp`).
    Show(Point, u64),
    Tap(Point),
    /// The pen began (true) or stopped touching the screen.
    Contact(bool),
    Close,
    Refresh(Box<Config>),
    Shutdown,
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

pub struct RadialMenuHost {
    latest_hover: Arc<AtomicU64>,
    sequence: Arc<Sequence>,
    /// The configuration the current (or the next) host thread draws from.
    config: Mutex<Config>,
    worker: Mutex<Worker>,
}

impl RadialMenuHost {
    pub fn new(config: Config) -> Self {
        let latest_hover = Arc::new(AtomicU64::new(0));
        let sequence = Arc::new(Sequence::default());
        let worker = start_worker(config.clone(), &latest_hover, &sequence);
        Self { latest_hover, sequence, config: Mutex::new(config), worker: Mutex::new(worker) }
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
    /// that, the menu is not shown.
    pub fn show_from(&self, stamp: u64, at: Point) {
        self.post(Command::Show(at, stamp));
    }

    /// Highlights the sector under the hovering pen.
    pub fn hover(&self, point: Point) {
        self.latest_hover.store(pack(point), Ordering::SeqCst);
    }

    /// Commits a pen tap.
    pub fn tap(&self, point: Point) {
        self.post(Command::Tap(point));
    }

    /// The pen began (true) or stopped touching the screen. Asked for in the order of the
    /// reports, the lift after its `tap`: while the pen touches, the menu does not open, so a
    /// tap can only commit a touch that began on the open menu.
    pub fn contact(&self, touching: bool) {
        self.post(Command::Contact(touching));
    }

    pub fn close(&self) {
        // Recorded before the command is queued: a `Show` that is applied after this
        // stamp is taken already sees it, one that was applied before is closed by the command.
        self.sequence.closed();
        self.post(Command::Close);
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
    /// does. Other commands need no thread and are dropped.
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
        *worker = start_worker(lock(&self.config).clone(), &self.latest_hover, &self.sequence);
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
fn start_worker(config: Config, latest_hover: &Arc<AtomicU64>, sequence: &Arc<Sequence>) -> Worker {
    let (sender, commands) = channel::channel::<Command>();
    let hover = Arc::clone(latest_hover);
    let sequence = Arc::clone(sequence);
    let serving = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&serving);
    let spawned = std::thread::Builder::new()
        .name("SkyFeather.RadialMenu".to_string())
        .spawn(move || thread_main(config, hover, sequence, commands, &flag));
    let thread = match spawned {
        Ok(handle) => Some(handle),
        Err(e) => {
            log::write_err("RADIAL", "cannot start the radial menu thread", &e);
            health::report(Problem::RadialMenu, e.to_string());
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

/// `ThreadMain`. When the Wayland connection or the layer-shell global is unavailable the
/// thread ends after reporting `Problem::RadialMenu`: the host starts a new one on the next
/// request to show the menu, and the problem is cleared when a thread serves its loop.
fn thread_main(
    config: Config, latest_hover: Arc<AtomicU64>, sequence: Arc<Sequence>, commands: Channel<Command>,
    serving: &AtomicBool,
) {
    let (mut window, conn, event_queue) = match RadialWindow::connect(config, latest_hover) {
        Ok(connected) => connected,
        Err(e) => return unavailable(&format!("radial menu unavailable: {e}"), &e),
    };
    let mut event_loop: EventLoop<RadialWindow> = match EventLoop::try_new() {
        Ok(event_loop) => event_loop,
        Err(e) => return unavailable("radial menu event loop", &e.to_string()),
    };
    let signal = event_loop.get_signal();
    let handle = event_loop.handle();
    window.set_loop_handle(handle.clone());
    let wired = WaylandSource::new(conn, event_queue)
        .insert(handle.clone())
        .map_err(|e| e.to_string())
        .and_then(|_| {
            let mut touching = false;
            handle
                .insert_source(commands, move |event, _, window| match event {
                    Event::Msg(command) => apply(window, command, &signal, &sequence, &mut touching),
                    Event::Closed => signal.stop(),
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
    if let Err(e) = wired {
        return unavailable(&format!("event loop setup failed: {e}"), &e);
    }
    serving.store(true, Ordering::SeqCst);
    health::clear(Problem::RadialMenu);
    let result = event_loop.run(None, &mut window, |_| {});
    serving.store(false, Ordering::SeqCst);
    if let Err(e) = result {
        log::write_err("RADIAL", "event loop", &e);
        health::report(Problem::RadialMenu, e.to_string());
    }
}

/// The menu cannot be drawn: the log gets `log_text`, the problem registry the short `detail`.
fn unavailable(log_text: &str, detail: &str) {
    log::write("RADIAL", log_text);
    health::report(Problem::RadialMenu, detail);
}

/// Why a `Show` of the gesture begun at `stamp` is not carried out; `None` when it is.
fn refusal(sequence: &Sequence, stamp: u64, touching: bool) -> Option<&'static str> {
    if touching {
        Some("the pen touches the screen")
    } else if sequence.is_stale(stamp) {
        Some("the pen left range after the button went down")
    } else {
        None
    }
}

/// Executes one command on the window (the lambdas of `Show`, `Tap`, `Close`,
/// `Refresh` and `Dispose`).
fn apply(window: &mut RadialWindow, command: Command, signal: &LoopSignal, sequence: &Sequence, touching: &mut bool) {
    match command {
        Command::Show(at, stamp) => {
            if let Some(why) = refusal(sequence, stamp, *touching) {
                log::write("RADIAL", &format!("menu not shown: {why}"));
                return;
            }
            window.hide_menu();
            window.show_at_cursor(at);
            window.start_hover_rendering();
        }
        Command::Tap(point) => {
            window.stop_hover_rendering();
            window.handle_pen_tap(point);
        }
        Command::Contact(on) => *touching = on,
        Command::Close => {
            window.stop_hover_rendering();
            window.hide_menu();
        }
        Command::Refresh(config) => {
            window.stop_hover_rendering();
            window.rebuild(*config);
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
    use super::*;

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
        assert!(refusal(&sequence, sequence.next(), true).is_some());
        assert!(refusal(&sequence, sequence.next(), false).is_none());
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
        assert!(!asks_for_new_thread(&Command::Contact(true)));
        assert!(!asks_for_new_thread(&Command::Tap(Point::new(0, 0))));
        assert!(!asks_for_new_thread(&Command::Refresh(Box::default())));
        assert!(!asks_for_new_thread(&Command::Shutdown));
    }
}
