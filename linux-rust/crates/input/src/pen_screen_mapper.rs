//! Translation of `PenScreenMapper.cs`: maps a raw digitizer coordinate
//! (0..max_x, 0..max_y in the panel's fixed physical frame) to a point on the
//! desktop.
//!
//! The original asks Windows which monitor the pen is bound to and how it is
//! rotated. Here the owner of that knowledge is the Wayland compositor: the
//! output listener (`output_listener`, the `wl_output` + `xdg_output` events)
//! calls [`set_mapping`] every time the output's geometry or transform changes,
//! so the cached mapping is always the compositor's current one — the
//! event-driven equivalent of `Invalidate()` on WM_DISPLAYCHANGE.
//!
//! Until a mapping is known (or when no compositor is reachable) [`map`] falls
//! back to a plain stretch onto [`set_fallback_screen`]'s rectangle.

use sky_feather_base::Point;
use std::sync::Mutex;

/// One resolved digitizer-to-display mapping: the target output's rectangle in
/// global logical coordinates plus the display's current rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenMapping {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// The display's clockwise rotation, in the original's DISPLAYCONFIG_ROTATION
    /// numbering: 1 = identity, 2 = 90°, 3 = 180°, 4 = 270°.
    pub orientation: u32,
}

impl PenMapping {
    pub fn to_screen(&self, x: i32, y: i32, max_x: f64, max_y: f64) -> Point {
        let nx = (x as f64 / max_x).clamp(0.0, 1.0);
        let ny = (y as f64 / max_y).clamp(0.0, 1.0);
        // Rotate the normalised point from the panel's fixed frame into the
        // display's current frame (the inverse image rotation).
        let (u, v) = match self.orientation {
            2 => (ny, 1.0 - nx),       // 90° clockwise
            3 => (1.0 - nx, 1.0 - ny), // 180°
            4 => (1.0 - ny, nx),       // 270° clockwise
            _ => (nx, ny),             // identity
        };
        Point::new(
            self.left + (u * (self.width - 1) as f64).round() as i32,
            self.top + (v * (self.height - 1) as f64).round() as i32,
        )
    }
}

struct State {
    mapping: Option<PenMapping>,
    fallback: PenMapping,
}

static STATE: Mutex<State> = Mutex::new(State {
    mapping: None,
    fallback: PenMapping { left: 0, top: 0, width: 1920, height: 1080, orientation: 1 },
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Called by the output listener with the compositor's current mapping, or
/// `None` when the pen's output is gone.
pub fn set_mapping(mapping: Option<PenMapping>) {
    let mut state = state();
    if state.mapping != mapping {
        if let Some(m) = mapping {
            sky_feather_base::log::write("PEN-MAP", &format!(
                "output=({},{} {}x{}) orientation={}", m.left, m.top, m.width, m.height, m.orientation));
        }
        state.mapping = mapping;
    }
}

/// The rectangle used while no mapping is known (the original's primary-screen
/// stretch). Orientation-blind.
pub fn set_fallback_screen(left: i32, top: i32, width: i32, height: i32) {
    state().fallback = PenMapping { left, top, width, height, orientation: 1 };
}

/// The mapping in force right now (the compositor's, else the fallback).
pub fn current() -> PenMapping {
    let state = state();
    state.mapping.unwrap_or(state.fallback)
}

pub fn map(x: i32, y: i32, max_x: f64, max_y: f64) -> Point {
    current().to_screen(x, y, max_x, max_y)
}
