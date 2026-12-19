//! Shape wipes driven by a scalar field: the incoming clip appears where `field(x, y) < T(p)`,
//! with `T` sweeping from below the field's minimum to above its maximum. Feather, border width,
//! border colour and anti-aliasing quality are shared by every wipe and iris.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use super::{Tx, mix, paint, smoothstep};
use crate::image::Image;

/// Edge styling read from the common wipe params (missing params = 0 / off).
#[derive(Clone, Copy, Debug)]
pub struct WipeStyle {
    pub feather: f32,
    pub border: f32,
    pub border_color: [f32; 4],
    pub aa: f32,
}

impl WipeStyle {
    pub(crate) fn of(t: &Tx) -> Self {
        let aa = [0.5, 1.0, 1.75, 2.5][t.choice("antialias").min(3) as usize] * t.scale.clamp(0.25, 1.0);
        WipeStyle { feather: t.px("feather"), border: t.px("border_width"), border_color: t.color("border_color"), aa }
    }
    fn margin(&self) -> f32 {
        self.border + self.feather + 2.0 * self.aa + 1.0
    }
}

/// Coverage of (B, B+border) at signed distance `d` (negative = inside the B region).
#[inline]
pub(crate) fn coverage(st: &WipeStyle, d: f32) -> (f32, f32) {
    let s = (st.feather + st.aa) * 0.5;
    let kb = 1.0 - smoothstep(-s, s, d);
    let ko = if st.border > 0.0 { 1.0 - smoothstep(st.border - s, st.border + s, d) } else { kb };
    (kb, ko.max(kb))
}

/// Composite one pixel of A/B/border for signed distance `d`.
#[inline]
pub(crate) fn wipe_px(st: &WipeStyle, a: [f32; 4], b: [f32; 4], d: f32) -> [f32; 4] {
    let (kb, ko) = coverage(st, d);
    let mut o = [0.0; 4];
    for k in 0..4 {
        o[k] = a[k] * (1.0 - ko) + st.border_color[k] * (ko - kb) + b[k] * kb;
    }
    o
}

