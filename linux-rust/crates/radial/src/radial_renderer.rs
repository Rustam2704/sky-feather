use cosmic_text::{
    Align, Attrs, Buffer, Color as TextColor, Ellipsize, EllipsizeHeightLimit, Family, FontSystem,
    Metrics, Shaping, SwashCache, Weight, Wrap,
};
use sky_feather_base::{ActionKind, ButtonBinding, RadialBinding};
use tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, IntRect, LineJoin, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, RadialGradient, Shader, SpreadMode, Stroke, Transform,
};

/// The one place the radial ring is drawn. Both the live menu and the settings
/// preview render through this, so they stay identical instead of drifting as two
/// hand-kept copies.
pub const SIZE: f64 = 378.0;
/// The ring is drawn at 0.8 of the window. Ring sectors grow to 0.9, while the
/// centre keeps its original growth to 1.0.
pub const SCALE: f64 = 0.8;
pub const CX: f64 = 189.0;
pub const CY: f64 = 189.0;
pub const OUTER: f64 = 180.0 * SCALE;
pub const INNER: f64 = 22.0 * SCALE;
const LABEL_RADIUS: f64 = 122.0 * SCALE;
const LABEL_FONT_SIZE: f64 = 14.0 * SCALE;
const LABEL_BOX_WIDTH: f64 = 82.0 * SCALE;
const LABEL_BOX_HEIGHT: f64 = 44.0 * SCALE;
const LABEL_WEIGHT: u16 = 600;

pub const NORMAL_OPACITY: f64 = 0.5;
pub const HOVER_OPACITY: f64 = 0.9;
pub const HOVER_BACKGROUND_OPACITY: f64 = 0.8;
pub const HOVER_SCALE: f64 = 1.0 / SCALE;
pub const SECTOR_HOVER_SCALE: f64 = 0.9 / SCALE;
pub const BITMAP_SUPERSAMPLING: f64 = 2.0;
pub const HOVER_DURATION_MS: u64 = 150;
pub const CENTER_REGION: i32 = 8;

/// Line height of "Segoe UI" relative to its font size (WPF's default line spacing).
const LINE_HEIGHT_FACTOR: f32 = 1.33;

/// A rectangle in DIPs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct RadialBitmapTile {
    pub source: Pixmap,
    pub bounds: Rect,
}

pub struct RadialBitmapCache {
    pub background: Pixmap,
    /// 9 tiles: sectors 0..7, centre 8.
    pub normal_regions: Vec<RadialBitmapTile>,
    pub highlights: Vec<RadialBitmapTile>,
    /// `HOVER_SCALE * BITMAP_SUPERSAMPLING`.
    pub render_scale: f64,
}

// ---------------------------------------------------------------- colours

const HIGHLIGHT_FILL: (u8, u8, u8, u8) = (0x00, 0xB7, 0xFF, 255);
const SEGMENT_STROKE: (u8, u8, u8, u8) = (70, 70, 70, 225);
const CENTER_STROKE: (u8, u8, u8, u8) = (115, 115, 115, 235);
// Bright, near-white core for the neon edge (laser-blade look); the glow colour is
// the same blue as the fill.
const NEON_STROKE: (u8, u8, u8, u8) = (0xCC, 0xF3, 0xFF, 255);
const CENTER_FILL: (u8, u8, u8, u8) = (25, 25, 25, 245);
const DIVIDER_STROKE: (u8, u8, u8, u8) = (92, 92, 92, 210);
const RIM_STROKE: (u8, u8, u8, u8) = (72, 72, 72, 220);

fn color(c: (u8, u8, u8, u8)) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, c.3)
}

fn solid(c: (u8, u8, u8, u8)) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(color(c));
    paint.anti_alias = true;
    paint
}

// ---------------------------------------------------------------- state

/// What is visible, and at what opacity, for one sector group.
#[derive(Clone, Copy)]
struct SectorLook {
    /// Opacity of the group canvas (multiplies the children).
    group: f32,
    segment: f32,
    /// The editor's hover look fills the normal segment with the highlight colour.
    segment_highlight_fill: bool,
    label: f32,
    highlight_segment: f32,
    highlight_label: f32,
}

#[derive(Clone, Copy)]
struct CenterLook {
    group: f32,
    ellipse: f32,
    glyph: f32,
    highlighted: bool,
}

/// The whole ring as a tree of opacities, equivalent to the element tree `Draw` builds
/// after `RenderState` has toggled it.
#[derive(Clone, Copy)]
struct State {
    sectors: [SectorLook; 8],
    dividers: f32,
    rim: f32,
    center: CenterLook,
}

impl State {
    /// The ring as `Draw` leaves it, with the highlight layers invisible.
    fn normal() -> Self {
        let sector = SectorLook {
            group: 1.0,
            segment: NORMAL_OPACITY as f32,
            segment_highlight_fill: false,
            label: NORMAL_OPACITY as f32,
            highlight_segment: 0.0,
            highlight_label: 0.0,
        };
        State {
            sectors: [sector; 8],
            dividers: NORMAL_OPACITY as f32,
            rim: NORMAL_OPACITY as f32,
            center: CenterLook {
                group: 1.0,
                ellipse: NORMAL_OPACITY as f32,
                glyph: NORMAL_OPACITY as f32,
                highlighted: false,
            },
        }
    }

    /// Every top-level child at opacity 0.
    fn hidden() -> Self {
        let mut state = State::normal();
        for sector in &mut state.sectors {
            sector.group = 0.0;
        }
        state.dividers = 0.0;
        state.rim = 0.0;
        state.center.group = 0.0;
        state
    }
}

// ---------------------------------------------------------------- geometry

fn point(cx: f64, cy: f64, r: f64, deg: f64) -> (f64, f64) {
    let a = deg * std::f64::consts::PI / 180.0;
    (cx + a.cos() * r, cy + a.sin() * r)
}

