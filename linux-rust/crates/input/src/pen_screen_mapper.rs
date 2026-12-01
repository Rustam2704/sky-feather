//! Translation of `PenScreenMapper.cs`: maps a raw digitizer coordinate
//! (0..max_x, 0..max_y in the panel's fixed physical frame) to a point on the
//! desktop.
//!
//! The original asks Windows which monitor the pen is bound to and how it is
//! rotated. Here that knowledge has two owners, and each pushes its part in as
//! it changes:
//! - the Wayland compositor's outputs (`output_listener`: `wl_output` +
//!   `xdg_output`) — every output's rectangle, name and rotation;
//! - the compositor's per-device tablet settings (`kwin_tablet_binding`: the
//!   output a tablet is bound to, "map to workspace", the output area);
//!
//! and the app names the active pen ([`set_active_pen`]). The mapping is
//! recomputed whenever one of the three changes — the event-driven equivalent
//! of `Invalidate()` on WM_DISPLAYCHANGE.
//!
//! A pen without an explicit binding goes to the built-in panel (`eDP`, `LVDS`,
//! `DSI`), else to the first output. With no output known at all [`map`] falls
//! back to a plain stretch onto a 1920×1080 rectangle.

use sky_feather_base::Point;
use std::sync::Mutex;

/// One resolved digitizer-to-display mapping: the target rectangle in global
/// logical coordinates plus the display's current rotation.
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

/// One output as the compositor describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The connector name (`eDP-1`, `DP-2`), when the compositor sends it.
    pub name: Option<String>,
    pub mapping: PenMapping,
}

impl Output {
    fn is_panel(&self) -> bool {
        self.name.as_deref().is_some_and(|n| n.starts_with("eDP") || n.starts_with("LVDS") || n.starts_with("DSI"))
    }
}

/// The compositor's settings for one tablet device.
#[derive(Debug, Clone, PartialEq)]
pub struct TabletBinding {
    pub vendor_id: i32,
    pub product_id: i32,
    /// The output the tablet is bound to; empty = the compositor's default.
    pub output_name: String,
    /// The tablet covers the whole desktop instead of one output.
    pub map_to_workspace: bool,
    /// The part of the target the tablet covers: x, y, width, height as fractions.
    pub output_area: (f64, f64, f64, f64),
}

struct State {
    outputs: Vec<Output>,
    bindings: Vec<TabletBinding>,
    active_pen: Option<(i32, i32)>,
    resolved: Option<PenMapping>,
}

const FALLBACK: PenMapping = PenMapping { left: 0, top: 0, width: 1920, height: 1080, orientation: 1 };

static STATE: Mutex<State> =
    Mutex::new(State { outputs: Vec::new(), bindings: Vec::new(), active_pen: None, resolved: None });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl State {
    fn resolve(&self) -> Option<PenMapping> {
        let binding = self
            .active_pen
            .and_then(|(vendor, product)| self.bindings.iter().find(|b| b.vendor_id == vendor && b.product_id == product));
        let target = match binding {
            Some(b) if b.map_to_workspace => self.workspace(),
            Some(b) if !b.output_name.is_empty() => self
                .outputs
                .iter()
                .find(|o| o.name.as_deref() == Some(b.output_name.as_str()))
                .map(|o| o.mapping)
                .or_else(|| self.default_output()),
            _ => self.default_output(),
        }?;
        Some(match binding {
            Some(b) => apply_area(target, b.output_area),
            None => target,
        })
    }

    fn default_output(&self) -> Option<PenMapping> {
        self.outputs.iter().find(|o| o.is_panel()).or_else(|| self.outputs.first()).map(|o| o.mapping)
    }

    /// The bounding box of every output, unrotated.
    fn workspace(&self) -> Option<PenMapping> {
        let first = self.outputs.first()?.mapping;
        let (mut left, mut top) = (first.left, first.top);
        let (mut right, mut bottom) = (first.left + first.width, first.top + first.height);
        for m in self.outputs.iter().map(|o| o.mapping) {
            left = left.min(m.left);
            top = top.min(m.top);
            right = right.max(m.left + m.width);
            bottom = bottom.max(m.top + m.height);
        }
        Some(PenMapping { left, top, width: right - left, height: bottom - top, orientation: 1 })
    }

    fn refresh(&mut self) {
        let resolved = self.resolve();
        if resolved != self.resolved {
            if let Some(m) = resolved {
                sky_feather_base::log::write(
                    "PEN-MAP",
                    &format!("output=({},{} {}x{}) orientation={}", m.left, m.top, m.width, m.height, m.orientation),
                );
            }
            self.resolved = resolved;
        }
    }
}