/// Min/max of `field` over a coarse grid covering the frame (edges included).
fn field_range(w: f32, h: f32, field: &(impl Fn(f32, f32) -> f32 + Sync)) -> (f32, f32) {
    let n = 48;
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for j in 0..=n {
        for i in 0..=n {
            let v = field(w * i as f32 / n as f32, h * j as f32 / n as f32);
            if v.is_finite() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
    }
    if lo.is_finite() { (lo, hi) } else { (0.0, 1.0) }
}

/// Stretch Wipe's numbers (also the GPU mix's): direction, stretch length and the edge position
/// along the direction (B before it, the smear of B over the next `stretch` pixels, then A).
pub(crate) fn stretch_params(t: &Tx) -> (f32, f32, f32, f32) {
    let (dx, dy) = t.dir();
    let s_len = t.px("stretch").max(1.0);
    let (lo, hi) = field_range(t.wf, t.hf, &|x: f32, y: f32| x * dx + y * dy);
    (dx, dy, s_len, lo - s_len + t.p * (hi - lo + 2.0 * s_len))
}

/// Neon Wipe's numbers (also the GPU mix's).
pub(crate) struct Neon {
    pub dx: f32,
    pub dy: f32,
    pub glow: f32,
    pub col: [f32; 4],
    pub amt: f32,
    pub thr: f32,
    pub fade: f32,
}

pub(crate) fn neon_params(t: &Tx) -> Neon {
    let (dx, dy) = angle_dir(t.num("angle"));
    let glow = t.px("glow").max(1.0);
    let (lo, hi) = field_range(t.wf, t.hf, &|x: f32, y: f32| x * dx + y * dy);
    let m = glow * 0.5 + 2.0;
    Neon {
        dx,
        dy,
        glow,
        col: t.color("color"),
        amt: t.frac("amount"),
        thr: lo - m + t.p * (hi - lo + 2.0 * m),
        fade: (t.p * 10.0).min((1.0 - t.p) * 10.0).min(1.0),
    }
}

/// The field value where the wipe's edge sits at progress `t.p`.
pub(crate) fn threshold(t: &Tx, st: &WipeStyle, field: &(impl Fn(f32, f32) -> f32 + Sync)) -> f32 {
    let (lo, hi) = field_range(t.wf, t.hf, field);
    let m = st.margin() + (hi - lo) * 0.01;
    lo - m + t.p * (hi - lo + 2.0 * m)
}

/// The sweeping wipe: B where `field < T(p)` (field in pixels).
pub(crate) fn field_wipe(t: &Tx, st: WipeStyle, field: impl Fn(f32, f32) -> f32 + Sync) -> Image {
    let thr = threshold(t, &st, &field);
    paint(t.w, t.h, |x, y| wipe_px(&st, t.pa(x, y), t.pb(x, y), field(x, y) - thr))
}

/// The shape wipes the GPU mix stage also draws (`assembly-gpu` `mix.wgsl` `field`, same maths):
/// Linear / Soft Wipe, the four irises, Barn Doors, Clock Wipe, Radial Wipe, Inset, Star, Panel
/// and Plateau Wipe, VR Iris Wipe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Field {
    /// 0 linear, 1 round, 2 box, 3 diamond, 4 cross, 5 barn doors vertical, 6 horizontal,
    /// 7 clock (`dx` start angle in radians, `dy` scale), 8 radial (`cx, cy` the corner, `dx` its
    /// first edge's angle, `dy` scale), 9 inset (`cx, cy` the corner), 10 star (`dx` rotation in
    /// radians, `dy` points, `e0` inner radius), 11 panel (`dx, dy` travel, `cx` the across
    /// length, `cy` the per-panel step, `e0` panels), 12 plateau (`dx, dy` travel, `cx, cy` the
    /// across range start / span, `e0` plateaus, `e1` step), 13 VR iris (great circle).
    pub kind: u32,
    pub cx: f32,
    pub cy: f32,
    pub asp: f32,
    pub dx: f32,
    pub dy: f32,
    pub e0: f32,
    pub e1: f32,
}