/// Appends a circular arc around (cx, cy) from `from` to `to` degrees (increasing =
/// clockwise on screen) as cubic Béziers of at most 90 degrees each. The current point
/// must already be at the arc start.
fn arc_to(pb: &mut PathBuilder, cx: f64, cy: f64, r: f64, from: f64, to: f64) {
    let pieces = ((to - from).abs() / 90.0).ceil().max(1.0);
    let step = (to - from) / pieces;
    let mut a0 = from;
    for _ in 0..pieces as usize {
        let a1 = a0 + step;
        let r0 = a0 * std::f64::consts::PI / 180.0;
        let r1 = a1 * std::f64::consts::PI / 180.0;
        let t = 4.0 / 3.0 * ((r1 - r0) / 4.0).tan();
        let c1 = (cx + r * (r0.cos() - t * r0.sin()), cy + r * (r0.sin() + t * r0.cos()));
        let c2 = (cx + r * (r1.cos() + t * r1.sin()), cy + r * (r1.sin() - t * r1.cos()));
        let e = (cx + r * r1.cos(), cy + r * r1.sin());
        pb.cubic_to(
            c1.0 as f32, c1.1 as f32, c2.0 as f32, c2.1 as f32, e.0 as f32, e.1 as f32,
        );
        a0 = a1;
    }
}

fn move_to(pb: &mut PathBuilder, p: (f64, f64)) {
    pb.move_to(p.0 as f32, p.1 as f32);
}

fn line_to(pb: &mut PathBuilder, p: (f64, f64)) {
    pb.line_to(p.0 as f32, p.1 as f32);
}

fn quad_to(pb: &mut PathBuilder, control: (f64, f64), end: (f64, f64)) {
    pb.quad_to(control.0 as f32, control.1 as f32, end.0 as f32, end.1 as f32);
}

fn ring_segment(cx: f64, cy: f64, inner: f64, outer: f64, start: f64, end: f64) -> Option<Path> {
    let mut pb = PathBuilder::new();
    move_to(&mut pb, point(cx, cy, outer, start));
    arc_to(&mut pb, cx, cy, outer, start, end);
    line_to(&mut pb, point(cx, cy, inner, end));
    arc_to(&mut pb, cx, cy, inner, end, start);
    pb.close();
    pb.finish()
}

/// Exact bounding box (DIPs) of `ring_segment`: the arc end points plus the axis-extreme
/// points of both arcs that fall inside the angular range.
fn ring_segment_bounds(cx: f64, cy: f64, inner: f64, outer: f64, start: f64, end: f64) -> (f64, f64, f64, f64) {
    let mut pts = vec![
        point(cx, cy, outer, start),
        point(cx, cy, outer, end),
        point(cx, cy, inner, start),
        point(cx, cy, inner, end),
    ];
    let mut k = (start / 90.0).ceil() * 90.0;
    while k < end {
        pts.push(point(cx, cy, outer, k));
        pts.push(point(cx, cy, inner, k));
        k += 90.0;
    }
    let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in pts {
        b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
    }
    b
}

fn rounded_ring_segment(
    cx: f64, cy: f64, inner: f64, outer: f64, start: f64, end: f64, corner: f64,
) -> Option<Path> {
    let hi = (inner * 0.35).min((outer - inner) * 0.2);
    let corner = corner.max(0.5).min(hi);
    let outer_angle = corner / outer * 180.0 / std::f64::consts::PI;
    let inner_angle = corner / inner * 180.0 / std::f64::consts::PI;
    let p = |r: f64, deg: f64| point(cx, cy, r, deg);
    let mut pb = PathBuilder::new();
    move_to(&mut pb, p(outer, start + outer_angle));
    arc_to(&mut pb, cx, cy, outer, start + outer_angle, end - outer_angle);
    quad_to(&mut pb, p(outer, end), p(outer - corner, end));
    line_to(&mut pb, p(inner + corner, end));
    quad_to(&mut pb, p(inner, end), p(inner, end - inner_angle));
    arc_to(&mut pb, cx, cy, inner, end - inner_angle, start + inner_angle);
    quad_to(&mut pb, p(inner, start), p(inner + corner, start));
    line_to(&mut pb, p(outer - corner, start));
    quad_to(&mut pb, p(outer, start), p(outer, start + outer_angle));
    pb.close();
    pb.finish()
}

// ---------------------------------------------------------------- painter

/// Target pixmap plus one reusable scratch pixmap for group opacity.
struct Painter {
    target: Pixmap,
    scratch: Pixmap,
    render_scale: f64,
}

fn new_pixmap(width: u32, height: u32) -> Pixmap {
    match Pixmap::new(width.max(1), height.max(1)) {
        Some(p) => p,
        // 1x1 is a constant size that always fits; this is not external data.
        None => Pixmap::new(1, 1).expect("1x1 pixmap"),
    }
}

impl Painter {
    fn new(render_scale: f64) -> Self {
        let px = (SIZE * render_scale).ceil() as u32;
        Painter {
            target: new_pixmap(px, px),
            scratch: new_pixmap(px, px),
            render_scale,
        }
    }

    fn transform(&self) -> Transform {
        Transform::from_scale(self.render_scale as f32, self.render_scale as f32)
    }

    /// Draws with GROUP opacity: the element at full strength into scratch, then
    /// composited onto the target with `opacity`. `draw` returns the pixel area it
    /// touched; only that area is composited and then cleared, so the scratch is fully
    /// transparent between layers and a small element does not cost a whole-canvas pass.
    fn layer<F: FnOnce(&mut Pixmap, Transform) -> Option<tiny_skia::Rect>>(&mut self, opacity: f32, draw: F) {
        if opacity <= 0.0 {
            return;
        }
        let ts = self.transform();
        if opacity >= 1.0 {
            draw(&mut self.target, ts);
            return;
        }
        let Some(area) = draw(&mut self.scratch, ts).and_then(|touched| pixel_area(touched, &self.scratch))
        else {
            return;
        };
        let paint = PixmapPaint {
            opacity,
            blend_mode: BlendMode::SourceOver,
            ..PixmapPaint::default()
        };
        if let Some(part) = self.scratch.clone_rect(area) {
            self.target.draw_pixmap(area.x(), area.y(), part.as_ref(), &paint, Transform::identity(), None);
        }
        clear_area(&mut self.scratch, area);
    }
}