/// The sub-rectangle `area` (fractions) of `m`. A full or invalid area leaves `m` as is.
fn apply_area(m: PenMapping, (x, y, w, h): (f64, f64, f64, f64)) -> PenMapping {
    let valid = (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y) && w > 0.0 && h > 0.0 && x + w <= 1.0 + 1e-9 && y + h <= 1.0 + 1e-9;
    if !valid || (x == 0.0 && y == 0.0 && w == 1.0 && h == 1.0) {
        return m;
    }
    let scale = |base: i32, size: i32, fraction: f64| base + (size as f64 * fraction).round() as i32;
    PenMapping {
        left: scale(m.left, m.width, x),
        top: scale(m.top, m.height, y),
        width: ((m.width as f64 * w).round() as i32).max(1),
        height: ((m.height as f64 * h).round() as i32).max(1),
        orientation: m.orientation,
    }
}

/// Called by the output listener with every current output.
pub fn set_outputs(outputs: Vec<Output>) {
    let mut state = state();
    state.outputs = outputs;
    state.refresh();
}

/// Called by the tablet-binding listener with the compositor's settings of every tablet.
pub fn set_tablet_bindings(bindings: Vec<TabletBinding>) {
    let mut state = state();
    state.bindings = bindings;
    state.refresh();
}

/// Called by the app with the HID ids of the pen the reader is bound to.
pub fn set_active_pen(vendor_id: i32, product_id: i32) {
    let mut state = state();
    state.active_pen = Some((vendor_id, product_id));
    state.refresh();
}

/// The mapping in force right now (the resolved one, else the fallback).
pub fn current() -> PenMapping {
    state().resolved.unwrap_or(FALLBACK)
}

pub fn map(x: i32, y: i32, max_x: f64, max_y: f64) -> Point {
    current().to_screen(x, y, max_x, max_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(name: &str, left: i32, top: i32, width: i32, height: i32) -> Output {
        Output { name: Some(name.into()), mapping: PenMapping { left, top, width, height, orientation: 1 } }
    }

    fn state(bindings: Vec<TabletBinding>) -> State {
        State {
            outputs: vec![output("DP-1", 0, 0, 1920, 1080), output("eDP-1", 443, 1080, 2057, 1286)],
            bindings,
            active_pen: Some((1267, 16939)),
            resolved: None,
        }
    }

    fn binding(output_name: &str, map_to_workspace: bool, output_area: (f64, f64, f64, f64)) -> TabletBinding {
        TabletBinding { vendor_id: 1267, product_id: 16939, output_name: output_name.into(), map_to_workspace, output_area }
    }

    #[test]
    fn unbound_pen_goes_to_the_panel() {
        let m = state(vec![binding("", false, (0.0, 0.0, 1.0, 1.0))]).resolve().unwrap();
        assert_eq!((m.left, m.top, m.width, m.height), (443, 1080, 2057, 1286));
        assert_eq!(state(Vec::new()).resolve().unwrap().left, 443);
    }

    #[test]
    fn bound_output_wins_and_unknown_name_falls_back() {
        assert_eq!(state(vec![binding("DP-1", false, (0.0, 0.0, 1.0, 1.0))]).resolve().unwrap().top, 0);
        assert_eq!(state(vec![binding("HDMI-9", false, (0.0, 0.0, 1.0, 1.0))]).resolve().unwrap().top, 1080);
    }

    #[test]
    fn workspace_and_area() {
        let m = state(vec![binding("", true, (0.0, 0.0, 1.0, 1.0))]).resolve().unwrap();
        assert_eq!((m.left, m.top, m.width, m.height), (0, 0, 2500, 2366));
        let m = state(vec![binding("DP-1", false, (0.5, 0.0, 0.5, 0.5))]).resolve().unwrap();
        assert_eq!((m.left, m.top, m.width, m.height), (960, 0, 960, 540));
    }
}
