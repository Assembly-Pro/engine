//! Canvas 2D drawn natively: each page canvas is a pixel buffer (tiny-skia) at the canvas's own size, and the page's
//! 2D context (preshim.js `Ctx2D`) calls these functions for every state change and drawing call. At paint time each
//! drawn canvas is handed to the document as an image (`nbcanvas:<id>-<generation>`, [`take_published`]).
//!
//! Before 2026-12-18 the context recorded every call as SVG text and the whole recording was parsed and drawn again
//! each frame: ~50 µs a `fillRect` in the script engine plus the SVG pass, so a 256x144 pixel-art canvas filled with
//! ~9,000 rects took ~0.6 s a frame, and a canvas never cleared grew without bound (a 4 s test page passed 8 GB).
//! Drawing is now a native call per operation; pixel reads (`getImageData`) and `<img>` sources work too.
//!
//! One registry per thread (a page renders on one thread); [`install`] starts it over for a new document.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use boa_engine::object::builtins::{JsArray, JsArrayBuffer, JsTypedArray};
use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder, Pattern, Pixmap, Point,
    RadialGradient, Rect, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

/// Largest canvas side and area drawn (a bigger canvas draws nothing).
const MAX_SIDE: u32 = 16384;
const MAX_AREA: u64 = 64 << 20;

type Loader = Box<dyn Fn(&str) -> Option<Vec<u8>>>;

#[derive(Clone)]
enum Style {
    Color(Color),
    /// a gradient or pattern ([`Reg::paints`])
    Paint(usize),
}

#[derive(Clone)]
struct State {
    m: Transform,
    fill: Style,
    stroke: Style,
    alpha: f32,
    comp: BlendMode,
    width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Vec<f32>,
    dash_off: f32,
    clip: Option<Arc<Mask>>,
    sh_color: Color,
    sh_blur: f32,
    sh_x: f32,
    sh_y: f32,
    smooth: bool,
    /// `filter: blur(r)` radius in pixels (other filters are not drawn)
    blur: f32,
}

impl Default for State {
    fn default() -> Self {
        State {
            m: Transform::identity(),
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            alpha: 1.0,
            comp: BlendMode::SourceOver,
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: vec![],
            dash_off: 0.0,
            clip: None,
            sh_color: Color::TRANSPARENT,
            sh_blur: 0.0,
            sh_x: 0.0,
            sh_y: 0.0,
            smooth: true,
            blur: 0.0,
        }
    }
}

struct Cv {
    /// None: a zero-size (or too big) canvas, which draws nothing
    px: Option<Pixmap>,
    w: u32,
    h: u32,
    st: State,
    stack: Vec<State>,
    /// the current path, in canvas pixels (each point mapped by the transform current when it was added)
    path: PathBuilder,
    /// the current point and the start of the subpath, in canvas pixels
    last: Option<Point>,
    start: Point,
    stash: Vec<(PathBuilder, Option<Point>, Point)>,
    ver: u64,
    published: u64,
    blank: bool,
    /// the last paint ([`Reg::frame`]) this canvas was drawn on, read, drawn from or shown at
    touched: u64,
}

impl Cv {
    fn new(w: u32, h: u32) -> Cv {
        let ok = w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_AREA;
        Cv {
            px: if ok { Pixmap::new(w, h) } else { None },
            w,
            h,
            st: State::default(),
            stack: vec![],
            path: PathBuilder::new(),
            last: None,
            start: Point::zero(),
            stash: vec![],
            ver: 1,
            published: 0,
            blank: true,
            touched: 0,
        }
    }
}

enum PaintSrc {
    Linear { p: [f32; 4], stops: Vec<(f32, Color)> },
    Radial { p: [f32; 6], stops: Vec<(f32, Color)> },
    Pattern { px: Arc<Pixmap>, repeat: bool },
}

/// A canvas image ready for the document: its URL (and the one it replaces), size, straight RGBA.
pub struct Published {
    pub url: String,
    pub old: Option<String>,
    pub w: u32,
    pub h: u32,
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Default)]
struct Reg {
    cvs: Vec<Cv>,
    paints: Vec<PaintSrc>,
    images: HashMap<String, Option<Arc<Pixmap>>>,
    fonts: Option<Arc<Mutex<parley::FontContext>>>,
    loader: Option<Loader>,
    out: Vec<Published>,
    /// paints so far (each [`take_published`])
    frame: u64,
}

/// Canvas pixels kept at most (bytes). A page that makes a new canvas every frame and drops it would otherwise keep
/// every one (the script engine never lets go of a DOM element); past this, the canvases untouched the longest
/// (none in the last two paints) are let go.
const KEEP_BYTES: u64 = 1 << 30;

thread_local! {
    static REG: RefCell<Reg> = RefCell::new(Reg::default());
}

/// Start a new registry for a document and register the native functions on its script context. `loader` reads a
/// URL's bytes (for `<img>` sources drawn into a canvas).
pub fn install(context: &mut Context, fonts: Arc<Mutex<parley::FontContext>>, loader: Loader) {
    REG.with(|r| {
        *r.borrow_mut() = Reg { fonts: Some(fonts), loader: Some(loader), ..Reg::default() };
    });
    let fns: &[(&str, usize, fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>)] = &[
        ("__nbcv_new", 2, js_new),
        ("__nbcv_size", 3, js_size),
        ("__nbcv_set", 3, js_set),
        ("__nbcv_sets", 3, js_sets),
        ("__nbcv_setp", 3, js_setp),
        ("__nbcv_dash", 1, js_dash),
        ("__nbcv_tf", 8, js_tf),
        ("__nbcv_gettf", 1, js_gettf),
        ("__nbcv_save", 1, js_save),
        ("__nbcv_restore", 1, js_restore),
        ("__nbcv_p", 10, js_path),
        ("__nbcv_draw", 6, js_draw),
        ("__nbcv_text", 12, js_text),
        ("__nbcv_put", 10, js_put),
        ("__nbcv_get", 6, js_get),
        ("__nbcv_img", 11, js_img),
        ("__nbcv_imgsize", 1, js_imgsize),
        ("__nbcv_grad", 7, js_grad),
        ("__nbcv_stop", 3, js_stop),
        ("__nbcv_pat", 3, js_pat),
        ("__nbcv_pub", 1, js_pub),
    ];
    for (name, len, f) in fns {
        let _ = context.register_global_callable(JsString::from(*name), *len, NativeFunction::from_fn_ptr(*f));
    }
}

/// The canvases drawn since the last call, as images for the document.
pub fn take_published() -> Vec<Published> {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        reg.frame += 1;
        let bytes = |c: &Cv| c.px.as_ref().map_or(0, |p| p.data().len() as u64);
        let mut total: u64 = reg.cvs.iter().map(bytes).sum();
        if total > KEEP_BYTES {
            let frame = reg.frame;
            let mut old: Vec<usize> = (0..reg.cvs.len()).filter(|&i| reg.cvs.get(i).is_some_and(|c| c.px.is_some() && c.touched + 2 < frame)).collect();
            old.sort_by_key(|&i| reg.cvs.get(i).map_or(0, |c| c.touched));
            for i in old {
                if total <= KEEP_BYTES / 2 {
                    break;
                }
                if let Some(c) = reg.cvs.get_mut(i) {
                    total = total.saturating_sub(bytes(c));
                    c.px = None;
                    c.blank = true;
                }
            }
        }
        std::mem::take(&mut reg.out)
    })
}

fn num(args: &[JsValue], i: usize) -> f32 {
    args.get(i).and_then(JsValue::as_number).unwrap_or(f64::NAN) as f32
}