/// `touched` rounded out to whole pixels, with one pixel of anti-aliasing margin,
/// clipped to the pixmap.
fn pixel_area(touched: tiny_skia::Rect, pix: &Pixmap) -> Option<IntRect> {
    let left = (touched.left().floor() as i32 - 1).max(0);
    let top = (touched.top().floor() as i32 - 1).max(0);
    let right = (touched.right().ceil() as i32 + 1).min(pix.width() as i32);
    let bottom = (touched.bottom().ceil() as i32 + 1).min(pix.height() as i32);
    IntRect::from_ltrb(left, top, right, bottom)
}

fn clear_area(pix: &mut Pixmap, area: IntRect) {
    let width = pix.width() as usize;
    let (left, right) = (area.left() as usize, area.right() as usize);
    let pixels = pix.pixels_mut();
    for y in area.top() as usize..area.bottom() as usize {
        pixels[y * width + left..y * width + right].fill(tiny_skia::PremultipliedColorU8::TRANSPARENT);
    }
}

fn union(a: Option<tiny_skia::Rect>, b: Option<tiny_skia::Rect>) -> Option<tiny_skia::Rect> {
    match (a, b) {
        (Some(a), Some(b)) => tiny_skia::Rect::from_ltrb(
            a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom()),
        ),
        (a, b) => a.or(b),
    }
}

/// Paints the path and returns the pixel area the paint can reach (the stroke outline
/// included, with its joins).
fn fill_and_stroke(
    pix: &mut Pixmap, ts: Transform, path: &Path, fill: Option<&Paint>, stroke: Option<(&Paint, &Stroke)>,
) -> Option<tiny_skia::Rect> {
    let mut touched = None;
    if let Some(paint) = fill {
        pix.fill_path(path, paint, FillRule::Winding, ts, None);
        touched = union(touched, path.clone().transform(ts).map(|p| p.bounds()));
    }
    if let Some((paint, s)) = stroke {
        pix.stroke_path(path, paint, s, ts, None);
        let outline = path.stroke(s, ts.get_scale().0.max(ts.get_scale().1));
        touched = union(touched, outline.and_then(|p| p.transform(ts)).map(|p| p.bounds()));
    }
    touched
}

fn stroke_of(width: f32, join: LineJoin) -> Stroke {
    Stroke {
        width,
        miter_limit: 10.0,
        line_join: join,
        ..Stroke::default()
    }
}

/// `RadialGradientBrush` relative to the bounding box (centre/origin 0.5, radii 0.72).
fn normal_fill_shader(bounds: (f64, f64, f64, f64)) -> Option<Shader<'static>> {
    let (x0, y0, x1, y1) = bounds;
    let (w, h) = (x1 - x0, y1 - y0);
    let stops = vec![
        GradientStop::new(0.0, Color::from_rgba8(6, 6, 6, 232)),
        GradientStop::new(0.68, Color::from_rgba8(12, 12, 12, 244)),
        GradientStop::new(1.0, Color::from_rgba8(25, 25, 25, 238)),
    ];
    let c = tiny_skia::Point::from_xy(0.0, 0.0);
    // Unit circle scaled to the 0.72·w × 0.72·h ellipse around the bbox centre.
    let transform = Transform::from_scale((0.72 * w) as f32, (0.72 * h) as f32)
        .post_translate(((x0 + x1) / 2.0) as f32, ((y0 + y1) / 2.0) as f32);
    RadialGradient::new(c, 0.0, c, 1.0, stops, SpreadMode::Pad, transform)
}

// ---------------------------------------------------------------- text

/// How many lines of text of `font_px` a box `box_h` high holds.
fn lines_in(box_h: f32, font_px: f32) -> usize {
    ((box_h / (font_px * LINE_HEIGHT_FACTOR)).floor() as usize).max(1)
}

/// The lines of `text` as the ring lays them out: wrapped at `wrap_width` when it is given, and
/// with `ellipsis_after` cut to that many lines, the last of them ending in an ellipsis.
fn laid_out(
    fs: &mut FontSystem, text: &str, weight: u16, font_px: f32, wrap_width: Option<f32>, ellipsis_after: Option<usize>,
) -> Buffer {
    let mut buffer = Buffer::new(fs, Metrics::new(font_px, font_px * LINE_HEIGHT_FACTOR));
    // WPF's `TextWrapping.Wrap`: by word, and a word wider than the box breaks inside.
    buffer.set_wrap(if wrap_width.is_some() { Wrap::WordOrGlyph } else { Wrap::None });
    if let Some(lines) = ellipsis_after {
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(lines)));
    }
    buffer.set_size(wrap_width, None);
    let attrs = Attrs::new().family(Family::SansSerif).weight(Weight(weight));
    buffer.set_text(text, &attrs, Shaping::Advanced, Some(Align::Center));
    buffer.shape_until_scroll(fs, false);
    buffer
}

/// The lines of `text` as the ring paints them in a box `box_h` high, and whether that is all of
/// the text. A wrapped text longer than its box ends in an ellipsis on the last line that fits, as
/// WPF's `TextTrimming.CharacterEllipsis` does: it does not run over the neighbours and the ring.
/// Only such a text is laid out for the ellipsis: that layout keeps the blank its last line was
/// broken at, which puts a text that fits off the centre and cuts one that fits to the letter.
fn shown(
    fs: &mut FontSystem, text: &str, weight: u16, font_px: f32, wrap_width: Option<f32>, box_h: f32,
) -> (Buffer, bool) {
    let whole = laid_out(fs, text, weight, font_px, wrap_width, None);
    let room = lines_in(box_h, font_px);
    if wrap_width.is_none() || whole.layout_runs().count() <= room {
        return (whole, true);
    }
    (laid_out(fs, text, weight, font_px, wrap_width, Some(room)), false)
}

