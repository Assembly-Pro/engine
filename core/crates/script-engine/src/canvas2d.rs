//! Canvas 2D (the browser's `CanvasRenderingContext2D`) on tiny-skia (CPU). The JS side is
//! `js/canvas2d.js`; this file holds the pixels, the drawing state and the rasterizing.
//!
//! - Every canvas (the clip's output canvas, `document.createElement('canvas')`, `OffscreenCanvas`,
//!   image sources) is a V8 garbage-collected object (cppgc), so canvases a script drops are freed
//!   with it. Live pixel memory is capped ([`HARD_BYTES`]); near the cap a full GC runs first.
//! - Points are transformed when added (canvas semantics), so the current path is in device space.
//!   Fills draw it with the identity transform (paint styles get the current transform); strokes,
//!   text and images draw in user space with the current transform, so line widths scale.
//! - Shadows, filters and the composite modes that also clear outside the shape (`source-in`,
//!   `copy`, ...) draw the shape into a layer first, then composite the layer.
//! - Text: shaping and fonts come from `assembly-motion-text` (the app's text engine, same fonts as
//!   text layers): bundled Inter / Noto Serif / JetBrains Mono, `FontFace` fonts, fonts in the
//!   project assets folder, then system fonts.
//!
//! ponytail: no hit testing (`isPointInPath`), `repeat-x`/`repeat-y` patterns repeat both ways,
//! synthetic bold is a thin stroke, `direction: rtl` alignment follows `left`/`right` only.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use assembly_motion_text::kurbo::{BezPath, PathEl};
use assembly_motion_text::{ParagraphStyle, TextStyle, fonts, glyph_outline, layout_text};
use deno_core::{GarbageCollected, OpState, op2, v8};
use deno_error::JsErrorBox;
use tiny_skia::{
    BlendMode, Color, ColorU8, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder, PathSegment,
    PathStroker, Pattern, Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, StrokeDash, SweepGradient, Transform,
};

use crate::{AssetsDir, Frame, put_frame};

/// Largest canvas side and area (browsers allow about the same).
const MAX_SIDE: u32 = 16384;
const MAX_PIXELS: u64 = 8192 * 8192;
/// Live canvas pixels above this run a full GC before allocating; above `HARD_BYTES` fail.
const SOFT_BYTES: usize = 512 << 20;
const HARD_BYTES: usize = 2 << 30;
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// Largest path (points) one fill/stroke/clip draws and longest text (chars) one fillText /
/// measureText shapes. The frame time limit can only stop a script between calls, so one call
/// must stay well under it (worst case about 2 s for a dense stroke / 0.5 s for text).
const MAX_POINTS: usize = 1 << 18;
const MAX_CHARS: usize = 1 << 17;

fn work_ok(n: usize, max: usize, what: &str) -> Result<(), JsErrorBox> {
    if n > max {
        return Err(JsErrorBox::range_error(format!("{what} is too long to draw in one call ({n}, max {max}); split it into several calls")));
    }
    Ok(())
}

/// A pixmap counted against the live-memory cap.
struct Px(Pixmap);

impl Px {
    /// A zero-size canvas keeps a 1x1 pixmap (drawing into it is invisible; reads use the logical size).
    fn new(w: u32, h: u32) -> Option<Px> {
        let p = Pixmap::new(w.max(1), h.max(1))?;
        LIVE.fetch_add(p.data().len(), Ordering::Relaxed);
        Some(Px(p))
    }
}

impl Drop for Px {
    fn drop(&mut self) {
        LIVE.fetch_sub(self.0.data().len(), Ordering::Relaxed);
    }
}

#[derive(Clone)]
enum Style {
    Color(Color),
    Linear([f32; 4], Vec<(f32, Color)>),
    Radial([f32; 6], Vec<(f32, Color)>),
    /// start angle (radians), cx, cy
    Conic([f32; 3], Vec<(f32, Color)>),
    Pattern(Arc<Pixmap>, SpreadMode, Transform),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Filter {
    Blur(f32),
    /// RGB 3x4 matrix (row-major, last column = offset) on straight color, then alpha multiplier.
    Matrix([f32; 12], f32),
    Shadow(f32, f32, f32, Color),
}

#[derive(Clone, PartialEq)]
struct Font {
    families: Vec<String>,
    weight: u16,
    italic: bool,
    size: f32,
}

#[derive(Clone)]
struct St {
    ts: Transform,
    fill: Style,
    stroke: Style,
    alpha: f32,
    blend: BlendMode,
    /// The composite mode also clears outside the shape.
    unbounded: bool,
    line_width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    clip: Option<Arc<Mask>>,
    shadow: Color,
    shadow_blur: f32,
    shadow_x: f32,
    shadow_y: f32,
    filter: Vec<Filter>,
    font: Font,
    /// 0 = left / start, 0.5 = center, 1 = right / end
    align: f32,
    baseline: u8,
    /// letterSpacing: value and whether it is in em
    spacing: (f32, bool),
    smoothing: bool,
    quality: FilterQuality,
}

impl Default for St {
    fn default() -> Self {
        St {
            ts: Transform::identity(),
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            alpha: 1.0,
            blend: BlendMode::SourceOver,
            unbounded: false,
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            clip: None,
            shadow: Color::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_x: 0.0,
            shadow_y: 0.0,
            filter: Vec::new(),
            font: Font { families: vec!["sans-serif".into()], weight: 400, italic: false, size: 10.0 },
            align: 0.0,
            baseline: 0,
            spacing: (0.0, false),
            smoothing: true,
            quality: FilterQuality::Bilinear,
        }
    }
}

pub struct C2d {
    w: u32,
    h: u32,
    pix: Px,
    st: St,
    stack: Vec<St>,
    path: PathBuilder,
    /// Current point and current subpath start (device space).
    last: Option<Point>,
    start: Point,
    /// The context's path while a Path2D is drawn.
    stashed: Vec<(PathBuilder, Option<Point>, Point)>,
}

/// A canvas's 2D surface, owned by the V8 heap.
pub struct Canvas(RefCell<C2d>);

// SAFETY: holds no references to other garbage-collected objects, so there is nothing to trace.
unsafe impl GarbageCollected for Canvas {
    fn trace(&self, _: &mut v8::cppgc::Visitor) {}
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"Canvas2D"
    }
}

/// `createPattern` snapshot of an image.
pub struct PatternSrc(Arc<Pixmap>, SpreadMode, bool);

// SAFETY: as for Canvas.
unsafe impl GarbageCollected for PatternSrc {
    fn trace(&self, _: &mut v8::cppgc::Visitor) {}
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"CanvasPattern"
    }
}

fn size_ok(w: u32, h: u32) -> Result<(), JsErrorBox> {
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(JsErrorBox::range_error(format!("canvas {w}x{h} is too large (max {MAX_SIDE} per side, {MAX_PIXELS} pixels)")));
    }
    Ok(())
}

fn alloc(scope: &mut v8::Isolate, w: u32, h: u32) -> Result<Px, JsErrorBox> {
    size_ok(w, h)?;
    let bytes = w.max(1) as usize * h.max(1) as usize * 4;
    if LIVE.load(Ordering::Relaxed) + bytes > SOFT_BYTES {
        // Dropped canvases are only freed by a GC, and V8 cannot see their pixel memory.
        scope.low_memory_notification();
    }
    if LIVE.load(Ordering::Relaxed) + bytes > HARD_BYTES {
        return Err(JsErrorBox::range_error(format!("out of canvas memory: the script keeps more than {} MB of canvases alive", HARD_BYTES >> 20)));
    }
    Px::new(w, h).ok_or_else(|| JsErrorBox::range_error("bad canvas size"))
}