/// An integer argument, kept within ±2^30 so pixel arithmetic on it cannot overflow.
fn int(args: &[JsValue], i: usize) -> i64 {
    let v = args.get(i).and_then(JsValue::as_number).unwrap_or(0.0);
    if v.is_finite() { (v as i64).clamp(-(1 << 30), 1 << 30) } else { 0 }
}

fn text(args: &[JsValue], i: usize, context: &mut Context) -> JsResult<String> {
    Ok(match args.get(i) {
        Some(v) => v.to_string(context)?.to_std_string_escaped(),
        None => String::new(),
    })
}

fn with_cv<T>(args: &[JsValue], f: impl FnOnce(&mut Cv, &Reg) -> T) -> Option<T> {
    let id = int(args, 0);
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let reg = &mut *reg;
        let cvs = std::mem::take(&mut reg.cvs);
        let mut cvs = cvs;
        let frame = reg.frame;
        let out = usize::try_from(id).ok().and_then(|i| cvs.get_mut(i)).map(|cv| {
            cv.touched = frame;
            f(cv, reg)
        });
        reg.cvs = cvs;
        out
    })
}

fn js_new(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let (w, h) = (int(args, 0).clamp(0, i64::from(u32::MAX)) as u32, int(args, 1).clamp(0, i64::from(u32::MAX)) as u32);
    Ok(JsValue::from(REG.with(|r| {
        let mut reg = r.borrow_mut();
        reg.cvs.push(Cv::new(w, h));
        (reg.cvs.len() - 1) as f64
    })))
}

/// width / height set: a new blank buffer and the default state (as the canvas does)
fn js_size(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let (w, h) = (int(args, 1).clamp(0, i64::from(u32::MAX)) as u32, int(args, 2).clamp(0, i64::from(u32::MAX)) as u32);
    with_cv(args, |cv, _| {
        let ver = cv.ver + 1;
        let (published, touched) = (cv.published, cv.touched);
        *cv = Cv::new(w, h);
        cv.ver = ver;
        cv.published = published;
        cv.touched = touched;
    });
    Ok(JsValue::undefined())
}

fn js_set(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let v = num(args, 2);
    with_cv(args, |cv, _| {
        let st = &mut cv.st;
        match int(args, 1) {
            0 if (0.0..=1.0).contains(&v) => st.alpha = v,
            1 if v > 0.0 && v.is_finite() => st.width = v,
            2 if v > 0.0 && v.is_finite() => st.miter = v,
            3 if v.is_finite() => st.dash_off = v,
            4 if v >= 0.0 && v.is_finite() => st.sh_blur = v,
            5 if v.is_finite() => st.sh_x = v,
            6 if v.is_finite() => st.sh_y = v,
            7 => st.smooth = v != 0.0,
            _ => {}
        }
    });
    Ok(JsValue::undefined())
}

/// String state: 0 fill colour, 1 stroke colour, 2 composite operation, 3 line cap, 4 line join, 5 shadow colour,
/// 6 filter. Returns whether the value was taken (an invalid one is ignored, as the canvas does).
fn js_sets(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let s = text(args, 2, context)?;
    let ok = with_cv(args, |cv, _| {
        let st = &mut cv.st;
        match int(args, 1) {
            0 => parse_color(&s).map(|c| st.fill = Style::Color(c)).is_some(),
            1 => parse_color(&s).map(|c| st.stroke = Style::Color(c)).is_some(),
            2 => blend_of(&s).map(|b| st.comp = b).is_some(),
            3 => match s.as_str() {
                "butt" => Some(LineCap::Butt),
                "round" => Some(LineCap::Round),
                "square" => Some(LineCap::Square),
                _ => None,
            }
            .map(|c| st.cap = c)
            .is_some(),
            4 => match s.as_str() {
                "miter" => Some(LineJoin::Miter),
                "round" => Some(LineJoin::Round),
                "bevel" => Some(LineJoin::Bevel),
                _ => None,
            }
            .map(|j| st.join = j)
            .is_some(),
            5 => parse_color(&s).map(|c| st.sh_color = c).is_some(),
            6 => {
                st.blur = filter_blur(&s);
                true
            }
            _ => false,
        }
    });
    Ok(JsValue::from(ok.unwrap_or(false)))
}

/// A gradient or pattern as the fill (0) or stroke (1) style.
fn js_setp(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let pid = int(args, 2);
    with_cv(args, |cv, reg| {
        if let Ok(p) = usize::try_from(pid)
            && p < reg.paints.len()
        {
            if int(args, 1) == 0 {
                cv.st.fill = Style::Paint(p);
            } else {
                cv.st.stroke = Style::Paint(p);
            }
        }
    });
    Ok(JsValue::undefined())
}

fn js_dash(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let mut d: Vec<f32> = (1..args.len()).map(|i| num(args, i)).collect();
    if d.iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
        return Ok(JsValue::undefined());
    }
    if d.len() % 2 == 1 {
        d.extend(d.clone());
    }
    if d.iter().all(|v| *v == 0.0) {
        d.clear();
    }
    with_cv(args, |cv, _| cv.st.dash = d);
    Ok(JsValue::undefined())
}

/// 0 setTransform(a..f), 1 transform(a..f), 2 resetTransform
fn js_tf(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let v: Vec<f32> = (2..8).map(|i| num(args, i)).collect();
    with_cv(args, |cv, _| {
        let op = int(args, 1);
        if op == 2 {
            cv.st.m = Transform::identity();
            return;
        }
        if v.iter().any(|x| !x.is_finite()) {
            return;
        }
        let t = Transform::from_row(v[0], v[1], v[2], v[3], v[4], v[5]);
        cv.st.m = if op == 0 { t } else { cv.st.m.pre_concat(t) };
    });
    Ok(JsValue::undefined())
}

fn js_gettf(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let m = with_cv(args, |cv, _| cv.st.m).unwrap_or_default();
    Ok(JsArray::from_iter([m.sx, m.ky, m.kx, m.sy, m.tx, m.ty].map(|v| JsValue::from(f64::from(v))), context).into())
}

fn js_save(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_cv(args, |cv, _| {
        if cv.stack.len() < 4096 {
            cv.stack.push(cv.st.clone());
        }
    });
    Ok(JsValue::undefined())
}

fn js_restore(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_cv(args, |cv, _| {
        if let Some(s) = cv.stack.pop() {
            cv.st = s;
        }
    });
    Ok(JsValue::undefined())
}

fn map(m: &Transform, x: f32, y: f32) -> Point {
    let mut p = Point::from_xy(x, y);
    m.map_point(&mut p);
    p
}