/// Whether the menu shows `name` whole in a sector: on the lines the label's box holds, with no
/// ellipsis. The settings ask this before they take a name; the answer is the one `draw_text`
/// paints by, at the size the menu is drawn in.
pub fn name_fits(name: &str) -> bool {
    let scale = (HOVER_SCALE * BITMAP_SUPERSAMPLING) as f32;
    let (font_px, box_w, box_h) =
        (LABEL_FONT_SIZE as f32 * scale, LABEL_BOX_WIDTH as f32 * scale, LABEL_BOX_HEIGHT as f32 * scale);
    shown(&mut fonts().0, name, LABEL_WEIGHT, font_px, Some(box_w), box_h).1
}

/// The centre's sign for a touch that only closes the menu.
pub const CANCEL_GLYPH: &str = "×";
/// The centre's sign for a right click; drawn as a mouse with its right button lit.
pub const RIGHT_CLICK_GLYPH: &str = "\u{1F5B1}";

/// The sign of an action that has one. The centre shows the name of any other action.
fn center_sign(kind: ActionKind) -> Option<&'static str> {
    match kind {
        ActionKind::None => Some(CANCEL_GLYPH),
        ActionKind::RightClick => Some(RIGHT_CLICK_GLYPH),
        ActionKind::Keys | ActionKind::ScreenClip | ActionKind::RadialMenu => None,
    }
}

/// What the centre of the menu shows for its binding: what a touch of it does.
pub fn center_glyph(center: &ButtonBinding) -> &str {
    center_sign(center.kind).unwrap_or(&center.name)
}

/// The one line of a name in the centre, in menu units: its width and the height it is laid out in.
fn center_name_box() -> (f64, f64) {
    let line = LABEL_FONT_SIZE * f64::from(LINE_HEIGHT_FACTOR);
    // The chord of the centre's circle at the top and the bottom of the line, less the rim.
    let width = 2.0 * (INNER * INNER - line * line / 4.0).sqrt() - 4.0;
    (width, line * 1.5)
}

/// Whether the centre shows all of `name` for an action of `kind`: it has one short line, and
/// an action with a sign of its own shows no name at all.
pub fn center_name_fits(kind: ActionKind, name: &str) -> bool {
    if center_sign(kind).is_some() {
        return true;
    }
    let scale = (HOVER_SCALE * BITMAP_SUPERSAMPLING) as f32;
    let (width, height) = center_name_box();
    shown(&mut fonts().0, name, LABEL_WEIGHT, LABEL_FONT_SIZE as f32 * scale, Some(width as f32 * scale), height as f32 * scale).1
}

/// A mouse seen from above, `height` tall around the centre of the menu: its outline, its right
/// button, and the lines between the buttons and under them.
fn mouse(height: f64) -> Option<(Path, Path, Path)> {
    let r = height * 0.32;
    let (left, right, top, bottom) = (CX - r, CX + r, CY - height / 2.0, CY + height / 2.0);
    let buttons = top + height * 0.42;
    let mut body = PathBuilder::new();
    move_to(&mut body, (left, top + r));
    arc_to(&mut body, CX, top + r, r, 180.0, 360.0);
    line_to(&mut body, (right, bottom - r));
    arc_to(&mut body, CX, bottom - r, r, 0.0, 180.0);
    body.close();
    let mut button = PathBuilder::new();
    move_to(&mut button, (CX, top));
    arc_to(&mut button, CX, top + r, r, 270.0, 360.0);
    line_to(&mut button, (right, buttons));
    line_to(&mut button, (CX, buttons));
    button.close();
    let mut lines = PathBuilder::new();
    move_to(&mut lines, (left, buttons));
    line_to(&mut lines, (right, buttons));
    move_to(&mut lines, (CX, top));
    line_to(&mut lines, (CX, buttons));
    Some((body.finish()?, button.finish()?, lines.finish()?))
}

/// Lays out `text` in white and paints it. With `wrap_width` (px) the text wraps by word
/// and each line is centre-aligned in that width; without it the block is centred
/// horizontally in `box_w`. The block is always centred vertically in `box_h`.
#[allow(clippy::too_many_arguments)]
fn draw_text(
    pix: &mut Pixmap, fs: &mut FontSystem, swash: &mut SwashCache, text: &str, weight: u16,
    font_px: f32, origin: (f32, f32), box_w: f32, box_h: f32, wrap_width: Option<f32>,
) -> Option<tiny_skia::Rect> {
    let line_height = font_px * LINE_HEIGHT_FACTOR;
    let (mut buffer, _) = shown(fs, text, weight, font_px, wrap_width, box_h);
    let mut lines = 0usize;
    let mut max_w = 0.0f32;
    for run in buffer.layout_runs() {
        lines += 1;
        max_w = max_w.max(run.line_w);
    }
    if lines == 0 {
        return None;
    }
    let x_off = if wrap_width.is_some() { 0.0 } else { (box_w - max_w) / 2.0 };
    let y_off = (box_h - lines as f32 * line_height) / 2.0;
    let ox = (origin.0 + x_off).round() as i32;
    let oy = (origin.1 + y_off).round() as i32;
    let mut touched = None;
    buffer.draw(fs, swash, TextColor::rgba(255, 255, 255, 255), |x, y, w, h, c| {
        if c.a() == 0 {
            return;
        }
        let Some(rect) = tiny_skia::Rect::from_xywh(
            (ox + x) as f32, (oy + y) as f32, w as f32, h as f32,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(c.r(), c.g(), c.b(), c.a());
        paint.anti_alias = false;
        pix.fill_rect(rect, &paint, Transform::identity(), None);
        touched = union(touched, Some(rect));
    });
    touched
}

// ---------------------------------------------------------------- drawing

struct Text<'a> {
    fs: &'a mut FontSystem,
    swash: &'a mut SwashCache,
}