impl C2d {
    fn new(w: u32, h: u32, pix: Px) -> C2d {
        C2d { w, h, pix, st: St::default(), stack: Vec::new(), path: PathBuilder::new(), last: None, start: Point::zero(), stashed: Vec::new() }
    }
    fn reset(&mut self) {
        self.pix.0.fill(Color::TRANSPARENT);
        self.st = St::default();
        self.stack.clear();
        self.begin();
    }
    fn begin(&mut self) {
        self.path = PathBuilder::new();
        self.last = None;
    }
    fn map(&self, x: f64, y: f64) -> Point {
        let mut p = [Point::from_xy(x as f32, y as f32)];
        self.st.ts.map_points(&mut p);
        p[0]
    }
    fn move_dev(&mut self, p: Point) {
        self.path.move_to(p.x, p.y);
        self.last = Some(p);
        self.start = p;
    }
    /// lineTo, or moveTo when there is no current point (canvas "ensure there is a subpath").
    fn line_dev(&mut self, p: Point) {
        if self.last.is_some() {
            self.path.line_to(p.x, p.y);
            self.last = Some(p);
        } else {
            self.move_dev(p);
        }
    }
    fn close(&mut self) {
        if self.last.is_some() {
            self.path.close();
            self.last = Some(self.start);
        }
    }
    fn cubic_dev(&mut self, c1: Point, c2: Point, p: Point) {
        if self.last.is_none() {
            self.move_dev(c1);
        }
        self.path.cubic_to(c1.x, c1.y, c2.x, c2.y, p.x, p.y);
        self.last = Some(p);
    }
    /// Canvas `ellipse()`: cubic Bezier segments of at most 90 degrees.
    #[allow(clippy::too_many_arguments)]
    fn ellipse(&mut self, x: f64, y: f64, rx: f64, ry: f64, rot: f64, a0: f64, a1: f64, ccw: bool) {
        use std::f64::consts::{FRAC_PI_2, TAU};
        let sweep = if !ccw {
            if a1 - a0 >= TAU { TAU } else { (a1 - a0).rem_euclid(TAU) }
        } else if a0 - a1 >= TAU {
            -TAU
        } else {
            -(a0 - a1).rem_euclid(TAU)
        };
        let (cr, sr) = (rot.cos(), rot.sin());
        let pt = |c: &C2d, ux: f64, uy: f64| c.map(x + ux * rx * cr - uy * ry * sr, y + ux * rx * sr + uy * ry * cr);
        let start = pt(self, a0.cos(), a0.sin());
        self.line_dev(start);
        let n = (sweep.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
        let d = sweep / n as f64;
        let k = 4.0 / 3.0 * (d / 4.0).tan();
        for i in 0..n {
            let s = a0 + d * i as f64;
            let e = s + d;
            let c1 = pt(self, s.cos() - k * s.sin(), s.sin() + k * s.cos());
            let c2 = pt(self, e.cos() + k * e.sin(), e.sin() - k * e.cos());
            let p = pt(self, e.cos(), e.sin());
            self.cubic_dev(c1, c2, p);
        }
    }
    /// Add a kurbo path (user space, after `xf`) to the current path.
    fn add_bez(&mut self, p: &BezPath) {
        for el in p.elements() {
            match *el {
                PathEl::MoveTo(a) => self.move_dev(self.map(a.x, a.y)),
                PathEl::LineTo(a) => self.line_dev(self.map(a.x, a.y)),
                PathEl::QuadTo(c, a) => {
                    let (c, a) = (self.map(c.x, c.y), self.map(a.x, a.y));
                    if self.last.is_none() {
                        self.move_dev(c);
                    }
                    self.path.quad_to(c.x, c.y, a.x, a.y);
                    self.last = Some(a);
                }
                PathEl::CurveTo(c1, c2, a) => self.cubic_dev(self.map(c1.x, c1.y), self.map(c2.x, c2.y), self.map(a.x, a.y)),
                PathEl::ClosePath => self.close(),
            }
        }
    }
    fn stroke_style(&self) -> Stroke {
        let dash = if self.st.dash.is_empty() { None } else { StrokeDash::new(self.st.dash.clone(), self.st.dash_offset) };
        Stroke { width: self.st.line_width, miter_limit: self.st.miter, line_cap: self.st.cap, line_join: self.st.join, dash }
    }
    /// The current path in user space (for strokes), or None when it is empty or the transform
    /// is singular (nothing to draw).
    fn user_path(&self) -> Option<Path> {
        self.path.clone().finish()?.transform(self.st.ts.invert()?)
    }
}

fn shader(s: &Style, alpha: f32, quality: FilterQuality, ts: Transform) -> Option<Shader<'_>> {
    let stops = |v: &[(f32, Color)]| -> Vec<GradientStop> {
        let mut v: Vec<(f32, Color)> = v.to_vec();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.into_iter()
            .map(|(o, mut c)| {
                c.apply_opacity(alpha);
                GradientStop::new(o, c)
            })
            .collect()
    };
    let p = |x: f32, y: f32| Point::from_xy(x, y);
    match s {
        Style::Color(c) => {
            let mut c = *c;
            c.apply_opacity(alpha);
            Some(Shader::SolidColor(c))
        }
        // An empty gradient paints transparent black; a degenerate one paints nothing (spec).
        Style::Linear(_, v) | Style::Radial(_, v) | Style::Conic(_, v) if v.is_empty() => None,
        Style::Linear(g, _) if g[0] == g[2] && g[1] == g[3] => None,
        Style::Linear(g, v) => LinearGradient::new(p(g[0], g[1]), p(g[2], g[3]), stops(v), SpreadMode::Pad, ts),
        Style::Radial(g, _) if g[0] == g[3] && g[1] == g[4] && g[2] == g[5] => None,
        Style::Radial(g, v) => RadialGradient::new(p(g[0], g[1]), g[2], p(g[3], g[4]), g[5], stops(v), SpreadMode::Pad, ts),
        Style::Conic(g, v) => {
            SweepGradient::new(p(g[1], g[2]), 0.0, 360.0, stops(v), SpreadMode::Pad, ts.pre_concat(Transform::from_rotate_at(g[0].to_degrees(), g[1], g[2])))
        }
        Style::Pattern(pix, spread, m) => Some(Pattern::new(pix.as_ref().as_ref(), *spread, quality, alpha, ts.pre_concat(*m))),
    }
}

/// Paths reaching further than this outside the canvas go through [`fit`] (tiny-skia draws
/// nothing past ~1e9 px and panics past ~1e10).
const SAFE: f32 = 1e6;
/// How far outside the canvas [`fit`] keeps geometry (anti-aliasing needs a little).
const MARGIN: f64 = 64.0;

/// The path tiny-skia should draw for `path` under `t` (stroked with `stroke`) on a `w` x `h`
/// target, or None when nothing is visible. Usually that is the path itself; when it reaches past
/// [`SAFE`] it is replaced by a device-space fill path clamped to the canvas plus [`MARGIN`]
/// (clamping keeps the winding number of every point inside, so both fill rules still hold).
fn fit<'a>(path: &'a Path, t: Transform, stroke: Option<&'a Stroke>, w: u32, h: u32) -> Option<(Cow<'a, Path>, Transform, Option<&'a Stroke>)> {
    let b = path.bounds();
    let pad = stroke.map_or(0.0, |s| s.width * s.miter_limit.max(1.0));
    let mut corners = [
        Point::from_xy(b.left() - pad, b.top() - pad),
        Point::from_xy(b.right() + pad, b.bottom() + pad),
        Point::from_xy(b.left() - pad, b.bottom() + pad),
        Point::from_xy(b.right() + pad, b.top() - pad),
    ];
    t.map_points(&mut corners);
    let (fw, fh) = (w as f32, h as f32);
    if corners.iter().all(|p| p.x > -SAFE && p.y > -SAFE && p.x < fw + SAFE && p.y < fh + SAFE) {
        return Some((Cow::Borrowed(path), t, stroke));
    }
    let res = PathStroker::compute_resolution_scale(&t);
    let outline;
    let dev = match stroke {
        Some(s) => {
            let dashed;
            let p = match &s.dash {
                Some(d) => {
                    dashed = path.dash(d, res)?;
                    &dashed
                }
                None => path,
            };
            outline = p.stroke(s, res)?;
            outline.clone().transform(t)?
        }
        None => path.clone().transform(t)?,
    };
    let r = [-MARGIN, -MARGIN, f64::from(w) + MARGIN, f64::from(h) + MARGIN];
    let mut out = Clamp { b: PathBuilder::new(), r };
    let mut last = Point::zero();
    for seg in dev.segments() {
        match seg {
            PathSegment::MoveTo(p) => {
                let q = out.clamp(p);
                out.b.move_to(q.0 as f32, q.1 as f32);
                last = p;
            }
            PathSegment::LineTo(p) => {
                out.line(last, p);
                last = p;
            }
            PathSegment::QuadTo(c, p) => {
                let c1 = Point::from_xy(last.x + (c.x - last.x) * 2.0 / 3.0, last.y + (c.y - last.y) * 2.0 / 3.0);
                let c2 = Point::from_xy(p.x + (c.x - p.x) * 2.0 / 3.0, p.y + (c.y - p.y) * 2.0 / 3.0);
                out.cubic([last, c1, c2, p], 48);
                last = p;
            }
            PathSegment::CubicTo(c1, c2, p) => {
                out.cubic([last, c1, c2, p], 48);
                last = p;
            }
            PathSegment::Close => out.b.close(),
        }
    }
    out.b.finish().map(|p| (Cow::Owned(p), Transform::identity(), None))
}

/// Builds a path whose points are clamped to the rect `r` (left, top, right, bottom).
struct Clamp {
    b: PathBuilder,
    r: [f64; 4],
}

