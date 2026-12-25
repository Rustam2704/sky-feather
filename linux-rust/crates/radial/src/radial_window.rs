//! Translation of `RadialWindow.xaml(.cs)`: the radial menu overlay.
//!
//! The WPF topmost / no-activate window becomes a Wayland layer-shell surface
//! (`Layer::Overlay`, no keyboard interactivity) drawn with `wl_shm` software
//! buffers; the pre-rendered tiles are composited with `tiny-skia`. The window
//! owns the whole Wayland client state of the host thread (registry, outputs,
//! seat, shm), because every protocol handler needs `&mut` access to it; it is
//! touched on the host thread only, so it needs no locking.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sky_feather_base::{log, Config, Point};
use sky_feather_input::action_executor;
use sky_feather_input::pointer_watch::{self, PressDetector};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    output::{OutputHandler, OutputInfo, OutputState},
    reexports::client::{
        globals::registry_queue_init,
        protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
        Connection, EventQueue, QueueHandle,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use smithay_client_toolkit::reexports::calloop::{
    generic::Generic, Interest, LoopHandle, Mode, PostAction, RegistrationToken,
};
use tiny_skia::{BlendMode, FilterQuality, Pixmap, PixmapPaint, Transform};

use crate::radial_menu_host::{unpack, PenContact};
use crate::radial_renderer::{
    build_bitmap_cache, center_glyph, region_at, RadialBitmapCache, RadialBitmapTile, CENTER_REGION, CX, CY,
    HOVER_DURATION_MS, HOVER_SCALE, OUTER, SECTOR_HOVER_SCALE, SIZE,
};

/// Linux pointer button codes (`linux/input-event-codes.h`).
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// `LogarithmicMatrixAnimation.Strength`.
const STRENGTH: f64 = 5.0;

/// `LogarithmicMatrixAnimation`, reduced to the scalar scale it animates (every
/// matrix in the window is a uniform scale about the ring centre): the value at
/// time `t` (0..1 over the hover duration) is
/// `from + (to - from) * ln(1 + (e^5 - 1) * t) / 5`.
#[derive(Clone, Copy)]
struct Animation {
    from: f64,
    to: f64,
    start: Instant,
}

impl Animation {
    fn finished(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= Duration::from_millis(HOVER_DURATION_MS)
    }

    fn value(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.start).as_secs_f64();
        let time = (elapsed / (HOVER_DURATION_MS as f64 / 1000.0)).clamp(0.0, 1.0);
        let progress = (1.0 + (STRENGTH.exp() - 1.0) * time).ln() / STRENGTH;
        self.from + (self.to - self.from) * progress
    }
}

/// The scale of one layer: the explicitly set value plus the running animation, if
/// any (the `MatrixTransform` with its `BeginAnimation`).
#[derive(Clone, Copy)]
struct LayerScale {
    value: f64,
    animation: Option<Animation>,
}

impl LayerScale {
    fn identity() -> Self {
        Self::fixed(1.0)
    }

    /// `BeginAnimation(.., null)` followed by an explicit `Matrix = ..`.
    fn fixed(value: f64) -> Self {
        Self { value, animation: None }
    }

    /// The animated value when an animation runs, else the explicit one.
    fn current(&self, now: Instant) -> f64 {
        self.animation.map_or(self.value, |a| a.value(now))
    }

    /// `AnimateMatrix` with `HandoffBehavior.SnapshotAndReplace`: starts from the
    /// current animated value.
    fn animate_to(&mut self, target: f64, now: Instant) {
        let from = self.current(now);
        self.animation = Some(Animation { from, to: target, start: now });
    }

    /// An animation that has run to its end holds its final value.
    fn settle(&mut self, now: Instant) {
        if let Some(animation) = self.animation {
            if animation.finished(now) {
                self.value = animation.to;
                self.animation = None;
            }
        }
    }
}

/// One of the nine normal tile layers (`_normalLayers` + `_normalTransforms`).
struct NormalLayer {
    opacity: f64,
    scale: LayerScale,
}

/// The active overlay (`_activeOverlay` + `_activeTransform`): the highlight tile
/// with this index, or none.
struct ActiveOverlay {
    tile: Option<usize>,
    opacity: f64,
    scale: LayerScale,
}

fn fresh_layers() -> Vec<NormalLayer> {
    (0..9).map(|_| NormalLayer { opacity: 1.0, scale: LayerScale::identity() }).collect()
}

fn fresh_overlay() -> ActiveOverlay {
    ActiveOverlay { tile: None, opacity: 0.0, scale: LayerScale::identity() }
}

/// The output's rectangle in global logical coordinates.
/// `(left, top, width, height)`.
type OutputRect = (i32, i32, i32, i32);

/// Squared distance from `p` to the rectangle `r`; 0 when `p` is inside.
fn distance_squared(r: &OutputRect, p: Point) -> i64 {
    let axis = |v: i32, start: i32, size: i32| {
        let (v, start, end) = (i64::from(v), i64::from(start), i64::from(start) + i64::from(size));
        if v < start {
            start - v
        } else if v >= end {
            v - end + 1
        } else {
            0
        }
    };
    let (dx, dy) = (axis(p.x, r.0, r.2), axis(p.y, r.1, r.3));
    dx * dx + dy * dy
}

/// The output containing `p`, else the one whose rectangle is nearest to it
/// (the first of equally near ones); `None` only for an empty list.
fn nearest_output<T>(outputs: &[T], rect: impl Fn(&T) -> OutputRect, p: Point) -> Option<&T> {
    outputs.iter().min_by_key(|o| distance_squared(&rect(o), p))
}

fn output_rect(info: &OutputInfo) -> Option<OutputRect> {
    if let (Some((x, y)), Some((w, h))) = (info.logical_position, info.logical_size) {
        return Some((x, y, w, h));
    }
    let (x, y) = info.location;
    let mode = info.modes.iter().find(|m| m.current)?;
    let scale = info.scale_factor.max(1);
    Some((x, y, mode.dimensions.0 / scale, mode.dimensions.1 / scale))
}

/// The corner of the output the menu was shown on, as the compositor placed it (global
/// logical coordinates).
type OutputCorner = (i32, i32);

/// Where `origin` goes when the output the menu is shown on has moved to `now`: it moves
/// with the output (the layer margin is relative to the output, `origin` is global).
/// `None` when the output is gone or has no usable geometry any more.
fn origin_after_output_change(
    origin: (i32, i32), was: OutputCorner, now: Option<OutputRect>,
) -> Option<(i32, i32)> {
    let (left, top, _, _) = now?;
    Some((origin.0 + (left - was.0), origin.1 + (top - was.1)))
}