/// Path building: 0 beginPath, 1 moveTo, 2 lineTo, 3 quadraticCurveTo, 4 bezierCurveTo, 5 closePath, 6 rect,
/// 7 ellipse(x, y, rx, ry, rotation, a0, a1, ccw), 8 arcTo(x1, y1, x2, y2, r), 9 roundRect(x, y, w, h, r),
/// 20 set the current path aside (a Path2D is drawn), 21 bring it back.
fn js_path(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let a: [f32; 8] = std::array::from_fn(|i| num(args, i + 2));
    let op = int(args, 1);
    with_cv(args, |cv, _| {
        let m = cv.st.m;
        let need = match op {
            1 | 2 => 2,
            3 | 6 => 4,
            4 => 6,
            7 => 7,
            8 => 5,
            9 => 5,
            _ => 0,
        };
        if a[..need].iter().any(|v| !v.is_finite()) {
            return;
        }
        match op {
            0 => {
                cv.path = PathBuilder::new();
                cv.last = None;
            }
            1 => {
                let p = map(&m, a[0], a[1]);
                cv.path.move_to(p.x, p.y);
                cv.last = Some(p);
                cv.start = p;
            }
            2 => line_to(cv, map(&m, a[0], a[1])),
            3 => {
                ensure(cv, map(&m, a[0], a[1]));
                let (c, p) = (map(&m, a[0], a[1]), map(&m, a[2], a[3]));
                cv.path.quad_to(c.x, c.y, p.x, p.y);
                cv.last = Some(p);
            }
            4 => {
                ensure(cv, map(&m, a[0], a[1]));
                let (c1, c2, p) = (map(&m, a[0], a[1]), map(&m, a[2], a[3]), map(&m, a[4], a[5]));
                cv.path.cubic_to(c1.x, c1.y, c2.x, c2.y, p.x, p.y);
                cv.last = Some(p);
            }
            5 if cv.last.is_some() => {
                cv.path.close();
                cv.last = Some(cv.start);
            }
            6 => {
                let (x, y, w, h) = (a[0], a[1], a[2], a[3]);
                let p0 = map(&m, x, y);
                cv.path.move_to(p0.x, p0.y);
                for (px, py) in [(x + w, y), (x + w, y + h), (x, y + h)] {
                    let p = map(&m, px, py);
                    cv.path.line_to(p.x, p.y);
                }
                cv.path.close();
                cv.last = Some(p0);
                cv.start = p0;
            }
            7 => ellipse(cv, &m, a[0], a[1], a[2].abs(), a[3].abs(), a[4], a[5], a[6], a[7].is_finite() && a[7] != 0.0),
            8 => arc_to(cv, &m, a[0], a[1], a[2], a[3], a[4]),
            9 => {
                let (x, y, w, h) = (a[0], a[1], a[2], a[3]);
                let r = a[4].max(0.0).min(w.abs() / 2.0).min(h.abs() / 2.0);
                let (sx, sy) = (w.signum(), h.signum());
                let (rx, ry) = (r * sx, r * sy);
                let k = 0.552_284_8_f32;
                let pts = |cv: &mut Cv, c: [(f32, f32); 3]| {
                    let [c1, c2, p] = c.map(|(px, py)| map(&m, px, py));
                    cv.path.cubic_to(c1.x, c1.y, c2.x, c2.y, p.x, p.y);
                };
                let p0 = map(&m, x + rx, y);
                cv.path.move_to(p0.x, p0.y);
                let l = map(&m, x + w - rx, y);
                cv.path.line_to(l.x, l.y);
                pts(cv, [(x + w - rx + rx * k, y), (x + w, y + ry - ry * k), (x + w, y + ry)]);
                let l = map(&m, x + w, y + h - ry);
                cv.path.line_to(l.x, l.y);
                pts(cv, [(x + w, y + h - ry + ry * k), (x + w - rx + rx * k, y + h), (x + w - rx, y + h)]);
                let l = map(&m, x + rx, y + h);
                cv.path.line_to(l.x, l.y);
                pts(cv, [(x + rx - rx * k, y + h), (x, y + h - ry + ry * k), (x, y + h - ry)]);
                let l = map(&m, x, y + ry);
                cv.path.line_to(l.x, l.y);
                pts(cv, [(x, y + ry - ry * k), (x + rx - rx * k, y), (x + rx, y)]);
                cv.path.close();
                cv.last = Some(p0);
                cv.start = p0;
            }
            20 => {
                let p = std::mem::take(&mut cv.path);
                cv.stash.push((p, cv.last.take(), cv.start));
            }
            21 => {
                if let Some((p, l, s)) = cv.stash.pop() {
                    (cv.path, cv.last, cv.start) = (p, l, s);
                }
            }
            _ => {}
        }
    });
    Ok(JsValue::undefined())
}

/// A segment needs a current point: with none, the segment's first point starts the subpath.
fn ensure(cv: &mut Cv, p: Point) {
    if cv.last.is_none() {
        cv.path.move_to(p.x, p.y);
        cv.last = Some(p);
        cv.start = p;
    }
}

fn line_to(cv: &mut Cv, p: Point) {
    if cv.last.is_none() {
        cv.path.move_to(p.x, p.y);
        cv.start = p;
    } else {
        cv.path.line_to(p.x, p.y);
    }
    cv.last = Some(p);
}

#[allow(clippy::too_many_arguments)]
fn ellipse(cv: &mut Cv, m: &Transform, x: f32, y: f32, rx: f32, ry: f32, rot: f32, a0: f32, a1: f32, ccw: bool) {
    let tau = std::f32::consts::TAU;
    let mut sweep = a1 - a0;
    if !ccw && sweep >= tau || ccw && sweep <= -tau {
        sweep = if ccw { -tau } else { tau };
    } else {
        if !ccw && sweep < 0.0 {
            sweep = sweep.rem_euclid(tau);
        }
        if ccw && sweep > 0.0 {
            sweep = sweep.rem_euclid(tau) - tau;
        }
    }
    let (cr, sr) = (rot.cos(), rot.sin());
    let pt = |t: f32| {
        let (ex, ey) = (rx * t.cos(), ry * t.sin());
        (x + ex * cr - ey * sr, y + ex * sr + ey * cr)
    };
    let d = |t: f32| {
        let (dx, dy) = (-rx * t.sin(), ry * t.cos());
        (dx * cr - dy * sr, dx * sr + dy * cr)
    };
    let (px, py) = pt(a0);
    line_to(cv, map(m, px, py));
    let n = ((sweep.abs() / (std::f32::consts::FRAC_PI_2)).ceil() as usize).max(1);
    let step = sweep / n as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    for i in 0..n {
        let t0 = a0 + step * i as f32;
        let t1 = t0 + step;
        let (p0, p1) = (pt(t0), pt(t1));
        let (d0, d1) = (d(t0), d(t1));
        let c1 = map(m, p0.0 + k * d0.0, p0.1 + k * d0.1);
        let c2 = map(m, p1.0 - k * d1.0, p1.1 - k * d1.1);
        let e = map(m, p1.0, p1.1);
        cv.path.cubic_to(c1.x, c1.y, c2.x, c2.y, e.x, e.y);
        cv.last = Some(e);
    }
}

fn arc_to(cv: &mut Cv, m: &Transform, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
    let Some(last) = cv.last else {
        let p = map(m, x1, y1);
        cv.path.move_to(p.x, p.y);
        cv.last = Some(p);
        cv.start = p;
        return;
    };
    let Some(inv) = m.invert() else { return };
    let p0 = map(&inv, last.x, last.y);
    let (ax, ay, bx, by) = (p0.x - x1, p0.y - y1, x2 - x1, y2 - y1);
    let (la, lb) = (ax.hypot(ay), bx.hypot(by));
    let cross = ax * by - ay * bx;
    if r <= 0.0 || la == 0.0 || lb == 0.0 || cross.abs() < 1e-6 * la * lb {
        line_to(cv, map(m, x1, y1));
        return;
    }
    let ang = ((ax * bx + ay * by) / (la * lb)).clamp(-1.0, 1.0).acos();
    let d = r / (ang / 2.0).tan();
    let t1 = (x1 + ax / la * d, y1 + ay / la * d);
    let t2 = (x1 + bx / lb * d, y1 + by / lb * d);
    // the circle's centre: from the corner along the bisector
    let (ux, uy) = (ax / la + bx / lb, ay / la + by / lb);
    let ul = ux.hypot(uy);
    let dc = r / (ang / 2.0).sin();
    let (cx, cy) = (x1 + ux / ul * dc, y1 + uy / ul * dc);
    let s0 = (t1.1 - cy).atan2(t1.0 - cx);
    let s1 = (t2.1 - cy).atan2(t2.0 - cx);
    line_to(cv, map(m, t1.0, t1.1));
    ellipse(cv, m, cx, cy, r, r, 0.0, s0, s1, cross > 0.0);
}