fn paint_state(
    painter: &mut Painter, text: &mut Text, state: &State, labels: &[RadialBinding],
    center_glyph: &str, center_glyph_size: f64,
) {
    let rs = painter.render_scale as f32;
    let normal_stroke = solid(SEGMENT_STROKE);
    let neon_stroke = solid(NEON_STROKE);
    let highlight_fill = solid(HIGHLIGHT_FILL);
    let white = {
        let mut p = Paint::default();
        p.set_color_rgba8(255, 255, 255, 255);
        p.anti_alias = true;
        p
    };

    for (i, look) in state.sectors.iter().enumerate() {
        if look.group <= 0.0 {
            continue;
        }
        let start = -112.5 + i as f64 * 45.0;
        let end = start + 45.0;
        let geometry = ring_segment(CX, CY, INNER, OUTER, start, end);
        let highlight_geometry =
            rounded_ring_segment(CX, CY, INNER, OUTER, start, end, 4.0 * SCALE);
        let bounds = ring_segment_bounds(CX, CY, INNER, OUTER, start, end);
        let caption = labels.get(i).map(|b| b.name.as_str()).unwrap_or("Disabled");
        let angle = (start + 22.5) * std::f64::consts::PI / 180.0;
        let left = CX + angle.cos() * LABEL_RADIUS - LABEL_BOX_WIDTH / 2.0;
        let top = CY + angle.sin() * LABEL_RADIUS - LABEL_BOX_HEIGHT / 2.0;
        let label_args = (
            (left as f32 * rs, top as f32 * rs),
            LABEL_BOX_WIDTH as f32 * rs,
            LABEL_BOX_HEIGHT as f32 * rs,
        );

        if let Some(path) = &geometry {
            let stroke = stroke_of(0.7, LineJoin::Miter);
            if look.segment_highlight_fill {
                painter.layer(look.segment * look.group, |pix, ts| {
                    fill_and_stroke(pix, ts, path, Some(&highlight_fill), Some((&normal_stroke, &stroke)))
                });
            } else if let Some(shader) = normal_fill_shader(bounds) {
                let fill = Paint { shader, anti_alias: true, ..Paint::default() };
                painter.layer(look.segment * look.group, |pix, ts| {
                    fill_and_stroke(pix, ts, path, Some(&fill), Some((&normal_stroke, &stroke)))
                });
            }
        }
        if let Some(path) = &highlight_geometry {
            let stroke = stroke_of(2.0, LineJoin::Round);
            painter.layer(look.highlight_segment * look.group, |pix, ts| {
                fill_and_stroke(pix, ts, path, Some(&highlight_fill), Some((&neon_stroke, &stroke)))
            });
        }
        for opacity in [look.label, look.highlight_label] {
            painter.layer(opacity * look.group, |pix, _| {
                draw_text(
                    pix, text.fs, text.swash, caption, LABEL_WEIGHT, LABEL_FONT_SIZE as f32 * rs,
                    label_args.0, label_args.1, label_args.2, Some(label_args.1),
                )
            });
        }
    }

    for i in 0..8 {
        let boundary = -112.5 + i as f64 * 45.0;
        for offset in [-0.55, 0.55] {
            let a = boundary + offset;
            let mut pb = PathBuilder::new();
            move_to(&mut pb, point(CX, CY, INNER + 1.0, a));
            line_to(&mut pb, point(CX, CY, OUTER - 1.0, a));
            let Some(path) = pb.finish() else { continue };
            let paint = solid(DIVIDER_STROKE);
            let stroke = stroke_of(0.75, LineJoin::Miter);
            painter.layer(state.dividers, |pix, ts| {
                fill_and_stroke(pix, ts, &path, None, Some((&paint, &stroke)))
            });
        }
    }

    // WPF strokes an Ellipse inside its bounds, so the path radius is inset by half the stroke.
    if let Some(path) = PathBuilder::from_circle(CX as f32, CY as f32, (OUTER - 0.6) as f32) {
        let paint = solid(RIM_STROKE);
        let stroke = stroke_of(1.2, LineJoin::Miter);
        painter.layer(state.rim, |pix, ts| {
            fill_and_stroke(pix, ts, &path, None, Some((&paint, &stroke)))
        });
    }

    let center = &state.center;
    if center.group > 0.0 {
        let (thickness, stroke_color) = if center.highlighted {
            (2.0f32, NEON_STROKE)
        } else {
            (1.2f32, CENTER_STROKE)
        };
        let fill_color = if center.highlighted { HIGHLIGHT_FILL } else { CENTER_FILL };
        if let Some(path) =
            PathBuilder::from_circle(CX as f32, CY as f32, INNER as f32 - thickness / 2.0)
        {
            let fill = solid(fill_color);
            let stroke_paint = solid(stroke_color);
            let stroke = stroke_of(thickness, LineJoin::Miter);
            painter.layer(center.ellipse * center.group, |pix, ts| {
                fill_and_stroke(pix, ts, &path, Some(&fill), Some((&stroke_paint, &stroke)))
            });
        }
        let glyph_opacity = center.glyph * center.group;
        if center_glyph == CANCEL_GLYPH {
            let cross = center_glyph_size * SCALE * 0.62;
            let (x0, y0) = (CX - cross / 2.0, CY - cross / 2.0);
            let mut pb = PathBuilder::new();
            move_to(&mut pb, (x0, y0));
            line_to(&mut pb, (x0 + cross, y0 + cross));
            move_to(&mut pb, (x0 + cross, y0));
            line_to(&mut pb, (x0, y0 + cross));
            if let Some(path) = pb.finish() {
                let stroke = stroke_of(1.5, LineJoin::Miter);
                painter.layer(glyph_opacity, |pix, ts| {
                    fill_and_stroke(pix, ts, &path, None, Some((&white, &stroke)))
                });
            }
        } else if center_glyph == RIGHT_CLICK_GLYPH {
            if let Some((body, button, lines)) = mouse(center_glyph_size * SCALE * 0.9) {
                let stroke = stroke_of(1.2, LineJoin::Round);
                painter.layer(glyph_opacity, |pix, ts| {
                    let lit = fill_and_stroke(pix, ts, &button, Some(&white), None);
                    let outline = fill_and_stroke(pix, ts, &body, None, Some((&white, &stroke)));
                    union(union(lit, outline), fill_and_stroke(pix, ts, &lines, None, Some((&white, &stroke))))
                });
            }
        } else {
            let (width, height) = center_name_box();
            let origin = ((CX - width / 2.0) as f32 * rs, (CY - height / 2.0) as f32 * rs);
            let (width, height) = (width as f32 * rs, height as f32 * rs);
            painter.layer(glyph_opacity, |pix, _| {
                draw_text(
                    pix, text.fs, text.swash, center_glyph, LABEL_WEIGHT,
                    LABEL_FONT_SIZE as f32 * rs, origin, width, height, Some(width),
                )
            });
        }
    }
}

