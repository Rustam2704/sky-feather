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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use sky_feather_base::{log, Config, Point};
use smithay_client_toolkit::reexports::calloop::{
    channel::{self, Channel, Event, Sender},
    EventLoop, LoopSignal,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;

use crate::radial_window::RadialWindow;

/// The work the host thread is asked to do (the lambdas given to `Post`).
enum Command {
    Show(Point),
    Tap(Point),
    Close,
    Refresh(Box<Config>),
    Shutdown,
}

/// The host thread and the channel into its event loop.
struct Worker {
    sender: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

pub struct RadialMenuHost {
    latest_hover: Arc<AtomicU64>,
    /// The configuration the current (or the next) host thread draws from.
    config: Mutex<Config>,
    worker: Mutex<Worker>,
}

impl RadialMenuHost {
    pub fn new(config: Config) -> Self {
        let latest_hover = Arc::new(AtomicU64::new(0));
        let worker = start_worker(config.clone(), &latest_hover);
        Self { latest_hover, config: Mutex::new(config), worker: Mutex::new(worker) }
    }

    /// Shows the already-rendered menu at a point (global logical coordinates).
    pub fn show(&self, at: Point) {
        self.post(Command::Show(at));
    }

    /// Highlights the sector under the hovering pen.
    pub fn hover(&self, point: Point) {
        self.latest_hover.store(pack(point), Ordering::SeqCst);
    }

    /// Commits a pen tap.
    pub fn tap(&self, point: Point) {
        self.post(Command::Tap(point));
    }

    pub fn close(&self) {
        self.post(Command::Close);
    }

    /// Rebuilds the window from the new configuration. (The original re-reads its
    /// shared `Config` object; here the caller passes the new copy.)
    pub fn refresh(&self, config: Config) {
        *lock(&self.config) = config.clone();
        self.post(Command::Refresh(Box::new(config)));
    }

    /// Hands a command to the host thread. The host owns that thread: when the thread
    /// has ended (its Wayland connection broke, or it panicked) the failed send is where
    /// that shows, and the host starts a new thread from the current configuration.
    fn post(&self, command: Command) {
        let mut worker = lock(&self.worker);
        let Err(mpsc::SendError(command)) = worker.sender.send(command) else { return };
        log::write("RADIAL", "radial menu thread has ended; starting it again");
        if let Some(thread) = worker.thread.take() {
            let _ = thread.join();
        }
        *worker = start_worker(lock(&self.config).clone(), &self.latest_hover);
        // A new thread already draws from the current configuration.
        if !matches!(command, Command::Refresh(_)) && worker.sender.send(command).is_err() {
            log::write("RADIAL", "radial menu thread could not be started; command dropped");
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn start_worker(config: Config, latest_hover: &Arc<AtomicU64>) -> Worker {
    let (sender, commands) = channel::channel::<Command>();
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let hover = Arc::clone(latest_hover);
    let spawned = std::thread::Builder::new()
        .name("SkyFeather.RadialMenu".to_string())
        .spawn(move || thread_main(config, hover, commands, ready_tx));
    let thread = match spawned {
        Ok(handle) => {
            // Blocks until the thread is ready (or has ended without being so).
            let _ = ready_rx.recv();
            Some(handle)
        }
        Err(e) => {
            log::write_err("RADIAL", "cannot start the radial menu thread", &e);
            None
        }
    };
    Worker { sender, thread }
}

impl Drop for RadialMenuHost {
    fn drop(&mut self) {
        let worker = self.worker.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        // A failed send means the thread has already ended.
        let _ = worker.sender.send(Command::Shutdown);
        if let Some(thread) = worker.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn pack(point: Point) -> u64 {
    ((point.x as u32 as u64) << 32) | (point.y as u32 as u64)
}

pub(crate) fn unpack(packed: u64) -> Point {
    Point::new((packed >> 32) as u32 as i32, packed as u32 as i32)
}

/// `ThreadMain`. When the Wayland connection or the layer-shell global is
/// unavailable the thread serves the commands as no-ops, so the app still runs.
fn thread_main(
    config: Config, latest_hover: Arc<AtomicU64>, commands: Channel<Command>, ready: mpsc::Sender<()>,
) {
    match RadialWindow::connect(config, latest_hover) {
        Ok((mut window, conn, event_queue)) => {
            let mut event_loop: EventLoop<RadialWindow> = match EventLoop::try_new() {
                Ok(event_loop) => event_loop,
                Err(e) => {
                    log::write_err("RADIAL", "event loop", &e);
                    let _ = ready.send(());
                    return;
                }
            };
            let signal = event_loop.get_signal();
            let handle = event_loop.handle();
            window.set_loop_handle(handle.clone());
            let wired = WaylandSource::new(conn, event_queue)
                .insert(handle.clone())
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    handle
                        .insert_source(commands, move |event, _, window| match event {
                            Event::Msg(command) => apply(window, command, &signal),
                            Event::Closed => signal.stop(),
                        })
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
            if let Err(e) = wired {
                log::write("RADIAL", &format!("event loop setup failed: {e}"));
                let _ = ready.send(());
                return;
            }
            let _ = ready.send(());
            if let Err(e) = event_loop.run(None, &mut window, |_| {}) {
                log::write_err("RADIAL", "event loop", &e);
            }
        }
        Err(e) => {
            log::write("RADIAL", &format!("radial menu unavailable: {e}"));
            serve_without_window(commands, ready);
        }
    }
}

/// Executes one command on the window (the lambdas of `Show`, `Tap`, `Close`,
/// `Refresh` and `Dispose`).
fn apply(window: &mut RadialWindow, command: Command, signal: &LoopSignal) {
    match command {
        Command::Show(at) => {
            window.hide_menu();
            window.show_at_cursor(at);
            window.start_hover_rendering();
        }
        Command::Tap(point) => {
            window.stop_hover_rendering();
            window.handle_pen_tap(point);
        }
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

/// The no-op service used when there is no compositor to draw on.
fn serve_without_window(commands: Channel<Command>, ready: mpsc::Sender<()>) {
    let mut event_loop: EventLoop<()> = match EventLoop::try_new() {
        Ok(event_loop) => event_loop,
        Err(e) => {
            log::write_err("RADIAL", "event loop", &e);
            let _ = ready.send(());
            return;
        }
    };
    let signal = event_loop.get_signal();
    let inserted = event_loop.handle().insert_source(commands, move |event, _, _| match event {
        Event::Msg(Command::Shutdown) | Event::Closed => signal.stop(),
        Event::Msg(_) => {}
    });
    if let Err(e) = inserted {
        log::write("RADIAL", &format!("event loop setup failed: {e}"));
        let _ = ready.send(());
        return;
    }
    let _ = ready.send(());
    if let Err(e) = event_loop.run(None, &mut (), |_| {}) {
        log::write_err("RADIAL", "event loop", &e);
    }
}

/// The host is shared between threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RadialMenuHost>();
};