fn shader_of<'a>(st: &State, style: &Style, reg: &'a Reg, m: Transform) -> Option<Shader<'a>> {
    let stops = |s: &Vec<(f32, Color)>| -> Vec<GradientStop> { s.iter().map(|(o, c)| GradientStop::new(*o, *c)).collect() };
    let mut sh = match style {
        Style::Color(c) => Shader::SolidColor(*c),
        Style::Paint(p) => match reg.paints.get(*p)? {
            PaintSrc::Linear { p, stops: s } => {
                if s.is_empty() {
                    return None;
                }
                if (p[0], p[1]) == (p[2], p[3]) {
                    return None;
                }
                LinearGradient::new(Point::from_xy(p[0], p[1]), Point::from_xy(p[2], p[3]), stops(s), SpreadMode::Pad, m)?
            }
            PaintSrc::Radial { p, stops: s } => {
                if s.is_empty() {
                    return None;
                }
                RadialGradient::new(Point::from_xy(p[0], p[1]), p[2], Point::from_xy(p[3], p[4]), p[5], stops(s), SpreadMode::Pad, m)?
            }
            PaintSrc::Pattern { px, repeat } => Pattern::new(
                (**px).as_ref(),
                if *repeat { SpreadMode::Repeat } else { SpreadMode::Pad },
                if st.smooth { FilterQuality::Bilinear } else { FilterQuality::Nearest },
                1.0,
                m,
            ),
        },
    };
    if st.alpha < 1.0 {
        sh.apply_opacity(st.alpha);
    }
    Some(sh)
}

/// Draw one operation onto the canvas, with its shadow and blur filter: `f` paints with the given paint onto a
/// pixmap (the canvas, or a layer for the shadow / filter).
fn render(cv: &mut Cv, reg: &Reg, style: Option<&Style>, image: Option<(Shader<'_>, bool)>, f: &dyn Fn(&mut Pixmap, &Paint, Option<&Mask>)) {
    let st = cv.st.clone();
    let Some(px) = cv.px.as_mut() else { return };
    let shader = match (image, style) {
        (Some((s, _)), _) => Some(s),
        (None, Some(style)) => shader_of(&st, style, reg, st.m),
        _ => None,
    };
    let Some(shader) = shader else { return };
    let paint = Paint { shader, anti_alias: true, blend_mode: st.comp, ..Paint::default() };
    let clip = st.clip.as_deref();
    let shadow = st.sh_color.alpha() > 0.0 && (st.sh_blur > 0.0 || st.sh_x != 0.0 || st.sh_y != 0.0);
    if shadow || st.blur > 0.0 {
        // the drawing alone on a layer
        let Some(mut layer) = Pixmap::new(px.width(), px.height()) else { return };
        let mut lp = paint.clone();
        lp.blend_mode = BlendMode::SourceOver;
        f(&mut layer, &lp, None);
        if shadow {
            let c = st.sh_color.premultiply().to_color_u8();
            let mut sh = Pixmap::new(px.width(), px.height());
            if let Some(sh) = sh.as_mut() {
                let (w, h) = (px.width() as i64, px.height() as i64);
                let (ox, oy) = (st.sh_x.round() as i64, st.sh_y.round() as i64);
                let src = layer.data();
                let dst = sh.data_mut();
                for y in 0..h {
                    let sy = y - oy;
                    if sy < 0 || sy >= h {
                        continue;
                    }
                    for x in 0..w {
                        let sx = x - ox;
                        if sx < 0 || sx >= w {
                            continue;
                        }
                        let a = u32::from(src[((sy * w + sx) * 4 + 3) as usize]);
                        if a == 0 {
                            continue;
                        }
                        let o = ((y * w + x) * 4) as usize;
                        dst[o] = ((u32::from(c.red()) * a + 127) / 255) as u8;
                        dst[o + 1] = ((u32::from(c.green()) * a + 127) / 255) as u8;
                        dst[o + 2] = ((u32::from(c.blue()) * a + 127) / 255) as u8;
                        dst[o + 3] = ((u32::from(c.alpha()) * a + 127) / 255) as u8;
                    }
                }
                blur(sh.data_mut(), px.width() as usize, px.height() as usize, st.sh_blur / 2.0);
                composite(px, sh, st.comp, clip);
            }
        }
        if st.blur > 0.0 {
            blur(layer.data_mut(), px.width() as usize, px.height() as usize, st.blur);
            composite(px, &layer, st.comp, clip);
        } else {
            f(px, &paint, clip);
        }
    } else {
        f(px, &paint, clip);
    }
    cv.ver += 1;
    cv.blank = false;
}

fn composite(px: &mut Pixmap, layer: &Pixmap, comp: BlendMode, clip: Option<&Mask>) {
    let p = Paint {
        shader: Pattern::new(layer.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, 1.0, Transform::identity()),
        blend_mode: comp,
        ..Paint::default()
    };
    if let Some(r) = Rect::from_xywh(0.0, 0.0, px.width() as f32, px.height() as f32) {
        px.fill_rect(r, &p, Transform::identity(), clip);
    }
}

/// Gaussian blur (three box passes each way) of premultiplied RGBA, standard deviation `sigma` pixels. Only the
/// drawn part (and the reach of the blur around it) is worked on.
fn blur(data: &mut [u8], w: usize, h: usize, sigma: f32) {
    if sigma.is_nan() || sigma <= 0.25 || w == 0 || h == 0 || data.len() < w * h * 4 {
        return;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        let row = &data[y * w * 4..(y + 1) * w * 4];
        if let Some(a) = row.chunks_exact(4).position(|p| p[3] != 0) {
            let b = w - 1 - row.chunks_exact(4).rev().position(|p| p[3] != 0).unwrap_or(0);
            x0 = x0.min(a);
            x1 = x1.max(b + 1);
            y0 = y0.min(y);
            y1 = y1.max(y + 1);
        }
    }
    if x0 >= x1 {
        return;
    }
    let m = (sigma * 3.0).ceil() as usize + 2;
    let (x0, y0, x1, y1) = (x0.saturating_sub(m), y0.saturating_sub(m), (x1 + m).min(w), (y1 + m).min(h));
    let (sw, sh) = (x1 - x0, y1 - y0);
    if sw == w && sh == h {
        return blur_all(data, w, h, sigma);
    }
    let mut sub = vec![0u8; sw * sh * 4];
    for y in 0..sh {
        sub[y * sw * 4..(y + 1) * sw * 4].copy_from_slice(&data[((y0 + y) * w + x0) * 4..((y0 + y) * w + x1) * 4]);
    }
    blur_all(&mut sub, sw, sh, sigma);
    for y in 0..sh {
        data[((y0 + y) * w + x0) * 4..((y0 + y) * w + x1) * 4].copy_from_slice(&sub[y * sw * 4..(y + 1) * sw * 4]);
    }
}

fn blur_all(data: &mut [u8], w: usize, h: usize, sigma: f32) {
    // box sizes for 3 passes (W3C filter effects / "fast almost-gaussian")
    let d = ((sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0) + 0.5).floor().max(1.0) as usize;
    let r = d / 2;
    let mut tmp = vec![0u8; data.len()];
    for _ in 0..3 {
        box_pass(data, &mut tmp, w, h, r, true);
        box_pass(&tmp, data, w, h, r, false);
    }
}

/// One box-blur pass of radius `r` over premultiplied RGBA (edges read as transparent), all four channels at once:
/// along rows, or down columns with a running row of column sums (both walk memory in order).
fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    let win = (2 * r + 1) as u32;
    let half = win / 2;
    if horizontal {
        for y in 0..h {
            let row = &src[y * w * 4..(y + 1) * w * 4];
            let out = &mut dst[y * w * 4..(y + 1) * w * 4];
            let mut sum = [0u32; 4];
            for i in 0..=r.min(w - 1) {
                for c in 0..4 {
                    sum[c] += u32::from(row[i * 4 + c]);
                }
            }
            for i in 0..w {
                for c in 0..4 {
                    out[i * 4 + c] = ((sum[c] + half) / win).min(255) as u8;
                }
                if i + r + 1 < w {
                    for c in 0..4 {
                        sum[c] += u32::from(row[(i + r + 1) * 4 + c]);
                    }
                }
                if i >= r {
                    for c in 0..4 {
                        sum[c] -= u32::from(row[(i - r) * 4 + c]);
                    }
                }
            }
        }
    } else {
        let n = w * 4;
        let mut sum = vec![0u32; n];
        for y in 0..=r.min(h - 1) {
            for (s, v) in sum.iter_mut().zip(&src[y * n..(y + 1) * n]) {
                *s += u32::from(*v);
            }
        }
        for y in 0..h {
            for (o, s) in dst[y * n..(y + 1) * n].iter_mut().zip(&sum) {
                *o = ((s + half) / win).min(255) as u8;
            }
            if y + r + 1 < h {
                for (s, v) in sum.iter_mut().zip(&src[(y + r + 1) * n..(y + r + 2) * n]) {
                    *s += u32::from(*v);
                }
            }
            if y >= r {
                for (s, v) in sum.iter_mut().zip(&src[(y - r) * n..(y - r + 1) * n]) {
                    *s -= u32::from(*v);
                }
            }
        }
    }
}