impl Clamp {
    fn clamp(&self, p: Point) -> (f64, f64) {
        (f64::from(p.x).clamp(self.r[0], self.r[2]), f64::from(p.y).clamp(self.r[1], self.r[3]))
    }
    /// The clamped image of the segment a-b: split where it crosses the rect's edge lines (the
    /// clamp is affine between those), each piece a line.
    fn line(&mut self, a: Point, b: Point) {
        let (ax, ay, dx, dy) = (f64::from(a.x), f64::from(a.y), f64::from(b.x - a.x), f64::from(b.y - a.y));
        let mut ts: Vec<f64> = [(self.r[0], ax, dx), (self.r[2], ax, dx), (self.r[1], ay, dy), (self.r[3], ay, dy)]
            .iter()
            .filter(|(_, _, d)| *d != 0.0)
            .map(|(e, o, d)| (e - o) / d)
            .filter(|t| *t > 0.0 && *t < 1.0)
            .collect();
        ts.sort_by(f64::total_cmp);
        for t in ts {
            let q = (ax + dx * t, ay + dy * t);
            self.b.line_to(q.0.clamp(self.r[0], self.r[2]) as f32, q.1.clamp(self.r[1], self.r[3]) as f32);
        }
        let q = self.clamp(b);
        self.b.line_to(q.0 as f32, q.1 as f32);
    }
    /// A cubic inside the rect stays a cubic; one entirely outside becomes its (clamped) control
    /// polygon (the curve lies in the hull, so nothing inside changes); one crossing the edge is
    /// split until it is one or the other.
    fn cubic(&mut self, p: [Point; 4], depth: u32) {
        let (mut l, mut t, mut r, mut b) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for q in p {
            (l, t, r, b) = (l.min(f64::from(q.x)), t.min(f64::from(q.y)), r.max(f64::from(q.x)), b.max(f64::from(q.y)));
        }
        if l >= self.r[0] && t >= self.r[1] && r <= self.r[2] && b <= self.r[3] {
            self.b.cubic_to(p[1].x, p[1].y, p[2].x, p[2].y, p[3].x, p[3].y);
        } else if r <= self.r[0] || l >= self.r[2] || b <= self.r[1] || t >= self.r[3] {
            self.line(p[0], p[1]);
            self.line(p[1], p[2]);
            self.line(p[2], p[3]);
        } else if depth == 0 || (r - l).max(b - t) < 1.0 {
            self.line(p[0], p[3]);
        } else {
            let mid = |a: Point, b: Point| Point::from_xy((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
            let (ab, bc, cd) = (mid(p[0], p[1]), mid(p[1], p[2]), mid(p[2], p[3]));
            let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
            let m = mid(abc, bcd);
            self.cubic([p[0], ab, abc, m], depth - 1);
            self.cubic([m, bcd, cd, p[3]], depth - 1);
        }
    }
}

/// Paint `path` (under transform `t`, the shader is in the same space) with the state's
/// compositing, clip, shadow and filter.
fn draw(pix: &mut Pixmap, st: &St, path: &Path, t: Transform, stroke: Option<&Stroke>, shader: Shader) {
    let Some((path, t, stroke)) = fit(path, t, stroke, pix.width(), pix.height()) else { return };
    let path = &*path;
    let mut paint = Paint { shader, anti_alias: true, ..Default::default() };
    let render = |target: &mut Pixmap, paint: &Paint, t: Transform, mask: Option<&Mask>| match stroke {
        Some(s) => target.stroke_path(path, paint, s, t, mask),
        None => target.fill_path(path, paint, FillRule::Winding, t, mask),
    };
    if !needs_layer(st) {
        paint.blend_mode = st.blend;
        render(pix, &paint, t, st.clip.as_deref());
        return;
    }
    let Some((x, y, w, h)) = layer_box(st, device_bounds(path, t, stroke), pix.width(), pix.height()) else { return };
    let Some(mut layer) = Pixmap::new(w, h) else { return };
    render(&mut layer, &paint, t.post_translate(-(x as f32), -(y as f32)), None);
    composite(pix, st, layer, x, y);
}

/// Device-space box `[x0, y0, x1, y1]` around `path` under `t` (strokes padded as in [`fit`]).
fn device_bounds(path: &Path, t: Transform, stroke: Option<&Stroke>) -> [f32; 4] {
    let b = path.bounds();
    let pad = stroke.map_or(0.0, |s| s.width * s.miter_limit.max(1.0));
    let mut c = [
        Point::from_xy(b.left() - pad, b.top() - pad),
        Point::from_xy(b.right() + pad, b.bottom() + pad),
        Point::from_xy(b.left() - pad, b.bottom() + pad),
        Point::from_xy(b.right() + pad, b.top() - pad),
    ];
    t.map_points(&mut c);
    c.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |a, p| [a[0].min(p.x), a[1].min(p.y), a[2].max(p.x), a[3].max(p.y)])
}

/// How far (pixels) the state's filters and shadow can move or spread a draw's pixels.
fn spread(st: &St) -> f32 {
    let blur = |sigma: f32| if sigma < 0.5 { 0.0 } else { 3.0 * blur_radius(sigma) as f32 };
    let shift = |dx: f32, dy: f32| dx.round().abs() + dy.round().abs();
    let mut m = 0.0;
    for f in &st.filter {
        match *f {
            Filter::Blur(s) => m += blur(s),
            Filter::Shadow(dx, dy, b, _) => m += blur(b) + shift(dx, dy),
            Filter::Matrix(..) => {}
        }
    }
    if has_shadow(st) {
        m += blur(st.shadow_blur / 2.0) + shift(st.shadow_x, st.shadow_y);
    }
    m
}

/// The canvas area a layered draw of `bounds` can change: the bounds grown by [`spread`] (plus
/// anti-aliasing), inside the canvas, as `(x, y, w, h)`; the whole canvas for the modes that also
/// clear outside the shape. Rendering into just that area gives the same pixels as a full-canvas
/// layer (outside it the layer is transparent either way). `None`: nothing to draw.
fn layer_box(st: &St, b: [f32; 4], w: u32, h: u32) -> Option<(i32, i32, u32, u32)> {
    if st.unbounded || !b.iter().all(|v| v.is_finite()) {
        return Some((0, 0, w, h));
    }
    let m = spread(st) + 2.0;
    let x0 = (b[0] - m).floor().max(0.0);
    let y0 = (b[1] - m).floor().max(0.0);
    let x1 = (b[2] + m).ceil().min(w as f32);
    let y1 = (b[3] + m).ceil().min(h as f32);
    (x1 > x0 && y1 > y0).then_some((x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32))
}

fn needs_layer(st: &St) -> bool {
    st.unbounded || !st.filter.is_empty() || has_shadow(st)
}

fn has_shadow(st: &St) -> bool {
    st.shadow.alpha() > 0.0 && (st.shadow_blur > 0.0 || st.shadow_x != 0.0 || st.shadow_y != 0.0)
}

/// filter, then shadow, then the layer itself, each composited with the state's mode and clip.
/// `layer` covers the canvas from `(x, y)`.
fn composite(pix: &mut Pixmap, st: &St, mut layer: Pixmap, x: i32, y: i32) {
    for f in &st.filter {
        match *f {
            Filter::Blur(s) => blur(&mut layer, s),
            Filter::Matrix(m, a) => color_matrix(&mut layer, &m, a),
            Filter::Shadow(dx, dy, b, c) => {
                if let Some(mut sh) = shadow_of(&layer, c, b, dx, dy) {
                    sh.draw_pixmap(0, 0, layer.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                    layer = sh;
                }
            }
        }
    }
    let paint = PixmapPaint { blend_mode: st.blend, quality: FilterQuality::Nearest, opacity: 1.0 };
    if has_shadow(st)
        && let Some(sh) = shadow_of(&layer, st.shadow, st.shadow_blur / 2.0, st.shadow_x, st.shadow_y)
    {
        pix.draw_pixmap(x, y, sh.as_ref(), &paint, Transform::identity(), st.clip.as_deref());
    }
    pix.draw_pixmap(x, y, layer.as_ref(), &paint, Transform::identity(), st.clip.as_deref());
}

/// The layer's alpha in `color`, offset and blurred (`sigma` in pixels).
fn shadow_of(layer: &Pixmap, color: Color, sigma: f32, dx: f32, dy: f32) -> Option<Pixmap> {
    let mut sh = Pixmap::new(layer.width(), layer.height())?;
    sh.draw_pixmap(dx.round() as i32, dy.round() as i32, layer.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    let c = color.premultiply().to_color_u8();
    let k = [c.red(), c.green(), c.blue(), c.alpha()].map(u32::from);
    for px in sh.data_mut().chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        for i in 0..4 {
            px[i] = ((k[i] * a + 127) / 255) as u8;
        }
    }
    blur(&mut sh, sigma);
    Some(sh)
}

/// Gaussian blur approximated by three box blurs per axis (the SVG feGaussianBlur recipe), on
/// premultiplied pixels (averaging keeps every channel <= alpha); transparent outside.
fn blur(pix: &mut Pixmap, sigma: f32) {
    if sigma < 0.5 {
        return;
    }
    let r = blur_radius(sigma);
    let (w, h) = (pix.width() as usize, pix.height() as usize);
    let data = pix.data_mut();
    let mut line = Vec::new();
    for _ in 0..3 {
        for y in 0..h {
            box_pass(data, y * w * 4, 4, w, r, &mut line);
        }
        for x in 0..w {
            box_pass(data, x * 4, w * 4, h, r, &mut line);
        }
    }
}

/// Box radius of [`blur`]'s three passes for `sigma`.
fn blur_radius(sigma: f32) -> usize {
    ((sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5).floor() as usize / 2).max(1)
}

/// One box blur of radius `r` along `n` pixels starting at byte `at`, `step` bytes apart.
fn box_pass(data: &mut [u8], at: usize, step: usize, n: usize, r: usize, line: &mut Vec<[u32; 4]>) {
    line.clear();
    line.extend((0..n).map(|i| {
        let p = at + i * step;
        [data[p], data[p + 1], data[p + 2], data[p + 3]].map(u32::from)
    }));
    let d = (2 * r + 1) as u32;
    let mut sum = [0u32; 4];
    for px in line.iter().take(r) {
        for c in 0..4 {
            sum[c] += px[c];
        }
    }
    for i in 0..n {
        if let Some(px) = line.get(i + r) {
            for c in 0..4 {
                sum[c] += px[c];
            }
        }
        let p = at + i * step;
        for c in 0..4 {
            data[p + c] = ((sum[c] + d / 2) / d) as u8;
        }
        if i >= r {
            for c in 0..4 {
                sum[c] -= line[i - r][c];
            }
        }
    }
}

fn color_matrix(pix: &mut Pixmap, m: &[f32; 12], am: f32) {
    for px in pix.data_mut().chunks_exact_mut(4) {
        let a = f32::from(px[3]) / 255.0;
        if a == 0.0 {
            continue;
        }
        let [r, g, b] = [0, 1, 2].map(|i| f32::from(px[i]) / 255.0 / a);
        let na = (a * am).clamp(0.0, 1.0);
        for i in 0..3 {
            let v = (m[i * 4] * r + m[i * 4 + 1] * g + m[i * 4 + 2] * b + m[i * 4 + 3]).clamp(0.0, 1.0);
            px[i] = (v * na * 255.0).round() as u8;
        }
        px[3] = (na * 255.0).round() as u8;
    }
}

fn canvas(c: &Canvas) -> std::cell::RefMut<'_, C2d> {
    c.0.borrow_mut()
}

// ---------------------------------------------------------------- ops: canvas

#[op2]
#[cppgc]
pub fn op_c2d_new(scope: &mut v8::PinScope, w: u32, h: u32) -> Result<Canvas, JsErrorBox> {
    let pix = alloc(scope, w, h)?;
    Ok(Canvas(RefCell::new(C2d::new(w, h, pix))))
}

/// Setting `canvas.width`/`height`: a new blank surface and default state (browser semantics).
#[op2(fast)]
pub fn op_c2d_resize(scope: &mut v8::PinScope, #[cppgc] c: &Canvas, w: u32, h: u32) -> Result<(), JsErrorBox> {
    let pix = alloc(scope, w, h)?;
    *canvas(c) = C2d::new(w, h, pix);
    Ok(())
}

/// Throws the canvas size error for a `w` x `h` ImageData (it has the same limits).
#[op2(fast)]
pub fn op_c2d_size_ok(w: u32, h: u32) -> Result<(), JsErrorBox> {
    size_ok(w, h)
}

#[op2(fast)]
pub fn op_c2d_reset(#[cppgc] c: &Canvas) {
    canvas(c).reset();
}

#[op2(fast)]
pub fn op_c2d_save(#[cppgc] c: &Canvas) {
    let mut c = canvas(c);
    let s = c.st.clone();
    c.stack.push(s);
}

#[op2(fast)]
pub fn op_c2d_restore(#[cppgc] c: &Canvas) {
    let mut c = canvas(c);
    if let Some(s) = c.stack.pop() {
        c.st = s;
    }
}

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

#[op2(fast)]
pub fn op_c2d_transform(#[cppgc] c: &Canvas, a: f64, b: f64, cc: f64, d: f64, e: f64, f: f64) {
    if finite(&[a, b, cc, d, e, f]) {
        let mut c = canvas(c);
        let m = Transform::from_row(a as f32, b as f32, cc as f32, d as f32, e as f32, f as f32);
        c.st.ts = c.st.ts.pre_concat(m);
    }
}

#[op2(fast)]
pub fn op_c2d_set_transform(#[cppgc] c: &Canvas, a: f64, b: f64, cc: f64, d: f64, e: f64, f: f64) {
    if finite(&[a, b, cc, d, e, f]) {
        canvas(c).st.ts = Transform::from_row(a as f32, b as f32, cc as f32, d as f32, e as f32, f as f32);
    }
}

#[op2]
#[serde]
pub fn op_c2d_get_transform(#[cppgc] c: &Canvas) -> Vec<f32> {
    let t = canvas(c).st.ts;
    vec![t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]
}

// ---------------------------------------------------------------- ops: state

fn css_color(s: &str) -> Option<Color> {
    let [r, g, b, a] = assembly_motion_svg::parse_color(s)?;
    Color::from_rgba(r as f32, g as f32, b as f32, a as f32)
}

#[op2(fast)]
pub fn op_c2d_parse_color(#[string] css: &str) -> bool {
    css_color(css).is_some()
}

/// `which`: 0 fillStyle, 1 strokeStyle, 2 shadowColor. False = not a color (ignored, as canvas does).
#[op2(fast)]
pub fn op_c2d_color(#[cppgc] c: &Canvas, which: u32, #[string] css: &str) -> bool {
    let Some(col) = css_color(css) else { return false };
    let mut c = canvas(c);
    match which {
        0 => c.st.fill = Style::Color(col),
        1 => c.st.stroke = Style::Color(col),
        _ => c.st.shadow = col,
    }
    true
}

/// kind 0 linear [x0 y0 x1 y1], 1 radial [x0 y0 r0 x1 y1 r1], 2 conic [angle x y].
#[op2]
pub fn op_c2d_gradient(#[cppgc] c: &Canvas, stroke: bool, kind: u32, #[serde] g: Vec<f32>, #[serde] stops: Vec<(f32, String)>) -> Result<(), JsErrorBox> {
    let stops: Vec<(f32, Color)> = stops.iter().filter_map(|(o, s)| Some((*o, css_color(s)?))).collect();
    let bad = || JsErrorBox::type_error("bad gradient");
    let style = match kind {
        0 => Style::Linear(g.try_into().map_err(|_| bad())?, stops),
        1 => Style::Radial(g.try_into().map_err(|_| bad())?, stops),
        _ => Style::Conic(g.try_into().map_err(|_| bad())?, stops),
    };
    let mut c = canvas(c);
    if stroke {
        c.st.stroke = style
    } else {
        c.st.fill = style
    }
    Ok(())
}

/// `createPattern(image, repetition)`: a snapshot of the image. repeat 0 = repeat, 1 = no-repeat.
#[op2]
#[cppgc]
pub fn op_c2d_pattern_new(#[cppgc] src: &Canvas, repeat: u32) -> Result<PatternSrc, JsErrorBox> {
    let s = src.0.borrow();
    let crop = Pixmap::new(s.w.max(1), s.h.max(1)).ok_or_else(|| JsErrorBox::range_error("empty pattern image"))?;
    let mut crop = crop;
    crop.draw_pixmap(0, 0, s.pix.0.as_ref(), &PixmapPaint { blend_mode: BlendMode::Source, ..Default::default() }, Transform::identity(), None);
    if repeat == 1 {
        // Pad mode smears the edge pixels: give the image a transparent 1px border instead.
        let mut p = Pixmap::new(crop.width() + 2, crop.height() + 2).ok_or_else(|| JsErrorBox::range_error("pattern too large"))?;
        p.draw_pixmap(1, 1, crop.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        return Ok(PatternSrc(Arc::new(p), SpreadMode::Pad, true));
    }
    Ok(PatternSrc(Arc::new(crop), SpreadMode::Repeat, false))
}

#[op2(fast)]
#[allow(clippy::too_many_arguments)]
pub fn op_c2d_pattern(#[cppgc] c: &Canvas, stroke: bool, #[cppgc] p: &PatternSrc, a: f64, b: f64, cc: f64, d: f64, e: f64, f: f64) {
    let mut m = Transform::from_row(a as f32, b as f32, cc as f32, d as f32, e as f32, f as f32);
    if p.2 {
        m = m.pre_translate(-1.0, -1.0);
    }
    let style = Style::Pattern(p.0.clone(), p.1, m);
    let mut c = canvas(c);
    if stroke { c.st.stroke = style } else { c.st.fill = style }
}

/// Numeric state. Returns false (value ignored) when the canvas would ignore it.
#[op2(fast)]
pub fn op_c2d_num(#[cppgc] c: &Canvas, key: u32, v: f64) -> bool {
    if !v.is_finite() {
        return false;
    }
    let mut c = canvas(c);
    let st = &mut c.st;
    let v32 = v as f32;
    match key {
        0 if (0.0..=1.0).contains(&v) => st.alpha = v32,
        1 if v > 0.0 => st.line_width = v32,
        2 if v > 0.0 => st.miter = v32,
        3 => st.dash_offset = v32,
        4 if v >= 0.0 => st.shadow_blur = v32,
        5 => st.shadow_x = v32,
        6 => st.shadow_y = v32,
        7 => st.smoothing = v != 0.0,
        _ => return false,
    }
    true
}

/// String state. Returns false (value ignored) when the canvas would ignore it.
#[op2(fast)]
pub fn op_c2d_str(#[cppgc] c: &Canvas, key: u32, #[string] v: &str) -> bool {
    let mut c = canvas(c);
    let st = &mut c.st;
    match key {
        0 => match composite_mode(v) {
            Some((m, u)) => (st.blend, st.unbounded) = (m, u),
            None => return false,
        },
        1 => match v {
            "butt" => st.cap = LineCap::Butt,
            "round" => st.cap = LineCap::Round,
            "square" => st.cap = LineCap::Square,
            _ => return false,
        },
        2 => match v {
            "miter" => st.join = LineJoin::Miter,
            "round" => st.join = LineJoin::Round,
            "bevel" => st.join = LineJoin::Bevel,
            _ => return false,
        },
        3 => match parse_font(v) {
            Some(f) => st.font = f,
            None => return false,
        },
        4 => match v {
            "start" | "left" => st.align = 0.0,
            "center" => st.align = 0.5,
            "end" | "right" => st.align = 1.0,
            _ => return false,
        },
        5 => match ["alphabetic", "top", "hanging", "middle", "ideographic", "bottom"].iter().position(|b| *b == v) {
            Some(i) => st.baseline = i as u8,
            None => return false,
        },
        6 => match parse_filter(v) {
            Some(f) => st.filter = f,
            None => return false,
        },
        7 => match v {
            "low" => st.quality = FilterQuality::Bilinear,
            "medium" | "high" => st.quality = FilterQuality::Bicubic,
            _ => return false,
        },
        8 => match parse_spacing(v) {
            Some(s) => st.spacing = s,
            None => return false,
        },
        _ => return false,
    }
    true
}

#[op2]
pub fn op_c2d_dash(#[cppgc] c: &Canvas, #[serde] v: Vec<f32>) {
    canvas(c).st.dash = v;
}

fn composite_mode(s: &str) -> Option<(BlendMode, bool)> {
    use BlendMode as B;
    Some(match s {
        "source-over" => (B::SourceOver, false),
        "source-in" => (B::SourceIn, true),
        "source-out" => (B::SourceOut, true),
        "source-atop" => (B::SourceAtop, false),
        "destination-over" => (B::DestinationOver, false),
        "destination-in" => (B::DestinationIn, true),
        "destination-out" => (B::DestinationOut, false),
        "destination-atop" => (B::DestinationAtop, true),
        "lighter" => (B::Plus, false),
        "copy" => (B::Source, true),
        "xor" => (B::Xor, false),
        "multiply" => (B::Multiply, false),
        "screen" => (B::Screen, false),
        "overlay" => (B::Overlay, false),
        "darken" => (B::Darken, false),
        "lighten" => (B::Lighten, false),
        "color-dodge" => (B::ColorDodge, false),
        "color-burn" => (B::ColorBurn, false),
        "hard-light" => (B::HardLight, false),
        "soft-light" => (B::SoftLight, false),
        "difference" => (B::Difference, false),
        "exclusion" => (B::Exclusion, false),
        "hue" => (B::Hue, false),
        "saturation" => (B::Saturation, false),
        "color" => (B::Color, false),
        "luminosity" => (B::Luminosity, false),
        _ => return None,
    })
}

/// A CSS length in px (`px`, or unitless 0).
fn px(s: &str) -> Option<f32> {
    let s = s.trim();
    let v = s.strip_suffix("px").unwrap_or(s).trim().parse::<f32>().ok()?;
    (s.ends_with("px") || v == 0.0).then_some(v).filter(|v| v.is_finite())
}

/// `50%` or `0.5`.
fn amount(s: &str) -> Option<f32> {
    let s = s.trim();
    let v = match s.strip_suffix('%') {
        Some(p) => p.trim().parse::<f32>().ok()? / 100.0,
        None => s.parse::<f32>().ok()?,
    };
    (v.is_finite() && v >= 0.0).then_some(v)
}

/// Split on whitespace outside parentheses (for `drop-shadow(2px 2px 4px rgb(0 0 0 / 50%))`).
fn words(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, None);
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c.is_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
                continue;
            }
            _ => {}
        }
        start.get_or_insert(i);
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