impl Field {
    pub(crate) fn of(id: &str, t: &Tx) -> Option<Field> {
        let (cx, cy) = t.center();
        let asp = t.wf / t.hf.max(1.0);
        let f = |kind, (dx, dy)| Some(Field { kind, cx, cy, asp, dx, dy, e0: 0.0, e1: 0.0 });
        let (w, h) = (t.wf, t.hf);
        match id {
            "star_wipe" => {
                let n = t.num("points").round().clamp(3.0, 24.0);
                return Some(Field { kind: 10, cx, cy, asp, dx: t.num("rotation").to_radians(), dy: n, e0: t.frac("inner"), e1: 0.0 });
            }
            "panel_wipe" => {
                let (dx, dy) = t.dir();
                let n = t.num("panels").round().clamp(1.0, 64.0);
                let across_len = if dx != 0.0 { h } else { w };
                return Some(Field { kind: 11, cx: across_len, cy: t.travel() * 0.6 / n, asp, dx, dy, e0: n, e1: 0.0 });
            }
            "plateau_wipe" => {
                let (dx, dy) = angle_dir(t.num("angle"));
                let n = t.num("plateaus").round().clamp(1.0, 64.0);
                let (lo, hi) = field_range(w, h, &|x: f32, y: f32| -x * dy + y * dx);
                let step = w.max(h) * 0.35 / n.max(1.0);
                return Some(Field { kind: 12, cx: lo, cy: (hi - lo).max(1.0), asp, dx, dy, e0: n, e1: step });
            }
            _ => {}
        }
        match id {
            "linear_wipe" | "soft_wipe" => f(0, angle_dir(t.num("angle"))),
            // TRN-056: the edge wipe from its Direction, with border and anti-aliasing
            "wipe" => f(0, t.dir()),
            "iris_round" => f(1, (0.0, 0.0)),
            "iris_box" => f(2, (0.0, 0.0)),
            "iris_diamond" => f(3, (0.0, 0.0)),
            "iris_cross" => f(4, (0.0, 0.0)),
            "barn_doors" => f(if t.choice("orientation") == 1 { 5 } else { 6 }, (0.0, 0.0)),
            "clock_wipe" => f(7, (t.num("start").to_radians(), (t.wf + t.hf) * 0.5)),
            "radial_wipe" => {
                let (w, h) = (t.wf, t.hf);
                let (ox, oy, a0) = match t.choice("corner") {
                    1 => (w, 0.0, FRAC_PI_2),
                    2 => (w, h, PI),
                    3 => (0.0, h, -FRAC_PI_2),
                    _ => (0.0, 0.0, 0.0),
                };
                Some(Field { kind: 8, cx: ox, cy: oy, asp, dx: a0, dy: (w + h) * 0.5, e0: 0.0, e1: 0.0 })
            }
            // great-circle distance on the equirectangular sphere (`dx, dy` = sin / cos of the
            // centre's latitude, `e0, e1` = frame size)
            "vr_iris_wipe" => {
                let lat0 = FRAC_PI_2 - cy / h * PI;
                Some(Field { kind: 13, cx, cy, asp, dx: lat0.sin(), dy: lat0.cos(), e0: w, e1: h })
            }
            "inset" => {
                let (ox, oy) = match t.choice("corner") {
                    1 => (t.wf, 0.0),
                    2 => (t.wf, t.hf),
                    3 => (0.0, t.hf),
                    _ => (0.0, 0.0),
                };
                Some(Field { kind: 9, cx: ox, cy: oy, asp, dx: 0.0, dy: 0.0, e0: 0.0, e1: 0.0 })
            }
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn at(&self, x: f32, y: f32) -> f32 {
        let Field { cx, cy, asp, dx, dy, e0, e1, .. } = *self;
        match self.kind {
            0 => x * dx + y * dy,
            1 => ((x - cx).powi(2) + (y - cy).powi(2)).sqrt(),
            2 => (x - cx).abs().max((y - cy).abs() * asp),
            3 => (x - cx).abs() + (y - cy).abs() * asp,
            4 => {
                let (u, v) = ((x - cx).abs(), (y - cy).abs() * asp);
                let k = 0.3;
                (u / k).max(v).min(u.max(v / k))
            }
            5 => (x - cx).abs(),
            7 => {
                let a = (x - cx).atan2(-(y - cy)) - dx;
                a.rem_euclid(TAU) / TAU * dy
            }
            8 => {
                // angle measured clockwise (screen) from the corner's first edge
                let a = ((y - cy).atan2(x - cx) - dx).rem_euclid(TAU);
                let a = if a > PI * 1.5 { 0.0 } else { a.min(FRAC_PI_2) };
                a / FRAC_PI_2 * dy
            }
            9 => (x - cx).abs().max((y - cy).abs() * asp),
            10 => {
                let (s, c) = dx.sin_cos();
                let (u, v) = (x - cx, y - cy);
                star_dist(u * c + v * s, -u * s + v * c, dy as u32, e0)
            }
            11 => {
                let across = if dx != 0.0 { y } else { x };
                let idx = (across / cx * e0).floor().clamp(0.0, e0 - 1.0);
                x * dx + y * dy + idx * cy
            }
            12 => {
                let across = ((-x * dy + y * dx) - cx) / cy;
                let idx = (across * e0).floor().clamp(0.0, e0 - 1.0);
                x * dx + y * dy + (idx - (e0 - 1.0) / 2.0).abs() * e1
            }
            13 => {
                let lon = |x: f32| x / e0 * TAU - PI;
                let lat1 = FRAC_PI_2 - y / e1 * PI;
                let c = dx * lat1.sin() + dy * lat1.cos() * (lon(x) - lon(cx)).cos();
                c.clamp(-1.0, 1.0).acos() * (e0 / TAU)
            }
            _ => (y - cy).abs() * asp,
        }
    }
}

/// Unit vector of travel for an angle param (0° = up, 90° = right).
pub(crate) fn angle_dir(deg: f32) -> (f32, f32) {
    let r = deg.to_radians();
    (r.sin(), -r.cos())
}

/// Distance metric of a shape of unit "radius" (value < R ⇔ inside a shape of size R).
pub(crate) fn shape_dist(shape: u32, x: f32, y: f32) -> f32 {
    let r = (x * x + y * y).sqrt();
    let th = (-y).atan2(x); // y up
    let ngon = |n: f32, rot: f32| {
        let seg = TAU / n;
        let a = (th - rot).rem_euclid(seg) - seg / 2.0;
        r * a.cos() / (PI / n).cos()
    };
    match shape {
        1 => x.abs().max(y.abs()),
        2 => (x.abs() + y.abs()) * std::f32::consts::FRAC_1_SQRT_2,
        3 => star_dist(x, y, 5, 0.45),
        4 => {
            // cardioid "heart": cusp at the top, point at the bottom
            let s = 0.5 * (1.0 - th.sin()) + 0.08;
            r / s * 0.5
        }
        5 => ngon(3.0, FRAC_PI_2 - PI / 3.0),
        6 => ngon(6.0, 0.0),
        _ => r,
    }
}

/// Star metric with `n` points and inner radius `inner` (fraction of outer): straight edges
/// between each point and the neighbouring inner vertex.
pub(crate) fn star_dist(x: f32, y: f32, n: u32, inner: f32) -> f32 {
    let r = (x * x + y * y).sqrt();
    if r < 1e-6 {
        return 0.0;
    }
    let th = (-y).atan2(x) - FRAC_PI_2; // first point up
    let seg = TAU / n.max(2) as f32;
    let a = (th.rem_euclid(seg) - seg / 2.0).abs(); // 0 at an inner vertex, seg/2 at a point
    let a = seg / 2.0 - a; // angle from the point
    let ri = inner.clamp(0.05, 1.0);
    // edge from P0 = (1, 0) to P1 = ri·(cos(seg/2), sin(seg/2)); ray at angle a
    let (p1x, p1y) = (ri * (seg / 2.0).cos(), ri * (seg / 2.0).sin());
    let (ex, ey) = (p1x - 1.0, p1y);
    let (dx, dy) = (a.cos(), a.sin());
    let denom = dx * ey - dy * ex;
    let tr = if denom.abs() < 1e-9 { 1.0 } else { (ey) / denom }; // cross(P0, E) / cross(D, E) with P0 = (1, 0)
    r / tr.max(0.05)
}

pub(super) fn apply(id: &str, t: &Tx) -> Option<Image> {
    let st = WipeStyle::of(t);
    if let Some(f) = Field::of(id, t) {
        return Some(field_wipe(t, st, move |x, y| f.at(x, y)));
    }
    Some(match id {
        "stretch_wipe" => {
            let (dx, dy, s_len, e) = stretch_params(t);
            paint(t.w, t.h, |x, y| {
                let s = x * dx + y * dy;
                if s < e {
                    t.pb(x, y)
                } else if s < e + s_len {
                    let back = s - e;
                    let smear = t.sbc(x - dx * back, y - dy * back);
                    mix(smear, t.pa(x, y), smoothstep(0.0, 1.0, back / s_len))
                } else {
                    t.pa(x, y)
                }
            })
        }
        "neon_wipe" => {
            let Neon { dx, dy, glow, col, amt, thr, fade } = neon_params(t);
            let st = WipeStyle { feather: 0.0, border: 0.0, border_color: [0.0; 4], aa: st.aa };
            paint(t.w, t.h, |x, y| {
                let d = x * dx + y * dy - thr;
                let base = wipe_px(&st, t.pa(x, y), t.pb(x, y), d);
                let core = (-(d / (glow * 0.08)).powi(2)).exp();
                let halo = (-d.abs() / (glow * 0.5)).exp();
                let k = (core * 1.5 + halo * 0.8) * amt * fade;
                super::add_light(base, col, k)
            })
        }
        _ => return None,
    })
}