fn rect_path(m: &Transform, x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let p0 = map(m, x, y);
    pb.move_to(p0.x, p0.y);
    for (px, py) in [(x + w, y), (x + w, y + h), (x, y + h)] {
        let p = map(m, px, py);
        pb.line_to(p.x, p.y);
    }
    pb.close();
    pb.finish()
}

fn stroke_of(st: &State) -> Stroke {
    Stroke {
        width: st.width,
        miter_limit: st.miter,
        line_cap: st.cap,
        line_join: st.join,
        dash: if st.dash.is_empty() { None } else { StrokeDash::new(st.dash.clone(), st.dash_off) },
    }
}

/// Stroke a path held in canvas pixels with the current transform (the line width is in the drawing's units).
fn stroke_device(px: &mut Pixmap, path: &Path, paint: &Paint, st: &State, clip: Option<&Mask>) {
    if let Some(inv) = st.m.invert()
        && let Some(user) = path.clone().transform(inv)
    {
        px.stroke_path(&user, paint, &stroke_of(st), st.m, clip);
    }
}

/// 0 fill(rule), 1 stroke, 2 fillRect, 3 strokeRect, 4 clearRect, 5 clip(rule); rule 1 = evenodd
fn js_draw(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let op = int(args, 1);
    let a: [f32; 4] = std::array::from_fn(|i| num(args, i + 2));
    with_cv(args, |cv, reg| {
        let rule = if int(args, 2) == 1 { FillRule::EvenOdd } else { FillRule::Winding };
        match op {
            0 | 1 | 5 => {
                let Some(path) = cv.path.clone().finish() else {
                    if op == 5 {
                        // an empty clip hides everything
                        if let Some(px) = &cv.px
                            && let Some(mk) = Mask::new(px.width(), px.height())
                        {
                            cv.st.clip = Some(Arc::new(mk));
                        }
                    }
                    return;
                };
                if op == 5 {
                    let Some(px) = &cv.px else { return };
                    let mut mk = match &cv.st.clip {
                        Some(c) => (**c).clone(),
                        None => match Mask::new(px.width(), px.height()) {
                            Some(mut mk) => {
                                mk.data_mut().fill(255);
                                mk
                            }
                            None => return,
                        },
                    };
                    mk.intersect_path(&path, rule, true, Transform::identity());
                    cv.st.clip = Some(Arc::new(mk));
                    return;
                }
                let st = cv.st.clone();
                let style = if op == 0 { st.fill.clone() } else { st.stroke.clone() };
                if op == 0 {
                    // the path is in canvas pixels; a gradient / pattern follows the current transform
                    render(cv, reg, Some(&style), None, &|px, paint, clip| px.fill_path(&path, paint, rule, Transform::identity(), clip));
                } else {
                    render(cv, reg, Some(&style), None, &|px, paint, clip| stroke_device(px, &path, paint, &st, clip));
                }
            }
            2..=4 => {
                if a.iter().any(|v| !v.is_finite()) || a[2] == 0.0 || a[3] == 0.0 {
                    return;
                }
                let st = cv.st.clone();
                let Some(path) = rect_path(&st.m, a[0], a[1], a[2], a[3]) else { return };
                match op {
                    2 => {
                        let style = st.fill.clone();
                        // an axis-aligned rect: the fast rect fill
                        let fast = st.m.kx == 0.0 && st.m.ky == 0.0;
                        let r = path.bounds();
                        render(cv, reg, Some(&style), None, &|px, paint, clip| {
                            if fast {
                                px.fill_rect(r, paint, Transform::identity(), clip);
                            } else {
                                px.fill_path(&path, paint, FillRule::Winding, Transform::identity(), clip);
                            }
                        });
                    }
                    3 => {
                        let style = st.stroke.clone();
                        render(cv, reg, Some(&style), None, &|px, paint, clip| stroke_device(px, &path, paint, &st, clip));
                    }
                    _ => {
                        let Some(px) = cv.px.as_mut() else { return };
                        let full = st.clip.is_none() && {
                            let b = path.bounds();
                            st.m.kx == 0.0
                                && st.m.ky == 0.0
                                && b.left() <= 0.0
                                && b.top() <= 0.0
                                && b.right() >= px.width() as f32
                                && b.bottom() >= px.height() as f32
                        };
                        if full {
                            px.fill(Color::TRANSPARENT);
                            cv.blank = true;
                        } else {
                            let p = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Paint::default() };
                            px.fill_path(&path, &p, FillRule::Winding, Transform::identity(), st.clip.as_deref());
                        }
                        cv.ver += 1;
                    }
                }
            }
            _ => {}
        }
    });
    Ok(JsValue::undefined())
}