/// CSS filter functions: blur, brightness, contrast, grayscale, hue-rotate, invert, opacity,
/// saturate, sepia, drop-shadow. `none` = no filter; anything else is invalid (ignored).
fn parse_filter(s: &str) -> Option<Vec<Filter>> {
    let s = s.trim();
    if s == "none" || s.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for w in words(s) {
        let (name, args) = w.strip_suffix(')')?.split_once('(')?;
        let one = || if args.trim().is_empty() { Some(1.0) } else { amount(args) };
        let lerp = |a: [f32; 9], b: [f32; 9], t: f32| -> [f32; 12] {
            let m: Vec<f32> = (0..9).map(|i| a[i] + (b[i] - a[i]) * t).collect();
            [m[0], m[1], m[2], 0.0, m[3], m[4], m[5], 0.0, m[6], m[7], m[8], 0.0]
        };
        const ID: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let diag = |k: f32, o: f32| [k, 0.0, 0.0, o, 0.0, k, 0.0, o, 0.0, 0.0, k, o];
        out.push(match name.trim() {
            "blur" => Filter::Blur(if args.trim().is_empty() { 0.0 } else { px(args)? }),
            "brightness" => Filter::Matrix(diag(one()?, 0.0), 1.0),
            "contrast" => {
                let c = one()?;
                Filter::Matrix(diag(c, 0.5 - 0.5 * c), 1.0)
            }
            "invert" => {
                let i = one()?.min(1.0);
                Filter::Matrix(diag(1.0 - 2.0 * i, i), 1.0)
            }
            "opacity" => Filter::Matrix(diag(1.0, 0.0), one()?.min(1.0)),
            "grayscale" => {
                let g = [0.2126, 0.7152, 0.0722, 0.2126, 0.7152, 0.0722, 0.2126, 0.7152, 0.0722];
                Filter::Matrix(lerp(ID, g, one()?.min(1.0)), 1.0)
            }
            "sepia" => {
                let g = [0.393, 0.769, 0.189, 0.349, 0.686, 0.168, 0.272, 0.534, 0.131];
                Filter::Matrix(lerp(ID, g, one()?.min(1.0)), 1.0)
            }
            "saturate" => {
                let k = one()?;
                let m = [
                    0.213 + 0.787 * k,
                    0.715 - 0.715 * k,
                    0.072 - 0.072 * k,
                    0.213 - 0.213 * k,
                    0.715 + 0.285 * k,
                    0.072 - 0.072 * k,
                    0.213 - 0.213 * k,
                    0.715 - 0.715 * k,
                    0.072 + 0.928 * k,
                ];
                Filter::Matrix(lerp(m, m, 0.0), 1.0)
            }
            "hue-rotate" => {
                let a = args.trim();
                let deg = if let Some(v) = a.strip_suffix("deg") {
                    v.parse::<f32>().ok()?
                } else if let Some(v) = a.strip_suffix("turn") {
                    v.parse::<f32>().ok()? * 360.0
                } else if let Some(v) = a.strip_suffix("rad") {
                    v.parse::<f32>().ok()?.to_degrees()
                } else if a.is_empty() || a == "0" {
                    0.0
                } else {
                    return None;
                };
                let (c, s) = (deg.to_radians().cos(), deg.to_radians().sin());
                let m = [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                ];
                Filter::Matrix(lerp(m, m, 0.0), 1.0)
            }
            "drop-shadow" => {
                let (mut lens, mut color) = (Vec::new(), Color::BLACK);
                for t in words(args) {
                    match px(t) {
                        Some(v) => lens.push(v),
                        None => color = css_color(t)?,
                    }
                }
                match lens.as_slice() {
                    [x, y] => Filter::Shadow(*x, *y, 0.0, color),
                    [x, y, b] => Filter::Shadow(*x, *y, *b, color),
                    _ => return None,
                }
            }
            _ => return None,
        });
    }
    Some(out)
}