/// The rectangles of a disc of `radius` around `(cx, cy)`, one per pixel row, as
/// `(x, y, width, height)`: the shape the menu's surface takes input in. Everything
/// outside it is transparent and must let clicks through to the application below.
fn disc_rows(cx: i32, cy: i32, radius: i32) -> Vec<(i32, i32, i32, i32)> {
    let r = f64::from(radius);
    (-radius..radius)
        .filter_map(|row| {
            let dy = f64::from(row) + 0.5;
            let half = (r * r - dy * dy).max(0.0).sqrt().ceil() as i32;
            (half > 0).then_some((cx - half, cy + row, 2 * half, 1))
        })
        .collect()
}

/// What the pen touching the screen does to the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TouchDown {
    /// No menu in use (hidden, or being disposed of), or the place is not known yet.
    Ignore,
    /// Shown but not yet on the screen: the stroke is drawn in the program below, and the
    /// menu must not appear under it.
    Cancel,
    /// The touch began on the menu: its lift may choose.
    Mark,
    /// The touch began beside the menu: the person draws elsewhere.
    Close,
}

/// `on_disc`: whether the touch began on the menu's disc; `None` while its place is unknown.
fn touch_down_decision(closing: bool, shown: bool, armed: bool, on_disc: Option<bool>) -> TouchDown {
    if closing || !shown {
        TouchDown::Ignore
    } else if !armed {
        TouchDown::Cancel
    } else {
        match on_disc {
            Some(true) => TouchDown::Mark,
            Some(false) => TouchDown::Close,
            None => TouchDown::Ignore,
        }
    }
}

/// The opening of the current menu, from the request to its first picture on the screen.
#[derive(Default)]
struct Opening {
    /// `PenContact::changes` as it was when the menu was asked to show.
    contacts_at_show: u64,
    /// The first picture is on the screen: hover and touches count from here on. KWin gives a touch to the
    /// program below only until the picture is committed, a moment earlier (see [`Finger::down`]).
    armed: bool,
}

impl Opening {
    fn asked(contacts: u64) -> Self { Self { contacts_at_show: contacts, armed: false } }

    /// The first configure: nothing is on the screen yet, so it cannot arm (`&self`). `false`: the pen has
    /// touched the screen since the menu was asked for and drew in the program below; the opening is cancelled.
    ///
    /// The menu is not on the screen until its first frame callback (WPF's `Show()` is synchronous, so the
    /// original has no such gap). A pen that touched meanwhile, lifted or not, drew in the program below; its
    /// commands may still be behind this event, so the host's record (`PenContact::changes`) is asked.
    fn at_configure(&self, contacts_now: u64) -> bool { contacts_now == self.contacts_at_show }

    /// A frame callback; the first says that the first picture is on the screen, and arms. `false` as above;
    /// an armed menu is not cancelled here any more (always `true`).
    fn at_picture(&mut self, contacts_now: u64) -> bool {
        if !self.armed {
            self.armed = contacts_now == self.contacts_at_show;
        }
        self.armed
    }
}

/// What the lift of a tap does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lift {
    /// Not the end of a touch that began on the open menu: nothing runs, the menu stays.
    Ignore,
    /// Such a touch lifted beside the disc: the menu closes and nothing runs.
    Close,
    /// The menu closes and the action of this region runs.
    Run(i32),
}

/// `region`: the region under the lift, negative beside the disc.
fn lift_decision(closing: bool, armed: bool, touch_on_menu: bool, region: i32) -> Lift {
    if closing || !armed || !touch_on_menu {
        Lift::Ignore
    } else if region < 0 {
        Lift::Close
    } else {
        Lift::Run(region)
    }
}

/// The finger choosing on the menu: the first that went down on it, as `(id, position)` in
/// surface coordinates. A touch beside the disc is not seen at all: the surface gets no event
/// for it, and touchscreens are not watched.
#[derive(Debug, Default)]
struct Finger(Option<(i32, (f64, f64))>);

impl Finger {
    /// A further finger changes nothing. A finger that lands before the menu is `armed` is not the menu's, and
    /// its lift does nothing: the surface takes input from its first commit, before anyone has seen it, so a palm
    /// settling then would otherwise choose a sector when lifted. It does not cancel the menu, unlike the pen.
    fn down(&mut self, id: i32, position: (f64, f64), closing: bool, armed: bool) {
        if !closing && armed {
            self.0.get_or_insert((id, position));
        }
    }

    fn motion(&mut self, id: i32, position: (f64, f64)) {
        if let Some((_, last)) = self.0.as_mut().filter(|(tracked, _)| *tracked == id) {
            *last = position;
        }
    }

    /// Where the tracked finger was lifted from; `None` for any other.
    fn up(&mut self, id: i32) -> Option<(f64, f64)> {
        self.0.take_if(|(tracked, _)| *tracked == id).map(|(_, position)| position)
    }

    fn forget(&mut self) {
        self.0 = None;
    }
}

pub struct RadialWindow {
    config: Config,
    conn: Connection,
    qh: QueueHandle<RadialWindow>,
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    compositor: CompositorState,
    layer_shell: LayerShell,
    pool: SlotPool,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    finger: Finger,

    /// The mapped layer surface; `None` while the menu is hidden.
    layer: Option<LayerSurface>,
    /// Whether the first `configure` of the current surface has arrived.
    configured: bool,
    /// The window's top-left corner in global logical coordinates.
    origin: (i32, i32),
    /// The output the surface is on and that output's corner when `origin` was derived;
    /// `None` while the menu is hidden.
    shown_on: Option<(wl_output::WlOutput, OutputCorner)>,
    /// Integer buffer scale of the current surface.
    scale: i32,
    /// Something changed since the last frame that was drawn.
    dirty: bool,
    /// The frame being composed, kept between frames (re-made only when the scale changes).
    frame: Option<Pixmap>,

    bitmap_cache: RadialBitmapCache,
    normal_layers: Vec<NormalLayer>,
    active: ActiveOverlay,
    selected: i32,
    opening: Opening,
    /// The host's record of the pen touching the screen.
    contact: Arc<PenContact>,
    /// The touch in progress began on the open menu.
    touch_on_menu: bool,
    closing: bool,

    /// The host's `_latestHover`, shared with the host's `hover`.
    latest_hover: Arc<AtomicU64>,
    rendered_hover: u64,
    hover_rendering: bool,

    /// The host thread's event loop, where the pointing devices are watched.
    loop_handle: Option<LoopHandle<'static, RadialWindow>>,
    /// The pointing devices read while the menu is shown; empty otherwise.
    pointer_watch: Vec<RegistrationToken>,
    /// The `wl_pointer` is over the menu's own surface (set by Enter/Leave).
    pointer_over_menu: bool,
}