fn render_state(
    labels: &[RadialBinding], center_glyph: &str, center_glyph_size: f64, text: &mut Text,
    isolated_normal_region: i32, highlighted_region: i32, background_only: bool,
) -> Pixmap {
    let mut state = State::normal();
    if background_only {
        for sector in &mut state.sectors {
            sector.group = 0.0;
        }
        state.center.group = 0.0;
    } else if isolated_normal_region >= 0 {
        state = State::hidden();
        if isolated_normal_region < 8 {
            state.sectors[isolated_normal_region as usize].group = 1.0;
        } else {
            state.center.group = 1.0;
        }
    } else if highlighted_region >= 0 {
        state = State::hidden();
        if highlighted_region < 8 {
            let sector = &mut state.sectors[highlighted_region as usize];
            sector.group = 1.0;
            sector.segment = 0.0;
            sector.label = 0.0;
            sector.highlight_segment = HOVER_BACKGROUND_OPACITY as f32;
            sector.highlight_label = HOVER_OPACITY as f32;
        } else {
            state.center = CenterLook {
                group: 1.0,
                ellipse: HOVER_BACKGROUND_OPACITY as f32,
                glyph: HOVER_OPACITY as f32,
                highlighted: true,
            };
        }
    }
    let mut painter = Painter::new(HOVER_SCALE * BITMAP_SUPERSAMPLING);
    paint_state(&mut painter, text, &state, labels, center_glyph, center_glyph_size);
    painter.target
}