fn parse_spacing(s: &str) -> Option<(f32, bool)> {
    let s = s.trim();
    if let Some(v) = s.strip_suffix("em") {
        return v.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| (v, true));
    }
    px(s).map(|v| (v, false))
}

/// CSS `font` shorthand: [style] [variant] [weight] [stretch] size[/line-height] family[, family]*.
fn parse_font(s: &str) -> Option<Font> {
    let s = s.trim();
    let mut rest = s;
    let (mut weight, mut italic) = (400u16, false);
    let size = loop {
        let tok_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let tok = &rest[..tok_end];
        if tok.is_empty() {
            return None;
        }
        rest = rest[tok_end..].trim_start();
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "normal" | "small-caps" | "ultra-condensed" | "extra-condensed" | "condensed" | "semi-condensed" | "semi-expanded" | "expanded"
            | "extra-expanded" | "ultra-expanded" => {}
            "italic" | "oblique" => italic = true,
            "bold" | "bolder" => weight = 700,
            "lighter" => weight = 300,
            _ => {
                if let Ok(w) = lower.parse::<u16>()
                    && (1..=1000).contains(&w)
                {
                    weight = w;
                    continue;
                }
                let size_tok = lower.split('/').next().unwrap_or("");
                break font_size(size_tok)?;
            }
        }
    };
    let rest = rest.strip_prefix('/').map(|r| r.trim_start().split_once(char::is_whitespace).map_or("", |x| x.1)).unwrap_or(rest);
    let families: Vec<String> = rest.split(',').map(|f| f.trim().trim_matches(|c| c == '"' || c == '\'').to_string()).filter(|f| !f.is_empty()).collect();
    (!families.is_empty() && size >= 0.0).then_some(Font { families, weight, italic, size })
}

fn font_size(t: &str) -> Option<f32> {
    let units: [(&str, f32); 9] =
        [("px", 1.0), ("pt", 4.0 / 3.0), ("pc", 16.0), ("in", 96.0), ("cm", 96.0 / 2.54), ("mm", 96.0 / 25.4), ("rem", 10.0), ("em", 10.0), ("%", 0.1)];
    let (num, k) = units.iter().find_map(|(u, k)| t.strip_suffix(u).map(|n| (n, *k)))?;
    let v = num.parse::<f32>().ok()? * k;
    v.is_finite().then_some(v)
}

// ---------------------------------------------------------------- ops: paths

#[op2(fast)]
pub fn op_c2d_begin_path(#[cppgc] c: &Canvas) {
    canvas(c).begin();
}

#[op2(fast)]
pub fn op_c2d_move_to(#[cppgc] c: &Canvas, x: f64, y: f64) {
    if finite(&[x, y]) {
        let mut c = canvas(c);
        let p = c.map(x, y);
        c.move_dev(p);
    }
}

#[op2(fast)]
pub fn op_c2d_line_to(#[cppgc] c: &Canvas, x: f64, y: f64) {
    if finite(&[x, y]) {
        let mut c = canvas(c);
        let p = c.map(x, y);
        c.line_dev(p);
    }
}

#[op2(fast)]
pub fn op_c2d_quad_to(#[cppgc] c: &Canvas, cx: f64, cy: f64, x: f64, y: f64) {
    if finite(&[cx, cy, x, y]) {
        let mut b = BezPath::new();
        let mut c = canvas(c);
        if c.last.is_none() {
            b.move_to((cx, cy));
        }
        b.push(PathEl::QuadTo((cx, cy).into(), (x, y).into()));
        c.add_bez(&b);
    }
}

#[op2(fast)]
pub fn op_c2d_bezier_to(#[cppgc] c: &Canvas, c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) {
    if finite(&[c1x, c1y, c2x, c2y, x, y]) {
        let mut c = canvas(c);
        let (a, b, p) = (c.map(c1x, c1y), c.map(c2x, c2y), c.map(x, y));
        c.cubic_dev(a, b, p);
    }
}

#[op2(fast)]
pub fn op_c2d_close_path(#[cppgc] c: &Canvas) {
    canvas(c).close();
}

#[op2(fast)]
#[allow(clippy::too_many_arguments)]
pub fn op_c2d_ellipse(#[cppgc] c: &Canvas, x: f64, y: f64, rx: f64, ry: f64, rot: f64, a0: f64, a1: f64, ccw: bool) -> Result<(), JsErrorBox> {
    if !finite(&[x, y, rx, ry, rot, a0, a1]) {
        return Ok(());
    }
    if rx < 0.0 || ry < 0.0 {
        return Err(JsErrorBox::range_error("negative radius"));
    }
    canvas(c).ellipse(x, y, rx, ry, rot, a0, a1, ccw);
    Ok(())
}

/// `arcTo`: a line to the first tangent point, then the arc of radius `r` touching both lines.
#[op2(fast)]
pub fn op_c2d_arc_to(#[cppgc] c: &Canvas, x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Result<(), JsErrorBox> {
    if !finite(&[x1, y1, x2, y2, r]) {
        return Ok(());
    }
    if r < 0.0 {
        return Err(JsErrorBox::range_error("negative radius"));
    }
    let mut c = canvas(c);
    let (Some(last), Some(inv)) = (c.last, c.st.ts.invert()) else {
        let p = c.map(x1, y1);
        c.move_dev(p);
        return Ok(());
    };
    let mut p0 = [last];
    inv.map_points(&mut p0);
    let (x0, y0) = (f64::from(p0[0].x), f64::from(p0[0].y));
    let (v1x, v1y, v2x, v2y) = (x0 - x1, y0 - y1, x2 - x1, y2 - y1);
    let (l1, l2) = (v1x.hypot(v1y), v2x.hypot(v2y));
    let cross = v1x * v2y - v1y * v2x;
    if l1 < 1e-9 || l2 < 1e-9 || r == 0.0 || cross.abs() < 1e-9 * l1 * l2 {
        let p = c.map(x1, y1);
        c.line_dev(p);
        return Ok(());
    }
    let (u1x, u1y, u2x, u2y) = (v1x / l1, v1y / l1, v2x / l2, v2y / l2);
    let angle = (u1x * u2x + u1y * u2y).clamp(-1.0, 1.0).acos();
    let dist = r / (angle / 2.0).tan();
    let (bx, by) = (u1x + u2x, u1y + u2y);
    let bl = bx.hypot(by);
    let k = r / (angle / 2.0).sin() / bl;
    let (cx, cy) = (x1 + bx * k, y1 + by * k);
    let (t1x, t1y, t2x, t2y) = (x1 + u1x * dist, y1 + u1y * dist, x1 + u2x * dist, y1 + u2y * dist);
    let a0 = (t1y - cy).atan2(t1x - cx);
    let a1 = (t2y - cy).atan2(t2x - cx);
    let ccw = (a1 - a0).rem_euclid(std::f64::consts::TAU) > std::f64::consts::PI;
    c.ellipse(cx, cy, r, r, 0.0, a0, a1, ccw);
    Ok(())
}

#[op2(fast)]
pub fn op_c2d_rect(#[cppgc] c: &Canvas, x: f64, y: f64, w: f64, h: f64) {
    if finite(&[x, y, w, h]) {
        let mut c = canvas(c);
        let pts = [c.map(x, y), c.map(x + w, y), c.map(x + w, y + h), c.map(x, y + h)];
        c.move_dev(pts[0]);
        for p in &pts[1..] {
            c.line_dev(*p);
        }
        c.close();
    }
}