impl RadialWindow {
    /// Connects to the compositor and builds the window with its bitmap cache.
    /// The `WPF` warm-up (`Prepare`, off-screen show, `_warmupLayers`) only
    /// pre-heats WPF's GPU caches and has no counterpart here.
    pub fn connect(
        config: Config, latest_hover: Arc<AtomicU64>, contact: Arc<PenContact>,
    ) -> Result<(Self, Connection, EventQueue<Self>), String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
        let (globals, mut event_queue) =
            registry_queue_init::<Self>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
        let qh = event_queue.handle();
        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|e| format!("wl_compositor unavailable: {e}"))?;
        let layer_shell =
            LayerShell::bind(&globals, &qh).map_err(|e| format!("no Wayland layer-shell: {e}"))?;
        let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm unavailable: {e}"))?;
        let pool = SlotPool::new((SIZE * SIZE) as usize * 4, &shm)
            .map_err(|e| format!("shm pool: {e}"))?;
        let (bitmap_cache, normal_layers) = draw_cache(&config);
        let hover_now = latest_hover.load(Ordering::SeqCst);
        let mut window = Self {
            config,
            conn: conn.clone(),
            qh: qh.clone(),
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            shm,
            compositor,
            layer_shell,
            pool,
            pointer: None,
            touch: None,
            finger: Finger::default(),
            layer: None,
            configured: false,
            origin: (0, 0),
            shown_on: None,
            scale: 1,
            dirty: false,
            frame: None,
            bitmap_cache,
            normal_layers,
            active: fresh_overlay(),
            selected: -1,
            opening: Opening::default(),
            contact,
            touch_on_menu: false,
            closing: false,
            latest_hover,
            rendered_hover: hover_now,
            hover_rendering: false,
            loop_handle: None,
            pointer_watch: Vec::new(),
            pointer_over_menu: false,
        };
        // Outputs and seats announce themselves in two rounds (wl_output, then xdg_output).
        for _ in 0..2 {
            event_queue.roundtrip(&mut window).map_err(|e| format!("wayland roundtrip: {e}"))?;
        }
        Ok((window, conn, event_queue))
    }

    /// Gives the window the host loop's handle (set once, right after the loop is created).
    pub fn set_loop_handle(&mut self, handle: LoopHandle<'static, RadialWindow>) {
        self.loop_handle = Some(handle);
    }

    /// Replaces the window's contents with ones built from `config`: the host's
    /// `Refresh` (destroy the old window, build a new one).
    pub fn rebuild(&mut self, config: Config) {
        self.destroy();
        self.config = config;
        self.closing = false;
        self.draw();
    }

    fn draw(&mut self) {
        let (cache, layers) = draw_cache(&self.config);
        self.bitmap_cache = cache;
        self.normal_layers = layers;
        self.active = fresh_overlay();
        self.dirty = true;
    }

    // ------------------------------------------------------------ show / hide

    /// `contacts`: the `PenContact::changes` value the request was let through with.
    pub fn show_at_cursor(&mut self, p: Point, contacts: u64) {
        self.opening = Opening::asked(contacts);

        let mut outputs: Vec<(wl_output::WlOutput, OutputRect, i32)> = Vec::new();
        for output in self.output_state.outputs() {
            if let Some(info) = self.output_state.info(&output) {
                if let Some(rect) = output_rect(&info) {
                    outputs.push((output, rect, info.scale_factor.max(1)));
                }
            }
        }
        let chosen = nearest_output(&outputs, |o| o.1, p);
        let Some((output, working, output_scale)) = chosen else {
            log::write("RADIAL", "no output available, menu not shown");
            return;
        };

        // Clamp only by the selectable ring radius, not by half of the larger
        // transparent window. This is the minimum inward shift that keeps every
        // radial sector reachable at a screen edge.
        let radius = OUTER.ceil() as i32;
        let (left, top, width, height) = *working;
        let center_x = p.x.max(left + radius).min(left + width - radius);
        let center_y = p.y.max(top + radius).min(top + height - radius);
        let half = (SIZE / 2.0) as i32;
        let x = center_x - half;
        let y = center_y - half;

        self.origin = (x, y);
        self.shown_on = Some((output.clone(), (left, top)));
        self.scale = *output_scale;
        self.configured = false;
        self.touch_on_menu = false;

        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("sky-feather-radial"),
            Some(output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(SIZE as u32, SIZE as u32);
        layer.set_margin(y - top, 0, 0, x - left);
        // The overlay must never take focus: it sits on top of the app the user
        // is working in, and the action it fires (Ctrl+Z, Backspace, ...) has to
        // reach THAT app, not this window.
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_exclusive_zone(-1);
        // Input only on the visible disc: a click on the transparent corners of the square
        // belongs to the application below, not to the menu.
        match Region::new(&self.compositor) {
            Ok(region) => {
                for (rx, ry, rw, rh) in disc_rows(CX as i32, CY as i32, OUTER.ceil() as i32) {
                    region.add(rx, ry, rw, rh);
                }
                layer.set_input_region(Some(region.wl_region()));
            }
            Err(e) => log::write("RADIAL", &format!("input region unavailable: {e}")),
        }
        if layer.set_buffer_scale(self.scale as u32).is_err() {
            log::write("RADIAL", "wl_surface buffer scale unsupported");
        }
        layer.commit();
        // Opening the pointing devices below takes time, and until the loop turns the
        // request would wait in this process: the compositor gets the surface first, so the
        // gap in which the menu is asked for but not on the screen is not widened by it.
        if let Err(err) = self.conn.flush() {
            log::write_err("RADIAL", "cannot send the menu to the compositor", &err);
        }
        self.layer = Some(layer);
        self.dirty = true;
        // `InstallDismissHooks`, mouse half only: a Wayland client has no global
        // input hook, so the mouse and touchpad evdev nodes are read passively (no
        // grab: the click still reaches the app) while the menu is shown and closed
        // again in `hide_menu`. Keyboards are left out by the owner's decision.
        self.start_pointer_watch();
    }

    /// Opens the pointing devices and watches them on the host loop; a press while the
    /// pointer is not over the menu dismisses it (`WM_*BUTTONDOWN` outside the window).
    fn start_pointer_watch(&mut self) {
        self.stop_pointer_watch();
        let Some(handle) = self.loop_handle.clone() else { return };
        for device in pointer_watch::open_pointer_devices() {
            let mut detector = PressDetector::new(&device);
            let source = Generic::new(device, Interest::READ, Mode::Level);
            let inserted = handle.insert_source(source, move |_, device, window: &mut RadialWindow| {
                // SAFETY: the device is only read here; it is never moved out of the source.
                let device = unsafe { device.get_mut() };
                let mut pressed = false;
                match device.fetch_events() {
                    Ok(events) => {
                        for event in events {
                            pressed |= detector.feed(&event);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        // The device went away: stop watching it.
                        log::write_err("RADIAL", "pointing device read", &e);
                        return Ok(PostAction::Remove);
                    }
                }
                if pressed {
                    window.on_outside_press();
                }
                Ok(PostAction::Continue)
            });
            match inserted {
                Ok(token) => self.pointer_watch.push(token),
                Err(e) => log::write("RADIAL", &format!("pointing device watch: {e}")),
            }
        }
    }

    /// Removes every watch source, which closes the devices.
    fn stop_pointer_watch(&mut self) {
        if let Some(handle) = &self.loop_handle {
            for token in self.pointer_watch.drain(..) {
                handle.remove(token);
            }
        }
    }

    /// The layout of the output the menu is shown on changed: `origin` (global) follows it,
    /// so the sector under the pen is still the sector that is drawn there. An output that
    /// is gone, or has no geometry, takes the menu down.
    fn output_changed(&mut self, output: &wl_output::WlOutput) {
        let Some((shown, corner)) = &self.shown_on else { return };
        if shown != output {
            return;
        }
        let corner = *corner;
        let now = self.output_state.info(output).and_then(|info| output_rect(&info));
        match origin_after_output_change(self.origin, corner, now) {
            Some(origin) => {
                self.origin = origin;
                if let Some((_, shown_corner)) = &mut self.shown_on {
                    *shown_corner = now.map_or(corner, |(left, top, _, _)| (left, top));
                }
            }
            None => self.hide_menu(),
        }
    }

    /// A mouse or touchpad press: the menu's own surface handles its clicks through
    /// `wl_pointer`; anywhere else dismisses the menu.
    fn on_outside_press(&mut self) {
        if !self.pointer_over_menu {
            self.hide_menu();
        }
    }

    pub fn hide_menu(&mut self) {
        if self.closing {
            return;
        }
        self.opening.armed = false;
        self.touch_on_menu = false;
        self.stop_pointer_watch();
        self.reset_visual_state();
        // Dropping the layer surface unmaps it; a new one is created on the next show.
        self.layer = None;
        self.pointer_over_menu = false;
        self.finger.forget();
        self.shown_on = None;
        self.configured = false;
        // The frame callbacks stop with the surface: the hover rendering ends with it.
        self.hover_rendering = false;
    }

    pub fn destroy(&mut self) {
        if self.closing {
            return;
        }
        self.hide_menu();
        self.closing = true;
        self.opening.armed = false;
        self.hover_rendering = false;
        self.normal_layers = fresh_layers();
        self.active = fresh_overlay();
    }

    // ------------------------------------------------------- hover rendering

    /// The host's `StartHoverRendering`: from here on every frame callback reads
    /// the latest hover point.
    pub fn start_hover_rendering(&mut self) {
        self.rendered_hover = self.latest_hover.load(Ordering::SeqCst);
        self.hover_rendering = true;
    }

    /// The host's `StopHoverRendering`.
    pub fn stop_hover_rendering(&mut self) {
        self.hover_rendering = false;
    }

    /// The host's `RenderLatestHover`, run on every frame callback.
    fn render_latest_hover(&mut self) {
        if !self.hover_rendering {
            return;
        }
        let packed = self.latest_hover.load(Ordering::SeqCst);
        if packed == self.rendered_hover {
            return;
        }
        self.rendered_hover = packed;
        self.update_hover(unpack(packed));
    }

    // ------------------------------------------------------------ geometry

    /// Converts a global logical screen point into surface coordinates, returning
    /// `None` when the point is outside this window.
    fn to_surface(&self, screen: Point) -> Option<(f64, f64)> {
        self.layer.as_ref()?;
        let local_x = screen.x - self.origin.0;
        let local_y = screen.y - self.origin.1;
        let size = SIZE as i32;
        if local_x < 0 || local_x >= size || local_y < 0 || local_y >= size {
            return None;
        }
        Some((local_x as f64, local_y as f64))
    }

    /// Highlights the region the hovering pen is over, from the HID point.
    pub fn update_hover(&mut self, screen: Point) {
        if self.closing || !self.opening.armed {
            return;
        }
        let next = self.to_surface(screen).map_or(-1, |(x, y)| region_at(x, y));
        if next == self.selected {
            return;
        }
        self.select_region(next);
    }

    fn select_region(&mut self, next: i32) {
        let now = Instant::now();
        self.dirty = true;
        if self.selected >= 0 && self.active.tile.is_some() {
            let outgoing_scale = self.active.scale.current(now);
            if let Some(old) = self.normal_layers.get_mut(self.selected as usize) {
                old.scale = LayerScale::fixed(outgoing_scale);
                old.opacity = 1.0;
                old.scale.animate_to(1.0, now);
            }
        }

        self.active.opacity = 0.0;
        self.active.tile = None;
        self.selected = next;
        self.active.scale = LayerScale::identity();
        if next < 0 {
            return;
        }

        let Some(normal) = self.normal_layers.get_mut(next as usize) else { return };
        let start_scale = normal.scale.current(now);
        normal.scale = LayerScale::identity();
        normal.opacity = 0.0;
        self.active.tile = Some(next as usize);
        self.active.opacity = 1.0;
        self.active.scale = LayerScale::fixed(start_scale);
        let hover_scale = if next == CENTER_REGION { HOVER_SCALE } else { SECTOR_HOVER_SCALE };
        self.active.scale.animate_to(hover_scale, now);
    }

    fn reset_visual_state(&mut self) {
        self.selected = -1;
        self.active.scale = LayerScale::identity();
        self.active.opacity = 0.0;
        self.active.tile = None;
        for layer in &mut self.normal_layers {
            layer.scale = LayerScale::identity();
            layer.opacity = 1.0;
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------- opening

    fn cancel_opening(&mut self) {
        log::write("RADIAL", "menu not shown: the pen touched the screen before it appeared");
        self.hide_menu();
    }

    // --------------------------------------------------------------- actions

    /// Returns once the compositor has handled what was sent to it, a menu taken off the
    /// screen included: a mouse button pressed at the same place would still go to the menu
    /// instead of the program below it.
    pub fn wait_for_compositor(&self) {
        if let Err(err) = self.conn.roundtrip() {
            log::write_err("RADIAL", "the compositor did not confirm that the menu is gone", &err);
        }
    }

    /// Fires the action bound to a region (centre or sector), if any, of the menu that was just
    /// hidden. `pen`: where the pen or a finger tapped it; `None` for a click of the mouse.
    fn execute_region(&self, region: i32, pen: Option<Point>) {
        self.wait_for_compositor();
        if region == CENTER_REGION {
            action_executor::execute(self.config.radial_center.kind, &self.config.radial_center.value, pen);
        } else if region >= 0 && (region as usize) < self.config.radial.len() {
            let selected = &self.config.radial[region as usize];
            action_executor::execute(selected.kind, &selected.value, pen);
        }
    }

    /// The region under a global logical point, negative beside the menu's disc.
    fn region_under(&self, screen: Point) -> i32 {
        self.to_surface(screen).map_or(-1, |(x, y)| region_at(x, y))
    }

    /// The pen began or stopped touching the screen; `at`: where it began, when known.
    pub fn handle_pen_contact(&mut self, touching: bool, at: Option<Point>) {
        if !touching {
            self.touch_on_menu = false;
            return;
        }
        let on_disc = at.map(|point| self.region_under(point) >= 0);
        match touch_down_decision(self.closing, self.layer.is_some(), self.opening.armed, on_disc) {
            TouchDown::Ignore => {}
            TouchDown::Cancel => self.cancel_opening(),
            TouchDown::Mark => self.touch_on_menu = true,
            TouchDown::Close => self.hide_menu(),
        }
    }

    /// Commits a pen tap using the HID pen coordinate in global logical pixels.
    /// This is the single authoritative path: selection is driven by the HID
    /// stream, not by pointer events, so it does not depend on the window being
    /// active or foreground.
    pub fn handle_pen_tap(&mut self, screen: Point) {
        let region = self.region_under(screen);
        let touch_on_menu = std::mem::take(&mut self.touch_on_menu);
        match lift_decision(self.closing, self.opening.armed, touch_on_menu, region) {
            Lift::Ignore => {}
            Lift::Close => self.hide_menu(),
            Lift::Run(region) => {
                self.hide_menu();
                self.execute_region(region, Some(screen));
            }
        }
    }

    /// Mouse path (`Surface_OnMouseLeftButtonDown`), for opening the menu from the
    /// app UI with a mouse. Pen input never relies on it: it goes through
    /// `update_hover` / `handle_pen_tap`.
    fn surface_on_mouse_left_button_down(&mut self, position: (f64, f64)) {
        if self.closing {
            return;
        }
        let region = region_at(position.0, position.1);
        self.hide_menu();
        self.execute_region(region, None);
    }

    /// The tracked finger was lifted from `position`: it chooses as a mouse click does. The
    /// mouse pointer is not where the finger is, so the action is given the finger's point.
    fn surface_on_finger_up(&mut self, position: (f64, f64)) {
        match lift_decision(self.closing, self.opening.armed, true, region_at(position.0, position.1)) {
            Lift::Ignore => {}
            Lift::Close => self.hide_menu(),
            Lift::Run(region) => {
                let point = Point::new(self.origin.0 + position.0 as i32, self.origin.1 + position.1 as i32);
                self.hide_menu();
                self.execute_region(region, Some(point));
            }
        }
    }

    /// `Surface_OnMouseRightButtonDown`.
    fn surface_on_mouse_right_button_down(&mut self) {
        self.hide_menu();
    }

    // ------------------------------------------------------------- drawing

    /// Composes one frame: transparent clear, background at opacity 1, the nine
    /// normal tiles (opacity, scale), then the active overlay.
    fn compose(&mut self, now: Instant) -> Option<()> {
        let s = self.scale.max(1) as f64;
        let side = (SIZE * s) as u32;
        if self.frame.as_ref().is_none_or(|frame| frame.width() != side) {
            self.frame = Some(Pixmap::new(side, side)?);
        }
        let target = self.frame.as_mut()?;
        target.fill(tiny_skia::Color::TRANSPARENT);
        let cache = &self.bitmap_cache;

        let background_fit = SIZE / cache.background.width() as f64 * s;
        target.draw_pixmap(
            0,
            0,
            cache.background.as_ref(),
            &tile_paint(1.0),
            Transform::from_scale(background_fit as f32, background_fit as f32),
            None,
        );
        for (layer, tile) in self.normal_layers.iter().zip(&cache.normal_regions) {
            if layer.opacity > 0.0 {
                draw_tile(target, tile, layer.opacity, layer.scale.current(now), s, cache.render_scale);
            }
        }
        if let Some(index) = self.active.tile {
            if let Some(tile) = cache.highlights.get(index) {
                draw_tile(target, tile, self.active.opacity, self.active.scale.current(now), s, cache.render_scale);
            }
        }
        Some(())
    }

    /// Draws (when `redraw`) and commits; with `request_frame` also asks for the
    /// next frame callback.
    fn present(&mut self, redraw: bool, request_frame: bool) {
        let Some(layer) = self.layer.clone() else { return };
        if redraw {
            let now = Instant::now();
            if let Some(pixmap) = self.compose(now).and(self.frame.as_ref()) {
                let side = pixmap.width() as i32;
                match self.pool.create_buffer(side, side, side * 4, wl_shm::Format::Argb8888) {
                    Ok((buffer, canvas)) => {
                        // tiny-skia is premultiplied RGBA, ARGB8888 is BGRA in memory.
                        let (dst_pixels, _) = canvas.as_chunks_mut::<4>();
                        let (src_pixels, _) = pixmap.data().as_chunks::<4>();
                        for (dst, src) in dst_pixels.iter_mut().zip(src_pixels) {
                            dst[0] = src[2];
                            dst[1] = src[1];
                            dst[2] = src[0];
                            dst[3] = src[3];
                        }
                        layer.wl_surface().damage_buffer(0, 0, side, side);
                        if buffer.attach_to(layer.wl_surface()).is_err() {
                            log::write("RADIAL", "buffer attach failed");
                        }
                    }
                    Err(e) => log::write_err("RADIAL", "shm buffer", &e),
                }
            }
            for normal in &mut self.normal_layers {
                normal.scale.settle(now);
            }
            self.active.scale.settle(now);
        }
        if request_frame {
            let surface = layer.wl_surface();
            surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        }
        layer.commit();
    }

    /// One frame callback: read the latest hover point, advance the animations,
    /// redraw only when something changed.
    fn on_frame(&mut self) {
        self.render_latest_hover();
        let animating =
            self.active.scale.animation.is_some() || self.normal_layers.iter().any(|l| l.scale.animation.is_some());
        let redraw = std::mem::take(&mut self.dirty) || animating;
        self.present(redraw, true);
    }

    fn owns_surface(&self, surface: &wl_surface::WlSurface) -> bool {
        self.layer.as_ref().is_some_and(|l| l.wl_surface() == surface)
    }
}

/// `Draw`: renders the bitmap cache and the nine normal layers. The nine
/// highlight tiles are only used through the active overlay.
fn draw_cache(config: &Config) -> (RadialBitmapCache, Vec<NormalLayer>) {
    (build_bitmap_cache(&config.radial, center_glyph(&config.radial_center), 25.0), fresh_layers())
}

fn tile_paint(opacity: f64) -> PixmapPaint {
    PixmapPaint {
        opacity: opacity as f32,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    }
}

/// Draws a tile with
/// `scale(s) · scale_about((CX, CY), layer_scale) · translate(bounds.x, bounds.y) · scale(1 / render_scale)`.
fn draw_tile(
    target: &mut Pixmap, tile: &RadialBitmapTile, opacity: f64, layer_scale: f64, s: f64, render_scale: f64,
) {
    let ls = layer_scale as f32;
    let about = Transform::from_row(ls, 0.0, 0.0, ls, (CX as f32) * (1.0 - ls), (CY as f32) * (1.0 - ls));
    let transform = Transform::from_scale(s as f32, s as f32)
        .pre_concat(about)
        .pre_concat(Transform::from_translate(tile.bounds.x as f32, tile.bounds.y as f32))
        .pre_concat(Transform::from_scale((1.0 / render_scale) as f32, (1.0 / render_scale) as f32));
    target.draw_pixmap(0, 0, tile.source.as_ref(), &tile_paint(opacity), transform, None);
}

impl CompositorHandler for RadialWindow {
    fn scale_factor_changed(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if !self.owns_surface(surface) {
            return;
        }
        self.scale = new_factor.max(1);
        if let Some(layer) = &self.layer {
            if layer.set_buffer_scale(self.scale as u32).is_err() {
                log::write("RADIAL", "wl_surface buffer scale unsupported");
            }
        }
        self.dirty = true;
        if self.configured {
            self.present(true, false);
            self.dirty = false;
        }
    }

    fn transform_changed(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        // A callback asked by a surface that was hidden or replaced is not this menu's.
        if !self.owns_surface(surface) || !self.configured {
            return;
        }
        // The first callback says that the first picture is on the screen. The menu is armed
        // before `on_frame` reads the hover, so the pen's highlight appears on this frame.
        if !self.opening.at_picture(self.contact.changes()) {
            self.cancel_opening();
            return;
        }
        self.on_frame();
    }

    fn surface_enter(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for RadialWindow {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}

    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.output_changed(&output);
    }

    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.output_changed(&output);
    }
}

impl LayerShellHandler for RadialWindow {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        // The compositor took the surface away: same as hiding the menu.
        if self.layer.as_ref() == Some(layer) {
            self.hide_menu();
        }
    }

    fn configure(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface,
        _configure: LayerSurfaceConfigure, _serial: u32,
    ) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        // First `configure` -> first frame, which starts the frame-callback chain; the first
        // callback of it arms the menu (see `frame`).
        if !self.configured {
            self.configured = true;
            // A pen that has touched by now cancels before anything is drawn.
            if !self.opening.at_configure(self.contact.changes()) {
                self.cancel_opening();
                return;
            }
            self.dirty = false;
            self.present(true, true);
        } else {
            // The callback asked for by the first commit stays pending across this one.
            self.present(true, false);
        }
    }
}

