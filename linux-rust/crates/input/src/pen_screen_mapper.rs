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
//! and the app names the digitizers it reads ([`set_active_pens`]). Each one
//! gets its own mapping, recomputed whenever one of the three changes — the
//! event-driven equivalent of `Invalidate()` on WM_DISPLAYCHANGE.
//!
//! A pen bound to an output that is not present (disabled) and a pen the
//! compositor has not reported a binding for yet go to the built-in panel
//! (`eDP`, `LVDS`, `DSI`), else to the first output — unless the [`Policy`] set
//! with [`set_policy`] says to ignore such a pen: then [`map`] returns `None`
//! for it. With no output known at all [`map`] falls back to a plain stretch
//! onto a 1920×1080 rectangle.

use sky_feather_base::health::{self, Problem};
use sky_feather_base::pens::TabletId;
use sky_feather_base::Point;
use std::sync::{Arc, Mutex};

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

    /// The middle of the pixel `point` as fractions of this rectangle.
    fn fractions(&self, point: Point) -> (f64, f64) {
        let along = |at: i32, start: i32, size: i32| ((f64::from(at - start) + 0.5) / f64::from(size.max(1))).clamp(0.0, 1.0);
        (along(point.x, self.left, self.width), along(point.y, self.top, self.height))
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
    pub id: TabletId,
    /// The output the tablet is bound to; empty = the compositor's default.
    pub output_name: String,
    /// The tablet covers the whole desktop instead of one output.
    pub map_to_workspace: bool,
    /// The part of the target the tablet covers: x, y, width, height as fractions.
    pub output_area: (f64, f64, f64, f64),
}

/// What to do with a pen whose target is not known. `Default` (both false) sends
/// both cases to the panel, the single-pen behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Policy {
    /// A pen bound to an output that is not present is ignored instead of going to the panel.
    pub ignore_missing_output: bool,
    /// A pen without a compositor binding is ignored instead of going to the panel.
    pub ignore_unbound: bool,
}

/// Where one digitizer's input goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenTarget {
    Output(PenMapping),
    /// The pen's input is ignored (see [`Policy`]).
    Disabled,
}

struct State {
    outputs: Vec<Output>,
    bindings: Vec<TabletBinding>,
    pens: Vec<TabletId>,
    policy: Policy,
    /// The compositor's binding source ([`kwin_tablet_binding`](crate::kwin_tablet_binding)) delivered its last read.
    binding_source: bool,
    resolved: Vec<(TabletId, PenTarget)>,
}

const FALLBACK: PenMapping = PenMapping { left: 0, top: 0, width: 1920, height: 1080, orientation: 1 };

static STATE: Mutex<State> =
    Mutex::new(State {
        outputs: Vec::new(),
        bindings: Vec::new(),
        pens: Vec::new(),
        policy: Policy { ignore_missing_output: false, ignore_unbound: false },
        binding_source: false,
        resolved: Vec::new(),
    });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

type IgnoredListener = Arc<dyn Fn(TabletId) + Send + Sync>;

static IGNORED: Mutex<Option<IgnoredListener>> = Mutex::new(None);

/// `listener` is told of every pen whose input begins to be ignored (see [`Policy`]): its output
/// went away, or the compositor's binding of it did. A digitizer that goes quiet together with
/// its screen sends no report that would say so. One listener, the reader of the pens: a later
/// one takes the place of the earlier.
pub fn on_ignored(listener: impl Fn(TabletId) + Send + Sync + 'static) {
    *IGNORED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(listener));
}

/// Changes the state with `edit`, resolves every pen again and tells what follows from it.
fn change(edit: impl FnOnce(&mut State)) {
    let ignored = {
        let mut state = state();
        edit(&mut state);
        let ignored = state.refresh();
        publish_problem(state.problem());
        ignored
    };
    if ignored.is_empty() {
        return;
    }
    // Outside both locks: the listener takes the reader's locks, and a reader that holds its own
    // maps a point here.
    let listener = IGNORED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    if let Some(listener) = listener {
        for id in ignored {
            listener(id);
        }
    }
}