/// `roundRect` with normalized radii `[tl.x, tl.y, tr.x, tr.y, br.x, br.y, bl.x, bl.y]`
/// (JS scales them down to fit and flips them for a negative width / height).
#[op2]
pub fn op_c2d_round_rect(#[cppgc] c: &Canvas, x: f64, y: f64, w: f64, h: f64, #[serde] r: Vec<f64>) {
    use std::f64::consts::{FRAC_PI_2, PI};
    if !finite(&[x, y, w, h]) || !finite(&r) || r.len() != 8 {
        return;
    }
    let mut c = canvas(c);
    let p = c.map(x + r[0], y);
    c.move_dev(p);
    c.ellipse(x + w - r[2], y + r[3], r[2], r[3], 0.0, -FRAC_PI_2, 0.0, false);
    c.ellipse(x + w - r[4], y + h - r[5], r[4], r[5], 0.0, 0.0, FRAC_PI_2, false);
    c.ellipse(x + r[6], y + h - r[7], r[6], r[7], 0.0, FRAC_PI_2, PI, false);
    c.ellipse(x + r[0], y + r[1], r[0], r[1], 0.0, PI, PI + FRAC_PI_2, false);
    c.close();
    let p = c.map(x, y);
    c.move_dev(p);
}

/// SVG path data (`new Path2D('M10 10 h 80 ...')`), in user space.
#[op2(fast)]
pub fn op_c2d_svg_path(#[cppgc] c: &Canvas, #[string] d: &str) {
    canvas(c).add_bez(&assembly_motion_svg::parse_path_data(d));
}

/// Put the context's path aside while a Path2D is replayed into it (fill(path), clip(path), ...).
#[op2(fast)]
pub fn op_c2d_path_stash(#[cppgc] c: &Canvas) {
    let mut c = canvas(c);
    let saved = (std::mem::take(&mut c.path), c.last.take(), c.start);
    c.stashed.push(saved);
}

#[op2(fast)]
pub fn op_c2d_path_unstash(#[cppgc] c: &Canvas) {
    let mut c = canvas(c);
    if let Some((p, l, s)) = c.stashed.pop() {
        (c.path, c.last, c.start) = (p, l, s);
    }
}

// ---------------------------------------------------------------- ops: drawing

fn rule(evenodd: bool) -> FillRule {
    if evenodd { FillRule::EvenOdd } else { FillRule::Winding }
}

#[op2(fast)]
pub fn op_c2d_fill(#[cppgc] c: &Canvas, evenodd: bool) -> Result<(), JsErrorBox> {
    let c = &mut *canvas(c);
    work_ok(c.path.len(), MAX_POINTS, "the path (points)")?;
    let Some(path) = c.path.clone().finish() else { return Ok(()) };
    let Some((path, ..)) = fit(&path, Transform::identity(), None, c.pix.0.width(), c.pix.0.height()) else { return Ok(()) };
    let Some(sh) = shader(&c.st.fill, c.st.alpha, c.st.quality, c.st.ts) else { return Ok(()) };
    let mut paint = Paint { shader: sh, anti_alias: true, ..Default::default() };
    if needs_layer(&c.st) {
        let Some((x, y, w, h)) = layer_box(&c.st, device_bounds(&path, Transform::identity(), None), c.pix.0.width(), c.pix.0.height()) else { return Ok(()) };
        let Some(mut layer) = Pixmap::new(w, h) else { return Ok(()) };
        layer.fill_path(&path, &paint, rule(evenodd), Transform::from_translate(-(x as f32), -(y as f32)), None);
        composite(&mut c.pix.0, &c.st, layer, x, y);
    } else {
        paint.blend_mode = c.st.blend;
        c.pix.0.fill_path(&path, &paint, rule(evenodd), Transform::identity(), c.st.clip.as_deref());
    }
    Ok(())
}

#[op2(fast)]
pub fn op_c2d_stroke(#[cppgc] c: &Canvas) -> Result<(), JsErrorBox> {
    let c = &mut *canvas(c);
    work_ok(c.path.len(), MAX_POINTS, "the path (points)")?;
    let Some(path) = c.user_path() else { return Ok(()) };
    let stroke = c.stroke_style();
    let Some(sh) = shader(&c.st.stroke, c.st.alpha, c.st.quality, Transform::identity()) else { return Ok(()) };
    draw(&mut c.pix.0, &c.st, &path, c.st.ts, Some(&stroke), sh);
    Ok(())
}

#[op2(fast)]
pub fn op_c2d_clip(#[cppgc] c: &Canvas, evenodd: bool) -> Result<(), JsErrorBox> {
    let c = &mut *canvas(c);
    work_ok(c.path.len(), MAX_POINTS, "the path (points)")?;
    let (w, h) = (c.pix.0.width(), c.pix.0.height());
    let Some(mut mask) = c.st.clip.as_deref().cloned().or_else(|| Mask::new(w, h)) else { return Ok(()) };
    let path = c.path.clone().finish();
    match path.as_ref().and_then(|p| fit(p, Transform::identity(), None, w, h)).map(|f| f.0) {
        Some(path) if c.st.clip.is_some() => mask.intersect_path(&path, rule(evenodd), true, Transform::identity()),
        Some(path) => mask.fill_path(&path, rule(evenodd), true, Transform::identity()),
        // Clipping to an empty path clips everything away.
        None => mask.clear(),
    }
    c.st.clip = Some(Arc::new(mask));
    Ok(())
}

fn rect_path(x: f64, y: f64, w: f64, h: f64) -> Option<Path> {
    let (x0, x1) = (x.min(x + w), x.max(x + w));
    let (y0, y1) = (y.min(y + h), y.max(y + h));
    Rect::from_ltrb(x0 as f32, y0 as f32, x1 as f32, y1 as f32).map(PathBuilder::from_rect)
}

#[op2(fast)]
pub fn op_c2d_fill_rect(#[cppgc] c: &Canvas, x: f64, y: f64, w: f64, h: f64) {
    let c = &mut *canvas(c);
    let Some(path) = rect_path(x, y, w, h).filter(|_| finite(&[x, y, w, h])) else { return };
    let Some(sh) = shader(&c.st.fill, c.st.alpha, c.st.quality, Transform::identity()) else { return };
    draw(&mut c.pix.0, &c.st, &path, c.st.ts, None, sh);
}

#[op2(fast)]
pub fn op_c2d_stroke_rect(#[cppgc] c: &Canvas, x: f64, y: f64, w: f64, h: f64) {
    let c = &mut *canvas(c);
    if !finite(&[x, y, w, h]) {
        return;
    }
    let mut b = PathBuilder::new();
    b.move_to(x as f32, y as f32);
    b.line_to((x + w) as f32, y as f32);
    b.line_to((x + w) as f32, (y + h) as f32);
    b.line_to(x as f32, (y + h) as f32);
    b.close();
    let Some(path) = b.finish() else { return };
    let stroke = c.stroke_style();
    let Some(sh) = shader(&c.st.stroke, c.st.alpha, c.st.quality, Transform::identity()) else { return };
    draw(&mut c.pix.0, &c.st, &path, c.st.ts, Some(&stroke), sh);
}

/// clearRect: transparent black inside the rect (and the clip); ignores alpha, shadows and
/// compositing.
#[op2(fast)]
pub fn op_c2d_clear_rect(#[cppgc] c: &Canvas, x: f64, y: f64, w: f64, h: f64) {
    let c = &mut *canvas(c);
    let Some(path) = rect_path(x, y, w, h).filter(|_| finite(&[x, y, w, h])) else { return };
    let Some((path, t, _)) = fit(&path, c.st.ts, None, c.pix.0.width(), c.pix.0.height()) else { return };
    let p = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Default::default() };
    c.pix.0.fill_path(&path, &p, FillRule::Winding, t, c.st.clip.as_deref());
}

/// drawImage(src, sx, sy, sw, sh, dx, dy, dw, dh). `src` may be this canvas.
#[op2(fast)]
#[allow(clippy::too_many_arguments)]
pub fn op_c2d_draw_image(#[cppgc] c: &Canvas, #[cppgc] src: &Canvas, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) {
    if !finite(&[sx, sy, sw, sh, dx, dy, dw, dh]) || sw == 0.0 || sh == 0.0 || dw == 0.0 || dh == 0.0 {
        return;
    }
    // A copy only when drawing a canvas into itself (it cannot be borrowed twice).
    let own;
    let guard;
    let (img, iw, ih): (&Pixmap, u32, u32) = if std::ptr::eq(c, src) {
        let s = c.0.borrow();
        own = s.pix.0.clone();
        (&own, s.w, s.h)
    } else {
        guard = src.0.borrow();
        (&guard.pix.0, guard.w, guard.h)
    };
    // Normalize negative sizes, then clip the source rect to the image (scaling the dest rect).
    let (mut sx, mut sy, mut sw, mut sh) = (sx.min(sx + sw), sy.min(sy + sh), sw.abs(), sh.abs());
    let (mut dx, mut dy, mut dw, mut dh) = (dx.min(dx + dw), dy.min(dy + dh), dw.abs(), dh.abs());
    let (kx, ky) = (dw / sw, dh / sh);
    let (x1, y1) = ((sx + sw).min(f64::from(iw)), (sy + sh).min(f64::from(ih)));
    if sx < 0.0 {
        dx -= sx * kx;
        sx = 0.0;
    }
    if sy < 0.0 {
        dy -= sy * ky;
        sy = 0.0;
    }
    (sw, sh) = (x1 - sx, y1 - sy);
    if sw <= 0.0 || sh <= 0.0 {
        return;
    }
    (dw, dh) = (sw * kx, sh * ky);
    // Crop when drawing part of the image, so smoothing never pulls in pixels outside it.
    let crop;
    let (img, ox, oy) = if sx == 0.0 && sy == 0.0 && sw == f64::from(img.width()) && sh == f64::from(img.height()) {
        (img, 0.0, 0.0)
    } else {
        let (x0, y0) = (sx.floor(), sy.floor());
        let (cw, chh) = (((sx + sw).ceil() - x0) as u32, ((sy + sh).ceil() - y0) as u32);
        let Some(mut p) = Pixmap::new(cw.max(1), chh.max(1)) else { return };
        p.draw_pixmap(
            -(x0 as i32),
            -(y0 as i32),
            img.as_ref(),
            &PixmapPaint { blend_mode: BlendMode::Source, ..Default::default() },
            Transform::identity(),
            None,
        );
        crop = p;
        (&crop, x0, y0)
    };
    let dst = &mut *canvas(c);
    let quality = if dst.st.smoothing { dst.st.quality } else { FilterQuality::Nearest };
    let m = Transform::from_row(kx as f32, 0.0, 0.0, ky as f32, (dx - (sx - ox) * kx) as f32, (dy - (sy - oy) * ky) as f32);
    let shader = Pattern::new(img.as_ref(), SpreadMode::Pad, quality, dst.st.alpha, m);
    let Some(path) = rect_path(dx, dy, dw, dh) else { return };
    draw(&mut dst.pix.0, &dst.st, &path, dst.st.ts, None, shader);
}