fn crop(bitmap: &Pixmap) -> RadialBitmapTile {
    let render_scale = HOVER_SCALE * BITMAP_SUPERSAMPLING;
    let (width, height) = (bitmap.width() as i32, bitmap.height() as i32);
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (width, height, -1, -1);
    for (i, px) in bitmap.pixels().iter().enumerate() {
        if px.alpha() == 0 {
            continue;
        }
        let (x, y) = (i as i32 % width, i as i32 / width);
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    let empty = || RadialBitmapTile {
        source: new_pixmap(1, 1),
        bounds: Rect { x: 0.0, y: 0.0, width: 1.0 / render_scale, height: 1.0 / render_scale },
    };
    if max_x < 0 {
        return empty();
    }
    let padding = (3.0 * render_scale).ceil() as i32;
    min_x = (min_x - padding).max(0);
    min_y = (min_y - padding).max(0);
    max_x = (max_x + padding).min(width - 1);
    max_y = (max_y + padding).min(height - 1);
    let (w, h) = ((max_x - min_x + 1) as u32, (max_y - min_y + 1) as u32);
    let Some(source) = IntRect::from_xywh(min_x, min_y, w, h).and_then(|r| bitmap.clone_rect(r))
    else {
        return empty();
    };
    RadialBitmapTile {
        source,
        bounds: Rect {
            x: min_x as f64 / render_scale,
            y: min_y as f64 / render_scale,
            width: w as f64 / render_scale,
            height: h as f64 / render_scale,
        },
    }
}

pub fn build_bitmap_cache(
    labels: &[RadialBinding], center_glyph: &str, center_glyph_size: f64,
) -> RadialBitmapCache {
    let mut fonts = fonts();
    let (fs, swash) = &mut *fonts;
    let mut text = Text { fs, swash };
    let background = render_state(labels, center_glyph, center_glyph_size, &mut text, -1, -1, true);
    let mut normals = Vec::with_capacity(9);
    let mut highlights = Vec::with_capacity(9);
    for region in 0..9 {
        let normal = render_state(labels, center_glyph, center_glyph_size, &mut text, region, -1, false);
        normals.push(crop(&normal));
        let highlight = render_state(labels, center_glyph, center_glyph_size, &mut text, -1, region, false);
        highlights.push(crop(&highlight));
    }
    RadialBitmapCache {
        background,
        normal_regions: normals,
        highlights,
        render_scale: HOVER_SCALE * BITMAP_SUPERSAMPLING,
    }
}

/// Region under a point given in DIPs relative to the 378×378 surface: 0..7 sector,
/// `CENTER_REGION`, or -1. (This is `RadialWindow.RegionAt`, placed here because the
/// settings preview needs it too.)
pub fn region_at(x: f64, y: f64) -> i32 {
    let (dx, dy) = (x - CX, y - CY);
    let distance = dx.hypot(dy);
    if distance > OUTER {
        return -1;
    }
    if distance < INNER {
        return CENTER_REGION;
    }
    let degrees = dy.atan2(dx).to_degrees();
    let shifted = (degrees + 112.5).rem_euclid(360.0);
    ((shifted / 45.0).floor() as i32).clamp(0, 7)
}

/// The settings-window preview: the whole ring as `Draw` leaves it (all sectors,
/// dividers, rim, centre at their normal opacities, highlight layers invisible),
/// rendered at `scale` pixels per DIP. `hovered` (-1 = none) applies the editor's hover
/// look: for a sector the NORMAL (not rounded) segment filled with the highlight colour
/// at `HOVER_BACKGROUND_OPACITY`, its label at `HOVER_OPACITY`; for `CENTER_REGION`
/// highlight fill, neon stroke 2.0, ellipse at `HOVER_BACKGROUND_OPACITY`, glyph at
/// `HOVER_OPACITY`.
pub fn render_editor(
    labels: &[RadialBinding], center_glyph: &str, center_glyph_size: f64, hovered: i32, scale: f64,
) -> Pixmap {
    let mut fonts = fonts();
    let (fs, swash) = &mut *fonts;
    let mut text = Text { fs, swash };
    let mut state = State::normal();
    if (0..8).contains(&hovered) {
        let sector = &mut state.sectors[hovered as usize];
        sector.segment = HOVER_BACKGROUND_OPACITY as f32;
        sector.segment_highlight_fill = true;
        sector.label = HOVER_OPACITY as f32;
    } else if hovered == CENTER_REGION {
        state.center.ellipse = HOVER_BACKGROUND_OPACITY as f32;
        state.center.glyph = HOVER_OPACITY as f32;
        state.center.highlighted = true;
    }
    let mut painter = Painter::new(scale);
    paint_state(&mut painter, &mut text, &state, labels, center_glyph, center_glyph_size);
    painter.target
}

/// The font database with its generic `sans-serif` family set to the one the
/// system's fontconfig resolves (the original names "Segoe UI", Windows' UI
/// font; here the desktop's UI font takes that role). fontdb loads the font
/// files fontconfig lists but does not read its generic-family aliases, so the
/// alias is asked from fontconfig itself.
/// The process-wide font database and glyph cache. Loading the database scans every
/// installed font, so it is done once and shared by the menu thread and the settings
/// preview (WPF caches its fonts the same way).
fn fonts() -> std::sync::MutexGuard<'static, (FontSystem, SwashCache)> {
    static FONTS: std::sync::OnceLock<std::sync::Mutex<(FontSystem, SwashCache)>> = std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| std::sync::Mutex::new((new_font_system(), SwashCache::new())))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn new_font_system() -> FontSystem {
    let mut fs = FontSystem::new();
    let family = std::process::Command::new("fc-match")
        .args(["--format", "%{family[0]}", "sans-serif"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    match family {
        Some(family) => fs.db_mut().set_sans_serif_family(family),
        None => sky_feather_base::log::write("RADIAL", "fc-match gave no sans-serif family; fontdb default used"),
    }
    fs
}

#[cfg(test)]
mod label_fit {
    use super::*;

    #[test]
    fn the_centre_shows_what_a_touch_of_it_does() {
        let center = |kind, name: &str| ButtonBinding::new(name, kind, "");
        assert_eq!(center_glyph(&center(ActionKind::None, "Any name")), CANCEL_GLYPH);
        assert_eq!(center_glyph(&center(ActionKind::RightClick, "Right Click")), RIGHT_CLICK_GLYPH);
        assert_eq!(center_glyph(&center(ActionKind::Keys, "Esc")), "Esc");
        // An action with a sign of its own shows no name, so any name does for it.
        assert!(center_name_fits(ActionKind::RightClick, "Right Click"));
        assert!(center_name_fits(ActionKind::None, "A name far longer than the centre"));
        // A machine without a font lays out nothing: every name fits there.
        if name_fits(&"m".repeat(60)) {
            return;
        }
        assert!(center_name_fits(ActionKind::Keys, "Esc"));
        assert!(!center_name_fits(ActionKind::Keys, "Right Click") && !center_name_fits(ActionKind::Keys, "a b c d e f"));
    }

    #[test]
    fn every_sign_of_the_centre_is_painted_inside_it_and_differs_from_the_others() {
        let labels = sky_feather_base::Config::default().radial;
        let scale = 2.0;
        let empty = render_editor(&labels, "", 25.0, -1, scale);
        let inside = |x: u32, y: u32| (f64::from(x) / scale - CX).hypot(f64::from(y) / scale - CY) < INNER - 1.0;
        let mut painted = Vec::new();
        for glyph in [CANCEL_GLYPH, RIGHT_CLICK_GLYPH, "Esc", "A name the centre has no room for"] {
            let picture = render_editor(&labels, glyph, 25.0, -1, scale);
            let points = (0..picture.height()).flat_map(|y| (0..picture.width()).map(move |x| (x, y)));
            let changed: Vec<(u32, u32)> = points.filter(|&(x, y)| picture.pixel(x, y) != empty.pixel(x, y)).collect();
            if glyph.is_ascii() && name_fits(&"m".repeat(60)) {
                continue; // no font on this machine: no name is painted
            }
            assert!(!changed.is_empty(), "{glyph}: nothing is painted");
            assert!(changed.iter().all(|&(x, y)| inside(x, y)), "{glyph}: painted outside the centre");
            assert!(!painted.contains(&changed), "{glyph}: the same picture as another sign");
            painted.push(changed);
        }
    }

    #[test]
    fn a_name_longer_than_its_box_stays_inside_the_box() {
        let mut fs = new_font_system();
        let mut swash = SwashCache::new();
        let (box_w, box_h) = (LABEL_BOX_WIDTH as f32, LABEL_BOX_HEIGHT as f32);
        let origin = (100.0, 100.0);
        let mut painted = |caption: &str| {
            let mut pix = Pixmap::new(300, 300).unwrap();
            draw_text(
                &mut pix, &mut fs, &mut swash, caption, LABEL_WEIGHT, LABEL_FONT_SIZE as f32, origin, box_w, box_h, Some(box_w),
            )
        };
        // A machine without a font paints nothing: there is nothing to measure on it.
        let Some(short) = painted("Undo") else { return };
        assert!(short.height() <= box_h, "{short:?}");
        for caption in [
            "A very long name of an action that no sector has room for at all",
            "Supercalifragilisticexpialidocious",
            "Отменить последнее действие в редакторе",
        ] {
            let long = painted(caption).unwrap();
            assert!(long.top() >= origin.1 && long.bottom() <= origin.1 + box_h, "{caption}: {long:?}");
            assert!(long.left() >= origin.0 - 1.0 && long.right() <= origin.0 + box_w + 1.0, "{caption}: {long:?}");
        }
    }

    #[test]
    fn a_name_fits_while_the_menu_shows_all_of_it() {
        // A machine without a font lays out nothing: every name "fits" there.
        if name_fits("Supercalifragilisticexpialidocious") {
            return;
        }
        for name in ["", "Undo", "Copy", "Brush size", "Отменить"] {
            assert!(name_fits(name), "{name}");
        }
        for name in [
            "A very long name of an action that no sector has room for at all",
            "Отменить последнее действие в редакторе",
        ] {
            assert!(!name_fits(name), "{name}");
        }
        // A name grows a letter at a time: once it stops fitting, it does not fit again.
        let mut name = String::new();
        let mut fitted = true;
        for letter in "Screenshot of the selected part of the page".chars() {
            name.push(letter);
            let fits = name_fits(&name);
            assert!(fitted || !fits, "{name} fits, a shorter one did not");
            fitted = fits;
        }
        assert!(!fitted);
    }

    /// The letters of `text` the ring paints, line by line, and whether it says that is all of them.
    fn painted_letters(text: &str) -> (Vec<String>, bool) {
        let mut fonts = fonts();
        let (font_px, box_w, box_h) = (LABEL_FONT_SIZE as f32, LABEL_BOX_WIDTH as f32, LABEL_BOX_HEIGHT as f32);
        let (lines, whole) = shown(&mut fonts.0, text, LABEL_WEIGHT, font_px, Some(box_w), box_h);
        let letters = |run: cosmic_text::LayoutRun| {
            let (start, end) = run.glyphs.iter().fold((usize::MAX, 0), |(start, end), glyph| (start.min(glyph.start), end.max(glyph.end)));
            run.text.get(start..end).unwrap_or_default().to_string()
        };
        (lines.layout_runs().map(letters).collect(), whole)
    }

    #[test]
    fn a_name_that_fits_to_the_letter_is_painted_whole_and_centred() {
        if name_fits("Supercalifragilisticexpialidocious") {
            return;
        }
        // The longest name of two words that fits: its second line is as wide as the box lets it be.
        let mut name = String::from("Screenshot of th");
        while name_fits(&format!("{name}m")) {
            name.push('m');
        }
        let (lines, whole) = painted_letters(&name);
        assert!(whole);
        assert_eq!(lines.concat().replace(' ', ""), name.replace(' ', ""), "{lines:?}");
        assert!(lines.iter().all(|line| !line.starts_with(' ')), "a line starts with the blank it was broken at: {lines:?}");
        // One letter more is cut, on the lines the box holds.
        let (lines, whole) = painted_letters(&format!("{name}m"));
        assert!(!whole && lines.len() == 2, "{lines:?}");
    }
}

#[cfg(test)]
mod region_random {
    use super::*;

    /// Sector k is centred at -90 + 45k degrees; half-open borders.
    fn model(deg: f64, r: f64) -> i32 {
        if r > OUTER {
            return -1;
        }
        if r < INNER {
            return CENTER_REGION;
        }
        for k in 0..8 {
            let d = (deg - (-90.0 + 45.0 * k as f64) + 180.0).rem_euclid(360.0) - 180.0;
            if (-22.5..22.5).contains(&d) {
                return k;
            }
        }
        -2
    }

    #[test]
    fn region_at_agrees_with_the_model_on_all_angles_and_radii() {
        let e = 1e-6;
        let radii = [0.0, INNER - e, INNER + e, (INNER + OUTER) / 2.0, OUTER - e, OUTER + e, 1e9];
        for step in 0..36000 {
            let deg = step as f64 * 0.01 - 180.0;
            // exact borders: either neighbour is right
            let border = (((deg + 112.5).rem_euclid(45.0) + 22.5) % 45.0 - 22.5).abs() < 1e-6;
            for &r in &radii {
                let (x, y) = point(CX, CY, r, deg);
                let got = region_at(x, y);
                assert!((-1..=8).contains(&got), "deg {deg} r {r}: {got}");
                if !(border && r > INNER && r < OUTER) {
                    assert_eq!(got, model(deg, r), "deg {deg} r {r}");
                }
            }
        }
        for v in [f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(region_at(v, 0.0), -1);
            assert_eq!(region_at(0.0, v), -1);
        }
    }

    #[test]
    fn region_at_names_the_sector_whose_tile_is_drawn_there() {
        let cache = build_bitmap_cache(&[], "×", 20.0);
        let alpha = |t: &RadialBitmapTile, x: f64, y: f64| {
            let s = cache.render_scale;
            let (px, py) = (((x - t.bounds.x) * s).floor(), ((y - t.bounds.y) * s).floor());
            // `Pixmap::pixel` does not check x against the width
            if px < 0.0 || py < 0.0 || px >= t.source.width() as f64 {
                return 0;
            }
            t.source.pixel(px as u32, py as u32).map_or(0, |p| p.alpha())
        };
        for deg10 in 0..3600 {
            let deg = deg10 as f64 / 10.0;
            for r in [INNER + 4.0, 50.0, 90.0, 120.0, OUTER - 4.0] {
                let (x, y) = point(CX, CY, r, deg);
                let k = region_at(x, y);
                // the highlight's 2 DIP neon stroke and anti-aliasing reach over a border
                let off = 22.5 - ((deg + 112.5).rem_euclid(45.0) - 22.5).abs();
                if r * off.to_radians().sin() < 2.5 {
                    continue;
                }
                for (tiles, name) in [(&cache.normal_regions, "normal"), (&cache.highlights, "highlight")] {
                    for (i, t) in tiles.iter().enumerate() {
                        assert_eq!(alpha(t, x, y) > 0, i as i32 == k, "{name} tile {i} deg {deg} r {r} region {k}");
                    }
                }
            }
        }
    }
}