/// fillText / strokeText: (id, stroke?, text, x, y, family, size, weight, italic, align, baseline, maxWidth)
/// align: 0 left/start, 1 center, 2 right/end; baseline: 0 alphabetic, 1 top, 2 hanging, 3 middle, 4 bottom, 5 ideographic
fn js_text(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let s = text(args, 2, context)?;
    let family = text(args, 5, context)?;
    let (x, y, size, weight) = (num(args, 3), num(args, 4), num(args, 6), num(args, 7));
    let italic = int(args, 8) != 0;
    let (align, base) = (int(args, 9), int(args, 10));
    let max_w = num(args, 11);
    let stroke = int(args, 1) != 0;
    if !(x.is_finite() && y.is_finite() && size > 0.0) || s.is_empty() {
        return Ok(JsValue::undefined());
    }
    with_cv(args, |cv, reg| {
        let Some(fonts) = reg.fonts.as_ref() else { return };
        let Some((mut path, width, ascent, descent)) = text_path(fonts, &s, &family, size, if weight > 0.0 { weight } else { 400.0 }, italic) else {
            return;
        };
        let dx = match align {
            1 => -width / 2.0,
            2 => -width,
            _ => 0.0,
        };
        let dy = match base {
            1 => ascent,
            2 => ascent * 0.8,
            3 => (ascent - descent) / 2.0,
            4 | 5 => -descent,
            _ => 0.0,
        };
        let sx = if max_w.is_finite() && max_w > 0.0 && width > max_w { max_w / width } else { 1.0 };
        let Some(p) = path.take().and_then(|p| p.transform(Transform::from_row(sx, 0.0, 0.0, 1.0, x + dx * sx, y + dy))) else { return };
        let st = cv.st.clone();
        if stroke {
            let style = st.stroke.clone();
            render(cv, reg, Some(&style), None, &|px, paint, clip| {
                px.stroke_path(&p, paint, &stroke_of(&st), st.m, clip);
            });
        } else {
            let style = st.fill.clone();
            render(cv, reg, Some(&style), None, &|px, paint, clip| px.fill_path(&p, paint, FillRule::Winding, st.m, clip));
        }
    });
    Ok(JsValue::undefined())
}

struct Pen<'a> {
    pb: &'a mut PathBuilder,
    x: f32,
    y: f32,
}

impl skrifa::outline::OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x, self.y - y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x, self.y - y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.pb.quad_to(self.x + cx0, self.y - cy0, self.x + x, self.y - y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.pb.cubic_to(self.x + cx0, self.y - cy0, self.x + cx1, self.y - cy1, self.x + x, self.y - y);
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

/// The text's outline on one line with its baseline at y = 0 and start at x = 0: (path, width, ascent, descent).
fn text_path(fonts: &Arc<Mutex<parley::FontContext>>, s: &str, family: &str, size: f32, weight: f32, italic: bool) -> Option<(Option<Path>, f32, f32, f32)> {
    use parley::{FontFamily, FontStyle, FontWeight, StyleProperty};
    use skrifa::MetadataProvider;
    let mut fcx = fonts.lock().ok()?;
    let mut lcx: parley::LayoutContext<()> = parley::LayoutContext::new();
    let fam = if family.trim().is_empty() { "sans-serif".to_string() } else { family.replace('"', "'") };
    let mut b = lcx.ranged_builder(&mut fcx, s, 1.0, true);
    b.push_default(StyleProperty::FontFamily(FontFamily::Source(fam.as_str().into())));
    b.push_default(StyleProperty::FontSize(size));
    b.push_default(StyleProperty::FontWeight(FontWeight::new(weight)));
    if italic {
        b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
    }
    let mut layout = b.build(s);
    layout.break_all_lines(None);
    let mut pb = PathBuilder::new();
    let (mut ascent, mut descent) = (size * 0.8, size * 0.2);
    let mut base: Option<f32> = None;
    for line in layout.lines() {
        let lb = line.metrics().baseline;
        let base = *base.get_or_insert(lb);
        for item in line.items() {
            let parley::PositionedLayoutItem::GlyphRun(gr) = item else { continue };
            let run = gr.run();
            let fm = run.font_metrics();
            ascent = fm.ascent;
            descent = fm.descent;
            let font = run.font();
            let Ok(fr) = skrifa::FontRef::from_index(font.data.data(), font.index) else { continue };
            let outlines = fr.outline_glyphs();
            let coords: Vec<skrifa::instance::NormalizedCoord> =
                run.normalized_coords().iter().map(|c| skrifa::instance::NormalizedCoord::from_bits(c.to_bits())).collect();
            let loc = skrifa::instance::LocationRef::new(&coords);
            for g in gr.positioned_glyphs() {
                let Some(og) = outlines.get(skrifa::GlyphId::new(g.id)) else { continue };
                let mut pen = Pen { pb: &mut pb, x: g.x, y: g.y - base };
                let _ = og.draw(skrifa::outline::DrawSettings::unhinted(skrifa::instance::Size::new(run.font_size()), loc), &mut pen);
            }
        }
    }
    Some((pb.finish(), layout.full_width(), ascent, descent))
}

fn typed_bytes(v: Option<&JsValue>, context: &mut Context) -> JsResult<Option<(JsArrayBuffer, usize, usize)>> {
    let Some(obj) = v.and_then(JsValue::as_object) else { return Ok(None) };
    let Ok(ta) = JsTypedArray::from_object(obj) else { return Ok(None) };
    let off = ta.byte_offset(context)?;
    let len = ta.byte_length(context)?;
    let Some(buf) = ta.buffer(context)?.as_object().and_then(|b| JsArrayBuffer::from_object(b).ok()) else { return Ok(None) };
    Ok(Some((buf, off, len)))
}

/// putImageData(id, data, width, height, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH): straight RGBA written as is (no
/// transform, alpha, compositing or clip).
fn js_put(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some((buf, off, len)) = typed_bytes(args.get(1), context)? else { return Ok(JsValue::undefined()) };
    let (iw, ih) = (int(args, 2).clamp(0, 1 << 16), int(args, 3).clamp(0, 1 << 16));
    let (dx, dy) = (int(args, 4), int(args, 5));
    let (mut rx, mut ry, mut rw, mut rh) = (int(args, 6), int(args, 7), int(args, 8), int(args, 9));
    if args.len() < 10 || args.get(6).is_none_or(JsValue::is_undefined) {
        (rx, ry, rw, rh) = (0, 0, iw, ih);
    }
    if rw < 0 {
        rx += rw;
        rw = -rw;
    }
    if rh < 0 {
        ry += rh;
        rh = -rh;
    }
    let (x0, y0) = (rx.max(0), ry.max(0));
    let (x1, y1) = ((rx + rw).min(iw), (ry + rh).min(ih));
    let Some(bytes) = buf.data() else { return Ok(JsValue::undefined()) };
    let src = bytes.get(off..off.saturating_add(len).min(bytes.len())).unwrap_or(&[]);
    if (src.len() as i64) < iw * ih * 4 {
        return Ok(JsValue::undefined());
    }
    with_cv(args, |cv, _| {
        let (cw, ch) = (i64::from(cv.w), i64::from(cv.h));
        let Some(px) = cv.px.as_mut() else { return };
        let dst = px.data_mut();
        let mut any = false;
        for y in y0..y1 {
            let ty = dy + y;
            if ty < 0 || ty >= ch {
                continue;
            }
            let xa = x0.max(-dx);
            let xb = x1.min(cw - dx);
            if xa >= xb {
                continue;
            }
            any = true;
            let s = ((y * iw + xa) * 4) as usize;
            let d = ((ty * cw + dx + xa) * 4) as usize;
            let n = ((xb - xa) * 4) as usize;
            for (o, i) in dst[d..d + n].chunks_exact_mut(4).zip(src[s..s + n].chunks_exact(4)) {
                let a = u32::from(i[3]);
                if a == 255 {
                    o.copy_from_slice(i);
                } else {
                    o[0] = ((u32::from(i[0]) * a + 127) / 255) as u8;
                    o[1] = ((u32::from(i[1]) * a + 127) / 255) as u8;
                    o[2] = ((u32::from(i[2]) * a + 127) / 255) as u8;
                    o[3] = i[3];
                }
            }
        }
        if any {
            cv.ver += 1;
            cv.blank = false;
        }
    });
    Ok(JsValue::undefined())
}

/// getImageData into a typed array: (id, out, x, y, w, h), straight RGBA; outside the canvas reads transparent.
fn js_get(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some((buf, off, len)) = typed_bytes(args.get(1), context)? else { return Ok(JsValue::undefined()) };
    let (sx, sy, w, h) = (int(args, 2), int(args, 3), int(args, 4).clamp(0, 1 << 16), int(args, 5).clamp(0, 1 << 16));
    let Some(mut bytes) = buf.data_mut() else { return Ok(JsValue::undefined()) };
    let blen = bytes.len();
    let Some(out) = bytes.get_mut(off..off.saturating_add(len).min(blen)) else { return Ok(JsValue::undefined()) };
    if (out.len() as i64) < w * h * 4 {
        return Ok(JsValue::undefined());
    }
    with_cv(args, |cv, _| {
        let (cw, ch) = (i64::from(cv.w), i64::from(cv.h));
        let Some(px) = cv.px.as_ref() else { return };
        let src = px.data();
        for y in 0..h {
            let ty = sy + y;
            if ty < 0 || ty >= ch {
                continue;
            }
            for x in 0..w {
                let tx = sx + x;
                if tx < 0 || tx >= cw {
                    continue;
                }
                let s = ((ty * cw + tx) * 4) as usize;
                let d = ((y * w + x) * 4) as usize;
                let a = u32::from(src[s + 3]);
                if a == 255 || a == 0 {
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                } else {
                    for c in 0..3 {
                        out[d + c] = ((u32::from(src[s + c]) * 255 + a / 2) / a).min(255) as u8;
                    }
                    out[d + 3] = src[s + 3];
                }
            }
        }
    });
    Ok(JsValue::undefined())
}

fn load_image(reg: &mut Reg, url: &str) -> Option<Arc<Pixmap>> {
    if let Some(v) = reg.images.get(url) {
        return v.clone();
    }
    let px = reg.loader.as_ref().and_then(|l| l(url)).and_then(|bytes| {
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        let mut data = img.into_raw();
        for p in data.chunks_exact_mut(4) {
            let a = u32::from(p[3]);
            if a != 255 {
                for c in &mut p[..3] {
                    *c = ((u32::from(*c) * a + 127) / 255) as u8;
                }
            }
        }
        Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h)?).map(Arc::new)
    });
    reg.images.insert(url.to_string(), px.clone());
    px
}