// ---------------------------------------------------------------- ops: pixels

/// getImageData: straight-alpha RGBA of a rect (outside the canvas = transparent).
#[op2]
#[buffer]
pub fn op_c2d_get(#[cppgc] c: &Canvas, x: i32, y: i32, w: u32, h: u32) -> Result<Vec<u8>, JsErrorBox> {
    size_ok(w, h)?;
    let c = canvas(c);
    Ok(read(&c, x, y, w, h))
}

fn read(c: &C2d, x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; w as usize * h as usize * 4];
    let pixels = c.pix.0.pixels();
    let pw = c.pix.0.width() as i64;
    for row in 0..h as i64 {
        let sy = i64::from(y) + row;
        if sy < 0 || sy >= i64::from(c.h) {
            continue;
        }
        for col in 0..w as i64 {
            let sx = i64::from(x) + col;
            if sx < 0 || sx >= i64::from(c.w) {
                continue;
            }
            let p = pixels[(sy * pw + sx) as usize].demultiply();
            let o = ((row * i64::from(w) + col) * 4) as usize;
            out[o..o + 4].copy_from_slice(&[p.red(), p.green(), p.blue(), p.alpha()]);
        }
    }
    out
}

/// putImageData: write straight-alpha RGBA (`sw` x `sh`) at (dx, dy), only the dirty rect
/// (x, y, w, h in image coords). No compositing, alpha, transform or clip (spec).
#[op2(fast)]
#[allow(clippy::too_many_arguments)]
pub fn op_c2d_put(#[cppgc] c: &Canvas, #[buffer] data: &[u8], sw: u32, sh: u32, dx: i32, dy: i32, x: i32, y: i32, w: i32, h: i32) -> Result<(), JsErrorBox> {
    if data.len() < sw as usize * sh as usize * 4 {
        return Err(JsErrorBox::type_error("putImageData: data is smaller than width * height * 4"));
    }
    let c = &mut *canvas(c);
    let (cw, ch) = (i64::from(c.w), i64::from(c.h));
    let pw = i64::from(c.pix.0.width());
    let x0 = i64::from(x).max(0);
    let y0 = i64::from(y).max(0);
    let x1 = (i64::from(x) + i64::from(w)).min(i64::from(sw));
    let y1 = (i64::from(y) + i64::from(h)).min(i64::from(sh));
    let pixels = c.pix.0.pixels_mut();
    for iy in y0..y1 {
        let ty = i64::from(dy) + iy;
        if ty < 0 || ty >= ch {
            continue;
        }
        for ix in x0..x1 {
            let tx = i64::from(dx) + ix;
            if tx < 0 || tx >= cw {
                continue;
            }
            let o = ((iy * i64::from(sw) + ix) * 4) as usize;
            pixels[(ty * pw + tx) as usize] = ColorU8::from_rgba(data[o], data[o + 1], data[o + 2], data[o + 3]).premultiply();
        }
    }
    Ok(())
}

/// End of frame: hand the output canvas's pixels (straight alpha) to Rust.
#[op2(fast)]
pub fn op_c2d_submit(state: &mut OpState, #[cppgc] c: &Canvas) {
    let c = canvas(c);
    let rgba = read(&c, 0, 0, c.w, c.h);
    put_frame(state, Frame { width: c.w, height: c.h, rgba });
}

// ---------------------------------------------------------------- ops: text

/// FontFace family names (lower case) -> the family name inside the font file.
static ALIASES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
static SCANNED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// The font database lives as long as the helper: the same bytes are added once, so a
/// `new FontFace(...)` in render() does not keep a copy per frame.
/// ponytail: fonts are never removed (one scene's fonts stay visible to the next in this helper).
fn add_font(bytes: &[u8]) -> Vec<fonts::FaceId> {
    static ADDED: Mutex<Option<HashMap<u64, Vec<fonts::FaceId>>>> = Mutex::new(None);
    let key = std::hash::BuildHasher::hash_one(&std::hash::BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default(), bytes);
    ADDED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().entry(key).or_insert_with(|| fonts::add_font_data(bytes.to_vec())).clone()
}

/// Register a font (`new FontFace(family, bytes)`). Returns false when the bytes are not a font.
#[op2(fast)]
pub fn op_c2d_add_font(#[string] family: &str, #[buffer] bytes: &[u8]) -> bool {
    let ids = add_font(bytes);
    let Some(id) = ids.first() else { return false };
    let real = fonts::face(*id).info.family.clone();
    ALIASES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(family.to_ascii_lowercase(), real);
    true
}

fn style_name(weight: u16, italic: bool) -> String {
    let w = match weight {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=349 => "Light",
        350..=449 => "Regular",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        _ => "Black",
    };
    match (w, italic) {
        ("Regular", true) => "Italic".into(),
        (w, true) => format!("{w} Italic"),
        (w, false) => w.into(),
    }
}

/// The first family in the list that exists: FontFace fonts, CSS generic families (bundled
/// fonts), then the font database (bundled, the project assets folder, system fonts).
fn pick_family(state: &OpState, f: &Font, style: &str) -> String {
    let dir = state.borrow::<AssetsDir>().0.clone();
    let fresh = SCANNED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(dir.clone());
    if fresh {
        fonts::add_source(&fonts::DirectorySource { dirs: vec![dir] });
    }
    for fam in &f.families {
        let lower = fam.to_ascii_lowercase();
        if let Some(real) = ALIASES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|a| a.get(&lower)) {
            return real.clone();
        }
        let generic = match lower.as_str() {
            "sans-serif" | "system-ui" | "ui-sans-serif" | "-apple-system" | "blinkmacsystemfont" | "ui-rounded" | "cursive" | "fantasy" | "math" | "emoji" => {
                Some("Inter")
            }
            "serif" | "ui-serif" => Some("Noto Serif"),
            "monospace" | "ui-monospace" => Some("JetBrains Mono"),
            _ => None,
        };
        if let Some(g) = generic {
            return g.into();
        }
        if !fonts::resolve(fam, style).missing {
            return fam.clone();
        }
    }
    fonts::DEFAULT_FAMILY.into()
}

/// Shaped text: outline (text space: x from 0, baseline at y = 0, y down), the synthetic-bold
/// glyphs, the advance width, and the font's ascent / descent.
struct Shaped {
    path: Option<Path>,
    bold: Option<Path>,
    width: f32,
    ascent: f32,
    descent: f32,
}

fn shape(state: &OpState, st: &St, text: &str) -> Shaped {
    // Canvas replaces tabs and line breaks with spaces.
    let text: String = text.chars().map(|c| if ('\u{9}'..='\u{d}').contains(&c) { ' ' } else { c }).collect();
    let f = &st.font;
    let style = style_name(f.weight, f.italic);
    let family = pick_family(state, f, &style);
    let spacing = if st.spacing.1 { st.spacing.0 * f.size } else { st.spacing.0 };
    let ts = TextStyle {
        family: family.clone(),
        style: style.clone(),
        size: f.size,
        tracking: if f.size > 0.0 { spacing / f.size * 1000.0 } else { 0.0 },
        ..Default::default()
    };
    let lay = layout_text(&text, &ts, &ParagraphStyle::default());
    let (mut main, mut bold) = (PathBuilder::new(), PathBuilder::new());
    for g in &lay.glyphs {
        let target = if g.synth_bold { &mut bold } else { &mut main };
        for el in glyph_outline(g).elements() {
            let p = |pt: assembly_motion_text::kurbo::Point| ((pt.x + f64::from(g.x)) as f32, (pt.y + f64::from(g.y)) as f32);
            match *el {
                PathEl::MoveTo(a) => {
                    let a = p(a);
                    target.move_to(a.0, a.1);
                }
                PathEl::LineTo(a) => {
                    let a = p(a);
                    target.line_to(a.0, a.1);
                }
                PathEl::QuadTo(c, a) => {
                    let (c, a) = (p(c), p(a));
                    target.quad_to(c.0, c.1, a.0, a.1);
                }
                PathEl::CurveTo(c1, c2, a) => {
                    let (c1, c2, a) = (p(c1), p(c2), p(a));
                    target.cubic_to(c1.0, c1.1, c2.0, c2.1, a.0, a.1);
                }
                PathEl::ClosePath => target.close(),
            }
        }
    }
    // Synthetic bold glyphs are filled and outlined, so the bold path also belongs to the fill.
    let bold = bold.finish();
    if let Some(b) = &bold {
        main.push_path(b);
    }
    let width = lay.lines.first().map_or(0.0, |l| {
        let (lo, hi) = l.carets.iter().fold((f32::MAX, f32::MIN), |(lo, hi), c| (lo.min(c.1), hi.max(c.1)));
        if hi >= lo { hi - lo } else { 0.0 }
    });
    let m = fonts::face(fonts::resolve(&family, &style).face).metrics(f.size);
    Shaped { path: main.finish(), bold, width, ascent: m.ascent, descent: m.descent }
}

/// Where text space goes in user space for fillText(x, y, maxWidth): alignment, baseline and
/// the maxWidth squeeze. Returns the transform and the baseline shift.
fn placement(st: &St, s: &Shaped, x: f64, y: f64, max_w: f64) -> (Transform, f32) {
    let sx = if max_w >= 0.0 && f64::from(s.width) > max_w && s.width > 0.0 { (max_w / f64::from(s.width)) as f32 } else { 1.0 };
    let shift = match st.baseline {
        1 => s.ascent,
        2 => s.ascent * 0.8,
        3 => (s.ascent - s.descent) / 2.0,
        4 | 5 => -s.descent,
        _ => 0.0,
    };
    let ax = -s.width * st.align;
    (Transform::from_row(sx, 0.0, 0.0, 1.0, x as f32 + ax * sx, y as f32 + shift), shift)
}

/// fillText / strokeText. `max_w` < 0 = no maxWidth.
#[op2(fast)]
pub fn op_c2d_text(state: &mut OpState, #[cppgc] c: &Canvas, #[string] text: &str, x: f64, y: f64, max_w: f64, stroke: bool) -> Result<(), JsErrorBox> {
    work_ok(text.chars().count(), MAX_CHARS, "the text (characters)")?;
    if finite(&[x, y, max_w]) {
        fill_text(state, c, text, x, y, max_w, stroke);
    }
    Ok(())
}