impl State {
    fn resolve(&self, pen: TabletId) -> PenTarget {
        let (Some(default), Some(workspace)) = (self.default_output(), self.workspace()) else {
            // No output known at all.
            return PenTarget::Output(FALLBACK);
        };
        match self.bindings.iter().find(|b| b.id == pen) {
            Some(b) if b.map_to_workspace => PenTarget::Output(apply_area(workspace, b.output_area)),
            Some(b) if !b.output_name.is_empty() => {
                match self.outputs.iter().find(|o| o.name.as_deref() == Some(b.output_name.as_str())) {
                    Some(o) => PenTarget::Output(apply_area(o.mapping, b.output_area)),
                    None if self.policy.ignore_missing_output => PenTarget::Disabled,
                    None => PenTarget::Output(apply_area(default, b.output_area)),
                }
            }
            Some(b) => PenTarget::Output(apply_area(default, b.output_area)),
            None if self.policy.ignore_unbound => PenTarget::Disabled,
            None => PenTarget::Output(default),
        }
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

    /// Resolves every pen again. Gives the pens whose input is ignored from now on.
    fn refresh(&mut self) -> Vec<TabletId> {
        let resolved: Vec<(TabletId, PenTarget)> = self.pens.iter().map(|&id| (id, self.resolve(id))).collect();
        let mut ignored = Vec::new();
        for &(id, target) in &resolved {
            if self.resolved.iter().any(|&(p, t)| p == id && t == target) {
                continue;
            }
            if target == PenTarget::Disabled {
                ignored.push(id);
            }
            let line = match target {
                PenTarget::Output(m) => {
                    format!("{id} output=({},{} {}x{}) orientation={}", m.left, m.top, m.width, m.height, m.orientation)
                }
                PenTarget::Disabled => match self.bindings.iter().find(|b| b.id == id) {
                    Some(b) => format!("{id} bound output {} is not present; its pen input is ignored", b.output_name),
                    None => format!("{id} has no compositor binding yet; its pen input is ignored"),
                },
            };
            sky_feather_base::log::write("PEN-MAP", &line);
        }
        self.resolved = resolved;
        ignored
    }

    /// Whether [`Problem::CompositorBinding`] is active for the current state.
    fn problem(&self) -> bool {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        binding_missing(self.binding_source, self.policy, desktop.as_deref())
    }
}

/// Reports or clears [`Problem::CompositorBinding`]. Called while the caller still holds the
/// state lock, so two threads cannot publish out of order; the health listener only posts to
/// the UI thread and never takes this lock.
fn publish_problem(active: bool) {
    if active {
        health::report(Problem::CompositorBinding, "org.kde.KWin");
    } else {
        health::clear(Problem::CompositorBinding);
    }
}

/// True when the compositor's pen binding cannot be read although it is needed: the
/// policy ignores a pen without a binding (2+ digitizers), or the session is KDE's,
/// where KWin owns the binding. On another compositor with one digitizer the mapper's
/// own default is the whole design and nothing is missing.
fn binding_missing(source_running: bool, policy: Policy, desktop: Option<&str>) -> bool {
    let kde = desktop.is_some_and(|names| names.split(':').any(|name| name.eq_ignore_ascii_case("KDE")));
    !source_running && (policy.ignore_unbound || kde)
}

/// The sub-rectangle `area` (fractions) of `m`. A full or invalid area leaves `m` as is.
/// The compositor gives the area on the unrotated screen and rotates afterwards, while `m` is
/// already rotated: the area is turned by the same rule as [`PenMapping::to_screen`] first.
fn apply_area(m: PenMapping, (x, y, w, h): (f64, f64, f64, f64)) -> PenMapping {
    let valid = (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y) && w > 0.0 && h > 0.0 && x + w <= 1.0 + 1e-9 && y + h <= 1.0 + 1e-9;
    if !valid || (x == 0.0 && y == 0.0 && w == 1.0 && h == 1.0) {
        return m;
    }
    let (x, y, w, h) = match m.orientation {
        2 => (y, 1.0 - x - w, h, w),
        3 => (1.0 - x - w, 1.0 - y - h, w, h),
        4 => (1.0 - y - h, x, h, w),
        _ => (x, y, w, h),
    };
    // 1 - 0.7 - 0.3 is a hair below zero.
    let (x, y) = (x.max(0.0), y.max(0.0));
    // Both ends are rounded and the size is their difference: rounding the start and the size
    // separately can end a pixel inside the neighbour. A sliver at the far edge keeps the last pixel.
    let cut = |size: i32, from: f64, length: f64| {
        let along = |fraction: f64| (f64::from(size) * fraction).round() as i32;
        let start = along(from).min(size - 1);
        (start, (along(from + length) - start).max(1))
    };
    let ((left, width), (top, height)) = (cut(m.width, x, w), cut(m.height, y, h));
    PenMapping {
        left: m.left + left,
        top: m.top + top,
        width,
        height,
        orientation: m.orientation,
    }
}

/// Called by the output listener with every current output.
pub fn set_outputs(outputs: Vec<Output>) {
    change(|state| state.outputs = outputs);
}

/// Called by the tablet-binding listener with the compositor's settings of every tablet.
pub fn set_tablet_bindings(bindings: Vec<TabletBinding>) {
    change(|state| state.bindings = bindings);
}

/// Called by the tablet-binding listener: whether the compositor's binding source is
/// running (its last read of the tablet settings succeeded). While it is not, and a
/// binding is needed, the pen reader's problem is reported to [`health`].
pub fn set_binding_source(running: bool) {
    let mut state = state();
    state.binding_source = running;
    publish_problem(state.problem());
}

/// Called by the app with the HID ids of every digitizer the reader is bound to.
pub fn set_active_pens(pens: Vec<TabletId>) {
    change(|state| state.pens = pens);
}

/// Called with the mapping policy for pens whose target is not known.
pub fn set_policy(policy: Policy) {
    change(|state| state.policy = policy);
}

/// The HID ids of every digitizer Sky Feather reads, as the app last set them.
pub fn active_pens() -> Vec<TabletId> {
    state().pens.clone()
}

/// `pen`'s raw coordinate on the desktop, or `None` when its input is ignored
/// (see [`Policy`]).
pub fn map(pen: TabletId, x: i32, y: i32, max_x: f64, max_y: f64) -> Option<Point> {
    let state = state();
    let target = state.resolved.iter().find(|&&(p, _)| p == pen).map(|&(_, t)| t).unwrap_or_else(|| state.resolve(pen));
    match target {
        PenTarget::Output(m) => Some(m.to_screen(x, y, max_x, max_y)),
        PenTarget::Disabled => None,
    }
}

/// Where `point` lies on the whole desktop, as fractions of its width and height: what an
/// absolute pointer reports, which the compositor spreads over all outputs. `None` while no
/// output is known.
pub fn on_desktop(point: Point) -> Option<(f64, f64)> {
    state().workspace().map(|desktop| desktop.fractions(point))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(name: &str, left: i32, top: i32, width: i32, height: i32) -> Output {
        Output { name: Some(name.into()), mapping: PenMapping { left, top, width, height, orientation: 1 } }
    }

    const PEN: TabletId = TabletId::new(1267, 16939);
    const MAIN: TabletId = TabletId::new(0x04F3, 0x4063);
    const LOWER: TabletId = TabletId::new(0x04F3, 0x4068);

    fn state(bindings: Vec<TabletBinding>) -> State {
        State {
            outputs: vec![output("DP-1", 0, 0, 1920, 1080), output("eDP-1", 443, 1080, 2057, 1286)],
            bindings,
            pens: vec![PEN],
            policy: Policy::default(),
            binding_source: true,
            resolved: Vec::new(),
        }
    }

    const IGNORE_BOTH: Policy = Policy { ignore_missing_output: true, ignore_unbound: true };

    fn with_policy(mut s: State, policy: Policy) -> State {
        s.policy = policy;
        s
    }

    fn binding(output_name: &str, map_to_workspace: bool, output_area: (f64, f64, f64, f64)) -> TabletBinding {
        TabletBinding { id: PEN, output_name: output_name.into(), map_to_workspace, output_area }
    }

    fn bound(id: TabletId, output_name: &str) -> TabletBinding {
        TabletBinding { id, output_name: output_name.into(), map_to_workspace: false, output_area: (0.0, 0.0, 1.0, 1.0) }
    }

    fn mapping(target: PenTarget) -> PenMapping {
        match target {
            PenTarget::Output(m) => m,
            PenTarget::Disabled => panic!("expected an output, got Disabled"),
        }
    }

    #[test]
    fn unbound_pen_goes_to_the_panel() {
        let m = mapping(state(vec![binding("", false, (0.0, 0.0, 1.0, 1.0))]).resolve(PEN));
        assert_eq!((m.left, m.top, m.width, m.height), (443, 1080, 2057, 1286));
        assert_eq!(mapping(state(Vec::new()).resolve(PEN)).left, 443);
    }

    #[test]
    fn bound_output_wins_and_absent_output_disables() {
        assert_eq!(mapping(state(vec![binding("DP-1", false, (0.0, 0.0, 1.0, 1.0))]).resolve(PEN)).top, 0);
        let missing = with_policy(state(vec![binding("HDMI-9", false, (0.0, 0.0, 1.0, 1.0))]), Policy { ignore_missing_output: true, ignore_unbound: false });
        assert_eq!(missing.resolve(PEN), PenTarget::Disabled);
    }

    #[test]
    fn default_policy_sends_missing_output_and_unbound_pen_to_the_panel() {
        // HEAD's single-pen behaviour: nothing is ignored.
        let m = mapping(state(vec![binding("HDMI-9", false, (0.0, 0.0, 1.0, 1.0))]).resolve(PEN));
        assert_eq!((m.left, m.top, m.width, m.height), (443, 1080, 2057, 1286));
        let m = mapping(state(vec![binding("HDMI-9", false, (0.5, 0.0, 0.5, 0.5))]).resolve(PEN));
        assert_eq!((m.left, m.top), (443 + 1029, 1080));
        let m = mapping(state(Vec::new()).resolve(PEN));
        assert_eq!((m.left, m.top, m.width, m.height), (443, 1080, 2057, 1286));
    }

    #[test]
    fn ignoring_policy_disables_missing_output_and_unbound_pen() {
        let missing = with_policy(state(vec![binding("HDMI-9", false, (0.0, 0.0, 1.0, 1.0))]), IGNORE_BOTH);
        assert_eq!(missing.resolve(PEN), PenTarget::Disabled);
        assert_eq!(with_policy(state(Vec::new()), IGNORE_BOTH).resolve(PEN), PenTarget::Disabled);
        // A present binding is not affected by the policy.
        let bound = with_policy(state(vec![binding("DP-1", false, (0.0, 0.0, 1.0, 1.0))]), IGNORE_BOTH);
        assert_eq!(mapping(bound.resolve(PEN)).top, 0);
    }

    #[test]
    fn workspace_and_area() {
        let m = mapping(state(vec![binding("", true, (0.0, 0.0, 1.0, 1.0))]).resolve(PEN));
        assert_eq!((m.left, m.top, m.width, m.height), (0, 0, 2500, 2366));
        let m = mapping(state(vec![binding("DP-1", false, (0.5, 0.0, 0.5, 0.5))]).resolve(PEN));
        assert_eq!((m.left, m.top, m.width, m.height), (960, 0, 960, 540));
    }

    #[test]
    fn the_area_is_cut_from_the_unrotated_screen() {
        for orientation in 1..=4 {
            let (width, height) = if matches!(orientation, 2 | 4) { (1000, 2000) } else { (2000, 1000) };
            let full = PenMapping { left: 100, top: 50, width, height, orientation };
            for (x, y, w, h) in [(0.0, 0.0, 0.5, 1.0), (0.1, 0.2, 0.3, 0.5)] {
                let cut = apply_area(full, (x, y, w, h));
                for (nx, ny) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)] {
                    let got = cut.to_screen((nx * 1000.0) as i32, (ny * 1000.0) as i32, 1000.0, 1000.0);
                    // Area first (in the pen's frame), then the rotation.
                    let (ax, ay) = (x + nx * w, y + ny * h);
                    let want = full.to_screen((ax * 1000.0).round() as i32, (ay * 1000.0).round() as i32, 1000.0, 1000.0);
                    assert!(
                        (got.x - want.x).abs() <= 2 && (got.y - want.y).abs() <= 2,
                        "orientation {orientation}, area {:?}, pen ({nx},{ny}): ({},{}) instead of ({},{})",
                        (x, y, w, h), got.x, got.y, want.x, want.y
                    );
                }
            }
        }
    }

    #[test]
    fn a_point_of_any_output_is_found_on_the_whole_desktop() {
        // KWin: the pointer goes to fraction * (width, height) of the box around all outputs.
        let desktop = state(Vec::new()).workspace().unwrap();
        for point in [Point::new(0, 0), Point::new(1919, 1079), Point::new(443, 1080), Point::new(2499, 2365)] {
            let (x, y) = desktop.fractions(point);
            assert_eq!(((x * 2500.0) as i32, (y * 2366.0) as i32), (point.x, point.y));
        }
    }

    #[test]
    fn two_pens_map_to_their_own_outputs() {
        let s = state(vec![bound(MAIN, "eDP-1"), bound(LOWER, "DP-1")]);
        assert_eq!(mapping(s.resolve(MAIN)).top, 1080);
        assert_eq!(mapping(s.resolve(LOWER)).top, 0);
    }

    #[test]
    fn two_identical_pens_map_to_their_own_outputs() {
        let twin = TabletId { instance: 1, ..MAIN };
        let s = state(vec![bound(MAIN, "eDP-1"), bound(twin, "DP-1")]);
        assert_eq!(mapping(s.resolve(MAIN)).top, 1080);
        assert_eq!(mapping(s.resolve(twin)).top, 0);
        // A twin KWin does not know is unbound, not the first device's output.
        let alone = with_policy(state(vec![bound(MAIN, "eDP-1")]), IGNORE_BOTH);
        assert_eq!(alone.resolve(twin), PenTarget::Disabled);
    }

    #[test]
    fn a_pen_whose_output_goes_away_is_told_ignored_once_each_time() {
        let mut s = with_policy(state(vec![bound(MAIN, "eDP-1"), bound(LOWER, "DP-1")]), IGNORE_BOTH);
        s.pens = vec![MAIN, LOWER];
        let (both, upper_only) = (s.outputs.clone(), vec![s.outputs[1].clone()]);
        assert!(s.refresh().is_empty());
        // The lower screen is switched off: its pen is ignored from now on, the other is not.
        s.outputs = upper_only.clone();
        assert_eq!(s.refresh(), vec![LOWER]);
        // Nothing changed for it since.
        s.outputs[0].mapping.left = 0;
        assert!(s.refresh().is_empty());
        // Back and away again is said again.
        s.outputs = both;
        assert!(s.refresh().is_empty());
        s.outputs = upper_only;
        assert_eq!(s.refresh(), vec![LOWER]);
        // So is a pen that loses its binding.
        s.bindings.remove(0);
        assert_eq!(s.refresh(), vec![MAIN]);
    }

    #[test]
    fn pen_on_disabled_output_is_ignored_and_returns_on_enable() {
        // `resolve`, not `refresh`: `refresh` writes PEN-MAP lines into the app's real log.
        let mut s = with_policy(state(vec![bound(MAIN, "eDP-1"), bound(LOWER, "DP-1")]), IGNORE_BOTH);
        s.outputs = vec![output("eDP-1", 443, 1080, 2057, 1286)];
        assert_eq!(s.resolve(LOWER), PenTarget::Disabled);
        assert_eq!(mapping(s.resolve(MAIN)).top, 1080);
        s.outputs = vec![output("DP-1", 0, 0, 1920, 1080), output("eDP-1", 443, 1080, 2057, 1286)];
        assert_eq!(mapping(s.resolve(LOWER)).top, 0);
        assert_eq!(mapping(s.resolve(MAIN)).top, 1080);
    }

    #[test]
    fn missing_binding_source_is_a_problem_only_where_it_is_needed() {
        let ignore = Policy { ignore_missing_output: true, ignore_unbound: true };
        // Running source: never a problem.
        assert!(!binding_missing(true, ignore, Some("KDE")));
        // 2+ digitizers (unbound pens ignored): a problem on any desktop.
        assert!(binding_missing(false, ignore, Some("GNOME")));
        assert!(binding_missing(false, ignore, None));
        // One digitizer on KDE (KWin owns the binding): a problem.
        assert!(binding_missing(false, Policy::default(), Some("KDE")));
        assert!(binding_missing(false, Policy::default(), Some("ubuntu:KDE")));
        // One digitizer elsewhere: the mapper's default is the design.
        assert!(!binding_missing(false, Policy::default(), Some("GNOME")));
        assert!(!binding_missing(false, Policy::default(), Some("sway")));
        assert!(!binding_missing(false, Policy::default(), None));
    }

    // The only test that uses the process-global mapper state and registry.
    #[test]
    fn concurrent_changes_leave_the_registry_equal_to_the_state() {
        set_policy(Policy { ignore_missing_output: true, ignore_unbound: true });
        let threads: Vec<_> = (0..4)
            .map(|n| {
                std::thread::spawn(move || {
                    for i in 0..500 {
                        set_binding_source((i + n) % 2 == 0);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let wanted = !super::state().binding_source;
        let shown = health::active().iter().any(|(problem, _)| *problem == Problem::CompositorBinding);
        assert_eq!(shown, wanted);
    }
}

#[cfg(test)]
mod mapper_random {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545F4914F6CDD1D)
        }
        fn range(&mut self, a: i32, b: i32) -> i32 {
            a + (self.next() % (b - a + 1) as u64) as i32
        }
        fn unit(&mut self) -> f64 {
            (self.next() % 1_000_001) as f64 / 1e6
        }
    }

    fn inside(m: PenMapping, p: Point) -> bool {
        p.x >= m.left && p.x < m.left + m.width && p.y >= m.top && p.y < m.top + m.height
    }

    #[test]
    fn to_screen_stays_inside_hits_corners_and_is_monotonic() {
        let mut rng = Rng(21);
        for case in 0..100_000 {
            let m = PenMapping {
                left: rng.range(-8000, 8000),
                top: rng.range(-8000, 8000),
                width: rng.range(1, 8000),
                height: rng.range(1, 8000),
                orientation: rng.range(0, 6) as u32,
            };
            let max = [1.0, 2.0, 100.0, 30000.0, 65535.0][(rng.next() % 5) as usize];
            let (x, y) = (rng.range(-100, 70000), rng.range(-100, 70000));
            let p = m.to_screen(x, y, max, max);
            assert!(inside(m, p), "seed 21 case {case}: {m:?} {x},{y}/{max} -> {p:?}");
            let q = m.to_screen(x.saturating_add(rng.range(0, 500)), y, max, max);
            let (dx, dy) = (q.x - p.x, q.y - p.y);
            let ok = match m.orientation {
                2 => dx == 0 && dy <= 0,
                3 => dx <= 0 && dy == 0,
                4 => dx == 0 && dy >= 0,
                _ => dx >= 0 && dy == 0,
            };
            assert!(ok, "seed 21 case {case}: along x {m:?} {p:?} {q:?}");
            let max_i = max as i32;
            let (r, b) = (m.left + m.width - 1, m.top + m.height - 1);
            let (l, t) = (m.left, m.top);
            let corners = [(0, 0), (max_i, 0), (max_i, max_i), (0, max_i)];
            let turned = match m.orientation {
                2 => [(l, b), (l, t), (r, t), (r, b)],
                3 => [(r, b), (l, b), (l, t), (r, t)],
                4 => [(r, t), (r, b), (l, b), (l, t)],
                _ => [(l, t), (r, t), (r, b), (l, b)],
            };
            for (c, want) in corners.iter().zip(turned) {
                let got = m.to_screen(c.0, c.1, max, max);
                assert_eq!((got.x, got.y), want, "seed 21 case {case}: corner {c:?} {m:?}");
            }
            let (fx, fy) = m.fractions(Point::new(rng.range(-20000, 20000), rng.range(-20000, 20000)));
            assert!((0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy), "seed 21 case {case}");
        }
    }

    /// Any valid area, up to the far edge too, stays inside the output.
    #[test]
    fn areas_up_to_the_far_edge_stay_inside() {
        let mut rng = Rng(22);
        for case in 0..200_000 {
            let m = PenMapping { left: rng.range(-4000, 4000), top: rng.range(-4000, 4000), width: rng.range(200, 8000), height: rng.range(200, 8000), orientation: 1 };
            let (x, y) = (rng.unit().min(0.999_999), rng.unit().min(0.999_999));
            let tiny = rng.next().is_multiple_of(5);
            let to_edge = rng.next().is_multiple_of(3);
            let length = |from: f64, part: f64| match (tiny, to_edge) {
                (true, _) => 1e-6_f64.min(1.0 - from),
                (_, true) => 1.0 - from,
                _ => (part * (1.0 - from)).max(1e-9),
            };
            let (w, h) = (length(x, rng.unit()), length(y, rng.unit()));
            let a = apply_area(m, (x, y, w, h));
            let far = a.to_screen(100, 100, 100.0, 100.0);
            assert!(inside(m, far) && inside(m, a.to_screen(0, 0, 100.0, 100.0)), "seed 22 case {case}: {m:?} {:?} -> {a:?}", (x, y, w, h));
        }
    }

    /// The smallest realistic case: the right half of a 1.4-scaled 2880 px panel (2057 logical).
    #[test]
    fn a_right_half_area_ends_where_its_output_ends() {
        let panel = PenMapping { left: 0, top: 0, width: 2057, height: 1286, orientation: 1 };
        for width in [1280, 1366, 1440, 1536, 1600, 1707, 1920, 2048, 2057, 2194, 2560, 2880, 3440, 3840] {
            for percent in 1..100 {
                let x = f64::from(percent) / 100.0;
                let a = apply_area(PenMapping { width, ..panel }, (x, 0.0, 1.0 - x, 1.0));
                assert_eq!(a.left + a.width, width, "{width} px from {percent} %: {a:?}");
            }
        }
        // A sliver that would round to the neighbour's first pixel keeps the output's last one.
        let sliver = apply_area(panel, (0.9999, 0.0, 0.0001, 1.0));
        assert_eq!((sliver.left, sliver.width), (2056, 1));
    }
}