/// An image URL's size `[w, h]` (null: it cannot be loaded).
fn js_imgsize(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let url = text(args, 0, context)?;
    let px = REG.with(|r| load_image(&mut r.borrow_mut(), &url));
    Ok(match px {
        Some(p) => JsArray::from_iter([JsValue::from(p.width()), JsValue::from(p.height())], context).into(),
        None => JsValue::null(),
    })
}

/// The pixels of a source: a canvas id (number) or an image URL (string).
fn source(reg: &mut Reg, v: Option<&JsValue>, context: &mut Context) -> JsResult<Option<Arc<Pixmap>>> {
    let Some(v) = v else { return Ok(None) };
    if let Some(n) = v.as_number() {
        let frame = reg.frame;
        return Ok(usize::try_from(n as i64)
            .ok()
            .and_then(|i| reg.cvs.get_mut(i))
            .and_then(|c| {
                c.touched = frame;
                c.px.clone()
            })
            .map(Arc::new));
    }
    let url = v.to_string(context)?.to_std_string_escaped();
    Ok(load_image(reg, &url))
}

/// drawImage(id, _, source, sx, sy, sw, sh, dx, dy, dw, dh) -> whether the source could be drawn
fn js_img(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let src = REG.with(|r| {
        let mut reg = r.borrow_mut();
        source(&mut reg, args.get(2), context)
    })?;
    let Some(src) = src else { return Ok(JsValue::from(false)) };
    let v: [f32; 8] = std::array::from_fn(|i| num(args, i + 3));
    if v.iter().any(|x| !x.is_finite()) {
        return Ok(JsValue::from(true));
    }
    let [mut sx, mut sy, mut sw, mut sh, mut dx, mut dy, mut dw, mut dh] = v;
    if sw < 0.0 {
        sx += sw;
        sw = -sw;
    }
    if sh < 0.0 {
        sy += sh;
        sh = -sh;
    }
    if dw < 0.0 {
        dx += dw;
        dw = -dw;
    }
    if dh < 0.0 {
        dy += dh;
        dh = -dh;
    }
    // the source rect clipped to the image (the destination shrinks with it)
    let (iw, ih) = (src.width() as f32, src.height() as f32);
    if sw == 0.0 || sh == 0.0 {
        return Ok(JsValue::from(true));
    }
    let (kx, ky) = (dw / sw, dh / sh);
    if sx < 0.0 {
        dx -= sx * kx;
        sw += sx;
        sx = 0.0;
    }
    if sy < 0.0 {
        dy -= sy * ky;
        sh += sy;
        sy = 0.0;
    }
    sw = sw.min(iw - sx);
    sh = sh.min(ih - sy);
    if sw <= 0.0 || sh <= 0.0 {
        return Ok(JsValue::from(true));
    }
    let (dw, dh) = (sw * kx, sh * ky);
    // a part of the source: cut it out, so filtering never reads past its edge
    let whole = sx == 0.0 && sy == 0.0 && sw == iw && sh == ih;
    let cut;
    let (img, ox, oy) = if whole || sx.fract() != 0.0 || sy.fract() != 0.0 || sw.fract() != 0.0 || sh.fract() != 0.0 {
        (&*src, sx, sy)
    } else {
        cut = tiny_skia::IntRect::from_xywh(sx as i32, sy as i32, sw as u32, sh as u32).and_then(|r| src.clone_rect(r));
        match &cut {
            Some(c) => (c, 0.0, 0.0),
            None => (&*src, sx, sy),
        }
    };
    with_cv(args, |cv, reg| {
        let st = cv.st.clone();
        let pt = st.m.pre_concat(Transform::from_row(kx, 0.0, 0.0, ky, dx - ox * kx, dy - oy * ky));
        let q = if !st.smooth {
            FilterQuality::Nearest
        } else if kx.abs() < 0.5 || ky.abs() < 0.5 {
            FilterQuality::Bicubic
        } else {
            FilterQuality::Bilinear
        };
        let shader = Pattern::new(img.as_ref(), SpreadMode::Pad, q, st.alpha, pt);
        let Some(path) = rect_path(&st.m, dx, dy, dw, dh) else { return };
        // an integer-aligned unscaled blit needs no anti-aliasing at its edges
        render(cv, reg, None, Some((shader, true)), &|px, paint, clip| {
            px.fill_path(&path, paint, FillRule::Winding, Transform::identity(), clip);
        });
    });
    Ok(JsValue::from(true))
}

/// createLinearGradient (kind 0: x0, y0, x1, y1) / createRadialGradient (kind 1: x0, y0, r0, x1, y1, r1) -> paint id
fn js_grad(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let p: [f32; 6] = std::array::from_fn(|i| num(args, i + 1));
    let src = if int(args, 0) == 0 {
        PaintSrc::Linear { p: [p[0], p[1], p[2], p[3]], stops: vec![] }
    } else {
        PaintSrc::Radial { p: [p[0], p[1], p[2].max(0.0), p[3], p[4], p[5].max(0.0)], stops: vec![] }
    };
    Ok(JsValue::from(REG.with(|r| {
        let mut reg = r.borrow_mut();
        reg.paints.push(src);
        (reg.paints.len() - 1) as f64
    })))
}