fn fill_text(state: &OpState, c: &Canvas, text: &str, x: f64, y: f64, max_w: f64, stroke: bool) {
    let c = &mut *canvas(c);
    let s = shape(state, &c.st, text);
    let (place, _) = placement(&c.st, &s, x, y, max_w);
    let Some(path) = s.path.as_ref().and_then(|p| p.clone().transform(place)) else { return };
    let style = if stroke { &c.st.stroke } else { &c.st.fill };
    let Some(sh) = shader(style, c.st.alpha, c.st.quality, Transform::identity()) else { return };
    if stroke {
        let st = c.stroke_style();
        draw(&mut c.pix.0, &c.st, &path, c.st.ts, Some(&st), sh);
        return;
    }
    let bold = s.bold.as_ref().and_then(|b| b.clone().transform(place));
    match bold {
        // Fill + outline in one layer, so a translucent fill does not double up at the edges.
        Some(b) => {
            let Some(mut layer) = Pixmap::new(c.pix.0.width(), c.pix.0.height()) else { return };
            let paint = Paint { shader: sh, anti_alias: true, ..Default::default() };
            let mut opaque = paint.clone();
            if let Some(sh) = shader(style, 1.0, c.st.quality, Transform::identity()) {
                opaque.shader = sh;
            }
            let w = Stroke { width: c.st.font.size / 24.0, line_join: LineJoin::Round, ..Default::default() };
            let (lw, lh) = (layer.width(), layer.height());
            if let Some((path, t, _)) = fit(&path, c.st.ts, None, lw, lh) {
                layer.fill_path(&path, &opaque, FillRule::Winding, t, None);
            }
            match fit(&b, c.st.ts, Some(&w), lw, lh) {
                Some((b, t, Some(w))) => layer.stroke_path(&b, &opaque, w, t, None),
                Some((b, t, None)) => layer.fill_path(&b, &opaque, FillRule::Winding, t, None),
                None => {}
            }
            if c.st.alpha < 1.0 {
                let mut faded = Pixmap::new(layer.width(), layer.height()).unwrap_or_else(|| layer.clone());
                faded.draw_pixmap(0, 0, layer.as_ref(), &PixmapPaint { opacity: c.st.alpha, ..Default::default() }, Transform::identity(), None);
                layer = faded;
            }
            if needs_layer(&c.st) {
                composite(&mut c.pix.0, &c.st, layer, 0, 0);
            } else {
                let p = PixmapPaint { blend_mode: c.st.blend, quality: FilterQuality::Nearest, opacity: 1.0 };
                c.pix.0.draw_pixmap(0, 0, layer.as_ref(), &p, Transform::identity(), c.st.clip.as_deref());
            }
        }
        None => draw(&mut c.pix.0, &c.st, &path, c.st.ts, None, sh),
    }
}

/// measureText: [width, actualBoundingBoxLeft, Right, Ascent, Descent, fontBoundingBoxAscent,
/// fontBoundingBoxDescent], relative to the alignment point and textBaseline.
#[op2]
#[serde]
pub fn op_c2d_measure(state: &mut OpState, #[cppgc] c: &Canvas, #[string] text: &str) -> Result<Vec<f32>, JsErrorBox> {
    work_ok(text.chars().count(), MAX_CHARS, "the text (characters)")?;
    let c = canvas(c);
    let s = shape(state, &c.st, text);
    let (place, shift) = placement(&c.st, &s, 0.0, 0.0, -1.0);
    let b = s.path.as_ref().and_then(|p| p.clone().transform(place)).map(|p| p.bounds());
    let (l, t, r, btm) = b.map_or((0.0, 0.0, 0.0, 0.0), |b| (b.left(), b.top(), b.right(), b.bottom()));
    Ok(vec![s.width, -l, r, -t, btm, s.ascent - shift, s.descent + shift])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_font_bytes_are_added_once() {
        let ttf = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/assets/fonts/kenpixel.ttf")).unwrap_or_default();
        let a = add_font(&ttf);
        assert!(!a.is_empty());
        assert_eq!(add_font(&ttf), a, "a FontFace made every frame must not grow the font database");
    }

    #[test]
    fn colors() {
        let c = css_color("#A3E5B5").map(|c| c.to_color_u8());
        assert_eq!(c.map(|c| (c.red(), c.green(), c.blue(), c.alpha())), Some((0xA3, 0xE5, 0xB5, 255)));
        assert!(css_color("rgba(1,2,3,0.5)").is_some());
        assert!(css_color("hsl(120, 100%, 50%)").is_some());
        assert!(css_color("cornflowerblue").is_some());
        assert!(css_color("nope").is_none());
    }

    #[test]
    fn fonts_parse() {
        let f = parse_font("bold 40px sans-serif").expect("font");
        assert_eq!((f.weight, f.italic, f.size, f.families.as_slice()), (700, false, 40.0, ["sans-serif".to_string()].as_slice()));
        let f = parse_font("italic 600 12pt/1.5 \"Brand Sans\", Arial, serif").expect("font");
        assert_eq!((f.weight, f.italic, f.size), (600, true, 16.0));
        assert_eq!(f.families, ["Brand Sans", "Arial", "serif"]);
        assert!(parse_font("40px").is_none());
        assert!(parse_font("bold sans-serif").is_none());
        assert_eq!(style_name(700, true), "Bold Italic");
        assert_eq!(style_name(400, true), "Italic");
    }

    #[test]
    fn filters_parse() {
        assert_eq!(parse_filter("none"), Some(vec![]));
        assert_eq!(parse_filter("blur(4px)"), Some(vec![Filter::Blur(4.0)]));
        assert_eq!(parse_filter("blur(4px) opacity(50%)").map(|f| f.len()), Some(2));
        assert!(matches!(parse_filter("drop-shadow(2px 3px 4px rgb(0 0 0 / 50%))").as_deref(), Some([Filter::Shadow(2.0, 3.0, 4.0, _)])));
        assert!(parse_filter("blur(4)").is_none());
        assert!(parse_filter("sparkle(1)").is_none());
    }

    #[test]
    fn blur_spreads_and_keeps_premultiplied_valid() {
        let mut p = Pixmap::new(21, 21).expect("pixmap");
        p.fill_rect(Rect::from_xywh(10.0, 10.0, 1.0, 1.0).expect("rect"), &Paint::default(), Transform::identity(), None);
        blur(&mut p, 2.0);
        let px = p.pixels();
        assert!(px[10 * 21 + 13].alpha() > 0, "blur spreads");
        assert!(px[10 * 21 + 10].alpha() < 255, "and lowers the peak");
        assert!(px.iter().all(|c| c.red() <= c.alpha()));
    }

    /// The old full-canvas layer path, kept here as the reference for the cropped one.
    fn draw_full(pix: &mut Pixmap, st: &St, path: &Path, t: Transform, shader: Shader) {
        let mut layer = Pixmap::new(pix.width(), pix.height()).expect("layer");
        layer.fill_path(path, &Paint { shader, anti_alias: true, ..Default::default() }, FillRule::Winding, t, None);
        composite(pix, st, layer, 0, 0);
    }

    fn circle(x: f32, y: f32, r: f32) -> Path {
        PathBuilder::from_circle(x, y, r).expect("circle")
    }

    fn shadowed() -> St {
        St { shadow: Color::from_rgba8(0, 0, 0, 200), shadow_blur: 12.0, shadow_x: 5.0, shadow_y: -3.0, ..St::default() }
    }

    #[test]
    fn cropped_shadow_and_filter_layers_draw_the_same_pixels() {
        let red = || Shader::SolidColor(Color::from_rgba8(255, 0, 0, 255));
        let mut cases = vec![shadowed()];
        cases.push(St { filter: vec![Filter::Blur(3.0), Filter::Shadow(4.0, 6.0, 2.0, Color::from_rgba8(0, 0, 255, 128))], ..shadowed() });
        for st in cases {
            // in the middle, cut by the canvas edge, and scaled by the transform
            for (path, t) in [
                (circle(100.0, 60.0, 10.0), Transform::identity()),
                (circle(4.0, 3.0, 12.0), Transform::identity()),
                (circle(50.0, 30.0, 6.0), Transform::from_row(1.5, 0.2, -0.1, 1.2, 30.5, 10.25)),
            ] {
                let (mut a, mut b) = (Pixmap::new(200, 120).expect("pix"), Pixmap::new(200, 120).expect("pix"));
                a.fill(Color::from_rgba8(20, 200, 40, 255));
                b.fill(Color::from_rgba8(20, 200, 40, 255));
                draw_full(&mut a, &st, &path, t, red());
                draw(&mut b, &st, &path, t, None, red());
                let worst = a.data().iter().zip(b.data()).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                assert!(worst <= 1, "cropped layer differs by {worst}/255");
                assert!(a.data() != Pixmap::new(200, 120).expect("pix").data());
            }
        }
    }

    /// 300 small shadowed circles on 1920x1080: the cropped layers are much faster than one
    /// full-canvas layer per draw (run with --release; prints both timings).
    #[test]
    fn many_small_shadowed_draws_are_fast() {
        let st = St { shadow: Color::from_rgba8(0, 0, 0, 200), shadow_blur: 8.0, ..St::default() };
        let red = || Shader::SolidColor(Color::from_rgba8(255, 0, 0, 255));
        let dots: Vec<Path> = (0..300).map(|i| circle(40.0 + (i % 30) as f32 * 60.0, 40.0 + (i / 30) as f32 * 100.0, 6.0)).collect();
        let time = |f: &dyn Fn(&mut Pixmap, &Path)| {
            let mut p = Pixmap::new(1920, 1080).expect("pix");
            let t0 = std::time::Instant::now();
            dots.iter().for_each(|d| f(&mut p, d));
            (t0.elapsed(), p)
        };
        let (new, a) = time(&|p, d| draw(p, &st, d, Transform::identity(), None, red()));
        let (old, b) = time(&|p, d| draw_full(p, &st, d, Transform::identity(), red()));
        eprintln!("300 shadowed circles on 1920x1080: cropped {new:?}, full-canvas {old:?} ({:.0}x)", old.as_secs_f64() / new.as_secs_f64());
        assert!(a.data().iter().zip(b.data()).all(|(x, y)| x.abs_diff(*y) <= 1));
        assert!(old.as_secs_f64() >= 10.0 * new.as_secs_f64(), "cropped {new:?} vs full {old:?}");
    }
}