impl SeatHandler for RadialWindow {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        // Pointer and touch only: the overlay never binds a keyboard, so it can never take focus.
        if capability == Capability::Touch && self.touch.is_none() {
            match self.seat_state.get_touch(qh, &seat) {
                Ok(touch) => self.touch = Some(touch),
                Err(e) => log::write_err("RADIAL", "wl_touch", &e),
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(e) => log::write_err("RADIAL", "wl_pointer", &e),
            }
        }
    }

    fn remove_capability(
        &mut self, _conn: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability,
    ) {
        if capability == Capability::Touch {
            if let Some(touch) = self.touch.take() {
                touch.release();
            }
            self.finger.forget();
        }
        if capability == Capability::Pointer {
            if let Some(pointer) = self.pointer.take() {
                pointer.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for RadialWindow {
    fn pointer_frame(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if !self.owns_surface(&event.surface) {
                continue;
            }
            match event.kind {
                PointerEventKind::Enter { .. } => self.pointer_over_menu = true,
                PointerEventKind::Leave { .. } => self.pointer_over_menu = false,
                PointerEventKind::Press { button, .. } => match button {
                    BTN_LEFT => self.surface_on_mouse_left_button_down(event.position),
                    BTN_RIGHT => self.surface_on_mouse_right_button_down(),
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

impl TouchHandler for RadialWindow {
    fn down(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch, _serial: u32,
        _time: u32, surface: wl_surface::WlSurface, id: i32, position: (f64, f64),
    ) {
        if self.owns_surface(&surface) {
            self.finger.down(id, position, self.closing, self.opening.armed);
        }
    }

    fn up(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch, _serial: u32,
        _time: u32, id: i32,
    ) {
        if let Some(position) = self.finger.up(id) {
            self.surface_on_finger_up(position);
        }
    }

    fn motion(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch, _time: u32,
        id: i32, position: (f64, f64),
    ) {
        self.finger.motion(id, position);
    }

    fn shape(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch, _id: i32,
        _major: f64, _minor: f64,
    ) {
    }

    fn orientation(
        &mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch, _id: i32,
        _orientation: f64,
    ) {
    }

    /// The compositor took the touch over (a gesture): nothing is chosen, the menu stays.
    fn cancel(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch) {
        self.finger.forget();
    }
}

impl ShmHandler for RadialWindow {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(RadialWindow);

impl ProvidesRegistryState for RadialWindow {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(RadialWindow);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_follows_a_moved_output_and_a_vanished_one_hides_the_menu() {
        assert_eq!(origin_after_output_change((100, 50), (0, 0), Some((1920, 0, 1920, 1080))), Some((2020, 50)));
        assert_eq!(origin_after_output_change((100, 50), (10, 20), Some((10, 20, 800, 600))), Some((100, 50)));
        assert_eq!(origin_after_output_change((100, 50), (0, 0), None), None);
    }

    #[test]
    fn a_touch_before_the_menu_is_on_screen_cancels_it() {
        for on_disc in [None, Some(true), Some(false)] {
            assert_eq!(touch_down_decision(false, true, false, on_disc), TouchDown::Cancel);
        }
    }

    #[test]
    fn the_menu_is_armed_by_its_first_picture_not_by_the_configure() {
        let mut opening = Opening::asked(4);
        assert!(opening.at_configure(4));
        assert!(!opening.armed);
        assert!(opening.at_picture(4));
        assert!(opening.armed);
    }

    #[test]
    fn a_touch_while_the_menu_was_opening_cancels_it_at_either_step() {
        // Still touching, and touched and lifted again.
        for contacts in [5, 6] {
            let mut opening = Opening::asked(4);
            assert!(!opening.at_configure(contacts));
            assert!(!opening.at_picture(contacts));
            assert!(!opening.armed);
        }
    }

    #[test]
    fn a_touch_after_the_first_picture_does_not_cancel_the_opening() {
        let mut opening = Opening::asked(4);
        assert!(opening.at_picture(4));
        assert!(opening.at_picture(5));
        assert!(opening.armed);
    }

    #[test]
    fn a_touch_beside_the_open_menu_closes_it() {
        assert_eq!(touch_down_decision(false, true, true, Some(false)), TouchDown::Close);
    }

    #[test]
    fn a_touch_on_the_disc_or_its_centre_is_marked() {
        for (x, y) in [(CX, CY), (CX + OUTER - 2.0, CY)] {
            let on_disc = Some(region_at(x, y) >= 0);
            assert_eq!(touch_down_decision(false, true, true, on_disc), TouchDown::Mark);
        }
    }

    #[test]
    fn a_touch_of_unknown_place_neither_marks_nor_closes() {
        assert_eq!(touch_down_decision(false, true, true, None), TouchDown::Ignore);
    }

    #[test]
    fn a_lift_without_a_touch_on_the_menu_runs_nothing() {
        assert_eq!(lift_decision(false, true, false, 2), Lift::Ignore);
        assert_eq!(lift_decision(false, true, false, -1), Lift::Ignore);
    }

    #[test]
    fn a_touch_on_the_menu_runs_the_region_it_is_lifted_from() {
        assert_eq!(lift_decision(false, true, true, 2), Lift::Run(2));
        assert_eq!(lift_decision(false, true, true, CENTER_REGION), Lift::Run(CENTER_REGION));
    }

    #[test]
    fn a_touch_on_the_menu_lifted_beside_it_closes_and_runs_nothing() {
        assert_eq!(lift_decision(false, true, true, -1), Lift::Close);
    }

    #[test]
    fn a_hidden_or_closing_menu_ignores_the_pen() {
        for on_disc in [None, Some(true), Some(false)] {
            assert_eq!(touch_down_decision(false, false, false, on_disc), TouchDown::Ignore);
            assert_eq!(touch_down_decision(true, true, true, on_disc), TouchDown::Ignore);
            assert_eq!(touch_down_decision(true, true, false, on_disc), TouchDown::Ignore);
        }
        // hidden: never armed
        assert_eq!(lift_decision(false, false, true, 2), Lift::Ignore);
        assert_eq!(lift_decision(true, true, true, 2), Lift::Ignore);
    }

    #[test]
    fn a_finger_chooses_the_region_under_its_last_position() {
        let mut finger = Finger::default();
        finger.down(3, (CX, CY), false, true);
        finger.motion(3, (CX + OUTER - 2.0, CY));
        let (x, y) = finger.up(3).expect("the tracked finger");
        assert_eq!((x, y), (CX + OUTER - 2.0, CY));
        assert_ne!(region_at(x, y), CENTER_REGION);
        assert_eq!(lift_decision(false, true, true, region_at(x, y)), Lift::Run(region_at(x, y)));
    }

    #[test]
    fn a_second_finger_changes_nothing() {
        let mut finger = Finger::default();
        finger.down(0, (10.0, 20.0), false, true);
        finger.down(1, (30.0, 40.0), false, true);
        finger.motion(1, (50.0, 60.0));
        assert_eq!(finger.up(1), None);
        assert_eq!(finger.up(0), Some((10.0, 20.0)));
    }

    #[test]
    fn a_lift_without_a_finger_down_and_a_cancelled_finger_choose_nothing() {
        let mut finger = Finger::default();
        assert_eq!(finger.up(0), None);
        finger.down(0, (10.0, 20.0), false, true);
        finger.forget();
        assert_eq!(finger.up(0), None);
    }

    #[test]
    fn a_finger_down_before_the_menu_is_armed_chooses_nothing_and_a_later_one_chooses() {
        let mut opening = Opening::asked(4);
        let mut finger = Finger::default();
        finger.down(0, (CX, CY), false, opening.armed);
        assert!(opening.at_picture(4));
        finger.motion(0, (CX + OUTER - 2.0, CY));
        // the first still rests
        finger.down(1, (CX, CY), false, opening.armed);
        assert_eq!(finger.up(0), None);
        assert_eq!(finger.up(1), Some((CX, CY)));
    }

    #[test]
    fn input_region_is_the_disc_not_the_square() {
        let rows = disc_rows(189, 189, 180);
        let hit = |x: i32, y: i32| rows.iter().any(|&(rx, ry, rw, rh)| x >= rx && x < rx + rw && y >= ry && y < ry + rh);
        assert!(hit(189, 189));
        assert!(hit(189 + 179, 189));
        assert!(hit(189, 189 - 179));
        // the transparent corners of the 378 px square pass clicks through
        assert!(!hit(5, 5) && !hit(372, 5) && !hit(5, 372) && !hit(372, 372));
        // nothing outside the disc by more than a couple of pixels
        for &(rx, ry, rw, _) in &rows {
            let (dx, dy) = (f64::from(rx - 189).abs().max(f64::from(rx + rw - 189).abs()), f64::from(ry - 189).abs().max(f64::from(ry + 1 - 189).abs()));
            assert!((dx * dx + dy * dy).sqrt() <= 182.0, "row {ry}");
        }
    }

    #[test]
    fn point_in_a_gap_opens_on_the_nearer_output() {
        let outputs: [OutputRect; 2] = [(0, 0, 1920, 1080), (443, 1200, 2057, 1286)];
        let pick = |x, y| nearest_output(&outputs, |r| *r, Point::new(x, y)).copied();
        assert_eq!(pick(1000, 1100), Some(outputs[0]));
        assert_eq!(pick(1000, 1190), Some(outputs[1]));
        assert_eq!(pick(100, 100), Some(outputs[0]));
        assert_eq!(pick(500, 1500), Some(outputs[1]));
        // Left of the lower output, below the upper one: nearer to the upper one's corner.
        assert_eq!(pick(100, 1150), Some(outputs[0]));
        assert_eq!(nearest_output(&[] as &[OutputRect], |r| *r, Point::new(0, 0)), None);
    }
}

#[cfg(test)]
mod window_random {
    use super::*;
    use crate::radial_menu_host::PenContact;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545F4914F6CDD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        fn range(&mut self, a: i32, b: i32) -> i32 {
            a + self.below((b - a + 1) as u64) as i32
        }
    }

    #[test]
    fn the_input_region_is_the_disc_up_to_a_pixel() {
        let radius = OUTER.ceil() as i32;
        let rows = disc_rows(CX as i32, CY as i32, radius);
        let mut rng = Rng(11);
        for case in 0..200_000 {
            let x = rng.below(378_000) as f64 / 1000.0;
            let y = rng.below(378_000) as f64 / 1000.0;
            let hit = rows.iter().any(|&(rx, ry, rw, rh)| x >= rx as f64 && x < (rx + rw) as f64 && y >= ry as f64 && y < (ry + rh) as f64);
            let r = (x - CX).hypot(y - CY);
            if region_at(x, y) >= 0 && !hit {
                assert!(OUTER - r < 1.0, "seed 11 case {case}: ({x},{y}) r {r} left out of the input region");
            }
            if region_at(x, y) < 0 && hit {
                assert!(r - OUTER < 1.5, "seed 11 case {case}: ({x},{y}) r {r} swallows clicks");
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Cmd {
        Show(u64),
        Tap(i32),
        Contact(bool, Option<bool>, Option<u64>),
        Close,
        Refresh,
    }

    /// Places a finger is put down on, with the region there.
    const PLACES: [((f64, f64), i32); 3] = [((CX, CY), CENTER_REGION), ((CX, CY - 100.0), 0), ((0.0, 0.0), -1)];

    #[derive(Default)]
    struct Window {
        shown: bool,
        opening: Opening,
        configured: bool,
        touch_on_menu: bool,
        finger: Finger,
        generation: u64,
        ran: u64,
    }

    impl Window {
        fn hide(&mut self) {
            self.shown = false;
            self.opening.armed = false;
            self.configured = false;
            self.touch_on_menu = false;
            self.finger.forget();
        }
    }

    #[test]
    fn random_interleavings_of_button_thread_and_pen() {
        let (mut runs, mut closes, mut cancels) = (0, 0, 0);
        let (mut finger_runs, mut early_fingers) = (0, 0);
        // A choice needs a long run of the right steps: many and long sequences, or the counts below stay near zero.
        for seed in 1..=120_000u64 {
            let mut rng = Rng(seed * 7919);
            let contact = PenContact::default();
            let mut w = Window::default();
            let mut queue = std::collections::VecDeque::new();
            let (mut stamp, mut last_close) = (0u64, 0u64);
            let (mut down, mut placed) = (false, false);
            // generation that was on screen when the physical touch began
            let mut began: Option<u64> = None;
            let mut current_began: Option<u64> = None;
            let mut trace = Vec::new();
            // fingers on the glass: id, place, and the menu that was armed when it landed
            let mut fingers: Vec<(i32, usize, Option<u64>)> = Vec::new();
            let mut next_finger = 0;
            for _ in 0..rng.range(5, 120) {
                let action = rng.below(16);
                trace.push((action, queue.len()));
                match action {
                    0 => {
                        stamp += 1;
                        if contact.changes().is_multiple_of(2) {
                            queue.push_back(Cmd::Show(stamp));
                        }
                    }
                    1 if !down => {
                        down = true;
                        placed = rng.below(3) != 0;
                        began = w.opening.armed.then_some(w.generation);
                        contact.set(true);
                        queue.push_back(Cmd::Contact(true, placed.then(|| rng.below(2) == 0), began));
                    }
                    2 if down && !placed => {
                        placed = true;
                        queue.push_back(Cmd::Contact(true, Some(rng.below(2) == 0), began));
                    }
                    3 if down => {
                        down = false;
                        if rng.below(5) != 0 {
                            queue.push_back(Cmd::Tap(rng.below(10) as i32 - 1));
                        }
                        contact.set(false);
                        queue.push_back(Cmd::Contact(false, None, None));
                    }
                    4 => {
                        stamp += 1;
                        last_close = stamp;
                        queue.push_back(Cmd::Close);
                    }
                    5 if rng.below(3) == 0 => queue.push_back(Cmd::Refresh),
                    6 if rng.below(3) == 0 => w.hide(), // output removed / mouse dismiss
                    // Wayland events: calloop drains the command channel first. The configure draws the first
                    // picture; its frame callback arms.
                    7 if queue.is_empty() && w.shown && !w.configured => {
                        w.configured = true;
                        if !w.opening.at_configure(contact.changes()) {
                            cancels += 1;
                            w.hide();
                        }
                    }
                    8 if queue.is_empty() && w.shown && w.configured => {
                        let was_armed = w.opening.armed;
                        if !w.opening.at_picture(contact.changes()) {
                            cancels += 1;
                            w.hide();
                        } else {
                            assert!(was_armed || !down, "seed {seed}: armed under a touching pen {trace:?}");
                        }
                    }
                    // A finger lands on the surface, which takes input from its first commit.
                    12 | 13 if queue.is_empty() && w.shown && w.configured => {
                        let place = rng.below(PLACES.len() as u64) as usize;
                        early_fingers += u32::from(!w.opening.armed);
                        fingers.push((next_finger, place, w.opening.armed.then_some(w.generation)));
                        w.finger.down(next_finger, PLACES[place].0, false, w.opening.armed);
                        next_finger += 1;
                    }
                    14 | 15 if queue.is_empty() && !fingers.is_empty() => {
                        let (id, place, landed) = fingers.remove(rng.below(fingers.len() as u64) as usize);
                        let Some(position) = w.finger.up(id) else { continue };
                        assert_eq!(position, PLACES[place].0, "seed {seed} {trace:?}");
                        match lift_decision(false, w.opening.armed, true, region_at(position.0, position.1)) {
                            Lift::Ignore => {}
                            Lift::Close => w.hide(),
                            Lift::Run(region) => {
                                assert_eq!(region, PLACES[place].1, "seed {seed} {trace:?}");
                                assert_eq!(landed, Some(w.generation), "seed {seed}: ran for a finger that did not land on this armed menu {trace:?}");
                                assert!(w.ran < w.generation, "seed {seed}: twice in one opening {trace:?}");
                                w.ran = w.generation;
                                finger_runs += 1;
                                w.hide();
                            }
                        }
                    }
                    _ => {
                        let Some(cmd) = queue.pop_front() else { continue };
                        match cmd {
                            Cmd::Show(s) => {
                                let contacts = contact.changes();
                                if !contacts.is_multiple_of(2) || s < last_close {
                                    continue;
                                }
                                w.hide();
                                w.shown = true;
                                w.opening = Opening::asked(contacts);
                                w.generation += 1;
                            }
                            Cmd::Contact(false, ..) => w.touch_on_menu = false,
                            Cmd::Contact(true, on_disc, touch) => {
                                match touch_down_decision(false, w.shown, w.opening.armed, on_disc) {
                                    TouchDown::Ignore => {}
                                    TouchDown::Close => w.hide(),
                                    TouchDown::Cancel => {
                                        cancels += 1;
                                        w.hide();
                                    }
                                    TouchDown::Mark => {
                                        w.touch_on_menu = true;
                                        current_began = touch;
                                    }
                                }
                            }
                            Cmd::Tap(region) => {
                                let mark = std::mem::take(&mut w.touch_on_menu);
                                match lift_decision(false, w.opening.armed, mark, region) {
                                    Lift::Ignore => {}
                                    Lift::Close => {
                                        closes += 1;
                                        w.hide();
                                    }
                                    Lift::Run(_) => {
                                        assert_eq!(current_began, Some(w.generation), "seed {seed}: ran for a touch that did not begin on this menu {trace:?}");
                                        assert!(w.ran < w.generation, "seed {seed}: twice in one opening {trace:?}");
                                        w.ran = w.generation;
                                        runs += 1;
                                        w.hide();
                                    }
                                }
                            }
                            Cmd::Close | Cmd::Refresh => w.hide(),
                        }
                        assert!(!w.opening.armed || w.shown, "seed {seed} {trace:?}");
                        assert!(w.shown || !w.touch_on_menu, "seed {seed}: a mark outlives its menu {trace:?}");
                        // a menu in use can always be closed by a touch beside it
                        if w.opening.armed {
                            assert_eq!(touch_down_decision(false, w.shown, w.opening.armed, Some(false)), TouchDown::Close);
                        }
                    }
                }
            }
        }
        println!("seed all: runs {runs} closes {closes} cancels {cancels} finger runs {finger_runs} early {early_fingers}");
        assert!(runs > 100 && closes > 10 && cancels > 100);
        assert!(finger_runs > 100 && early_fingers > 100);
    }
}