fn js_stop(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (id, off) = (int(args, 0), num(args, 1));
    let c = parse_color(&text(args, 2, context)?);
    let ok = REG.with(|r| {
        let mut reg = r.borrow_mut();
        let (Some(c), true) = (c, (0.0..=1.0).contains(&off)) else { return false };
        match usize::try_from(id).ok().and_then(|i| reg.paints.get_mut(i)) {
            Some(PaintSrc::Linear { stops, .. } | PaintSrc::Radial { stops, .. }) => {
                // stops keep their order; equal offsets stay in the order added
                let at = stops.iter().position(|(o, _)| *o > off).unwrap_or(stops.len());
                stops.insert(at, (off, c));
                true
            }
            _ => false,
        }
    });
    Ok(JsValue::from(ok))
}

/// createPattern(source, repeat?) -> paint id, or -1
fn js_pat(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let repeat = int(args, 2) != 0;
    let id = REG.with(|r| -> JsResult<f64> {
        let mut reg = r.borrow_mut();
        let Some(px) = source(&mut reg, args.get(1), context)? else { return Ok(-1.0) };
        reg.paints.push(PaintSrc::Pattern { px, repeat });
        Ok((reg.paints.len() - 1) as f64)
    })?;
    Ok(JsValue::from(id))
}

/// The canvas as an image for this paint: its URL, or "" when nothing is drawn on it.
fn js_pub(_: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let id = int(args, 0);
    let url = REG.with(|r| {
        let mut reg = r.borrow_mut();
        let reg = &mut *reg;
        let frame = reg.frame;
        let Some(cv) = usize::try_from(id).ok().and_then(|i| reg.cvs.get_mut(i)) else { return String::new() };
        cv.touched = frame;
        let Some(px) = cv.px.as_ref() else { return String::new() };
        if cv.blank {
            return String::new();
        }
        let url = format!("nbcanvas:{id}-{}", cv.ver);
        if cv.published != cv.ver {
            let old = (cv.published > 0).then(|| format!("nbcanvas:{id}-{}", cv.published));
            let mut rgba = px.data().to_vec();
            for p in rgba.chunks_exact_mut(4) {
                let a = u32::from(p[3]);
                if a != 0 && a != 255 {
                    for c in &mut p[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            reg.out.push(Published { url: url.clone(), old, w: px.width(), h: px.height(), rgba: Arc::new(rgba) });
            cv.published = cv.ver;
        }
        url
    });
    Ok(JsValue::from(JsString::from(url.as_str())))
}

/// `filter: blur(Npx)` -> N (other filters: 0, not drawn)
fn filter_blur(s: &str) -> f32 {
    let s = s.trim();
    s.strip_prefix("blur(")
        .and_then(|r| r.strip_suffix(')'))
        .map(|v| v.trim().trim_end_matches("px").trim())
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0)
}

fn blend_of(s: &str) -> Option<BlendMode> {
    Some(match s {
        "source-over" => BlendMode::SourceOver,
        "source-in" => BlendMode::SourceIn,
        "source-out" => BlendMode::SourceOut,
        "source-atop" => BlendMode::SourceAtop,
        "destination-over" => BlendMode::DestinationOver,
        "destination-in" => BlendMode::DestinationIn,
        "destination-out" => BlendMode::DestinationOut,
        "destination-atop" => BlendMode::DestinationAtop,
        "lighter" | "plus-lighter" => BlendMode::Plus,
        "copy" => BlendMode::Source,
        "xor" => BlendMode::Xor,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

/// A CSS colour: #rgb[a] / #rrggbb[aa], rgb[a]() / hsl[a]() (comma or space syntax, % or number alpha), named
/// colours, transparent. `currentcolor` reads as black.
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim().to_ascii_lowercase();
    if let Some(h) = s.strip_prefix('#') {
        let v: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
        let (r, g, b, a) = match v.len() {
            3 => (v[0] * 17, v[1] * 17, v[2] * 17, 255),
            4 => (v[0] * 17, v[1] * 17, v[2] * 17, v[3] * 17),
            6 => (v[0] * 16 + v[1], v[2] * 16 + v[3], v[4] * 16 + v[5], 255),
            8 => (v[0] * 16 + v[1], v[2] * 16 + v[3], v[4] * 16 + v[5], v[6] * 16 + v[7]),
            _ => return None,
        };
        return Some(Color::from_rgba8(r, g, b, a));
    }
    if let Some(open) = s.find('(') {
        let name = s[..open].trim();
        let body = s[open + 1..].strip_suffix(')')?;
        let parts: Vec<&str> = body.split([',', '/', ' ']).map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.len() < 3 {
            return None;
        }
        let alpha = match parts.get(3) {
            Some(a) => match a.strip_suffix('%') {
                Some(p) => p.parse::<f32>().ok()? / 100.0,
                None => a.parse::<f32>().ok()?,
            },
            None => 1.0,
        }
        .clamp(0.0, 1.0);
        return match name {
            "rgb" | "rgba" => {
                let ch = |p: &str| -> Option<f32> {
                    Some(match p.strip_suffix('%') {
                        Some(v) => v.parse::<f32>().ok()? / 100.0,
                        None => p.parse::<f32>().ok()? / 255.0,
                    })
                };
                Color::from_rgba(ch(parts[0])?.clamp(0.0, 1.0), ch(parts[1])?.clamp(0.0, 1.0), ch(parts[2])?.clamp(0.0, 1.0), alpha)
            }
            "hsl" | "hsla" => {
                let h = parts[0].trim_end_matches("deg").parse::<f32>().ok()?.rem_euclid(360.0) / 360.0;
                let sat = (parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
                let l = (parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
                let q = if l < 0.5 { l * (1.0 + sat) } else { l + sat - l * sat };
                let p = 2.0 * l - q;
                let f = |t: f32| {
                    let t = t.rem_euclid(1.0);
                    if t < 1.0 / 6.0 {
                        p + (q - p) * 6.0 * t
                    } else if t < 0.5 {
                        q
                    } else if t < 2.0 / 3.0 {
                        p + (q - p) * (2.0 / 3.0 - t) * 6.0
                    } else {
                        p
                    }
                };
                Color::from_rgba(f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0), alpha)
            }
            _ => None,
        };
    }
    if s == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    if s == "currentcolor" {
        return Some(Color::BLACK);
    }
    NAMED.iter().find(|(n, _)| *n == s).map(|(_, v)| Color::from_rgba8((v >> 16) as u8, (v >> 8) as u8, *v as u8, 255))
}

const NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_like_css() {
        let rgba = |c: Color| c.to_color_u8();
        let c = |s: &str| {
            parse_color(s).map(|c| {
                let u = rgba(c);
                (u.red(), u.green(), u.blue(), u.alpha())
            })
        };
        assert_eq!(c("#f80"), Some((255, 136, 0, 255)));
        assert_eq!(c("#11223380"), Some((17, 34, 51, 128)));
        assert_eq!(c("rgba(255, 0, 0, 0.5)"), Some((255, 0, 0, 128)));
        assert_eq!(c("rgb(0 128 255 / 50%)"), Some((0, 128, 255, 128)));
        assert_eq!(c("hsl(120, 100%, 50%)"), Some((0, 255, 0, 255)));
        assert_eq!(c("Tomato"), Some((255, 99, 71, 255)));
        assert_eq!(c("transparent"), Some((0, 0, 0, 0)));
        assert_eq!(c("nonsense"), None);
        assert_eq!(c("#12"), None);
    }

    #[test]
    fn blur_spreads_and_keeps_total() {
        let (w, h) = (21, 21);
        let mut d = vec![0u8; w * h * 4];
        let c = (10 * w + 10) * 4;
        d[c..c + 4].copy_from_slice(&[255, 255, 255, 255]);
        blur(&mut d, w, h, 2.0);
        assert!(d[c + 3] > 0 && d[c + 3] < 255);
        assert!(d[((10 * w + 13) * 4) + 3] > 0);
    }
}
