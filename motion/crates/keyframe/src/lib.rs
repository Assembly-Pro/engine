//! Animated values with the reference motion graphics app keyframe semantics.
//!
//! * **Temporal** interpolation between two keys is linear, Bezier or hold. Bezier eases are given
//!   per dimension as *speed* (value units per second) and *influence* (fraction of the segment's
//!   duration, 0.1 %–100 %), exactly the numbers the Keyframe Velocity dialog shows.
//! * **Spatial** properties (Position, Anchor Point, Point effect params) move along a Bezier motion
//!   path defined by spatial tangents; their temporal ease is a single speed along the path
//!   (pixels/second), evaluated through an arc-length table.
//! * Auto-Bezier derives neighbouring tangents; continuous Bezier preserves coupled manual slopes.

pub mod text_doc;
pub mod value;

use assembly_motion_time::{TICKS_PER_SECOND, Tick};
use serde::{Deserialize, Serialize};
pub use text_doc::{
    BaselineOption, BoxAutoFit, BoxVerticalAlign, CharStyle, Composer, Direction, FigureStyle, FigureWidth, Kerning, LineJoin, OpenType, ParaStyle, StyleRun,
};
pub use value::{FeatherPoint, Gradient, Justify, ShapePath, TextDoc, Value};

/// Temporal interpolation on one side of a keyframe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Interp {
    #[default]
    Linear,
    Bezier,
    Hold,
}

impl Interp {
    pub fn label(self) -> &'static str {
        match self {
            Interp::Linear => "Linear",
            Interp::Bezier => "Bezier",
            Interp::Hold => "Hold",
        }
    }
}

/// Temporal ease on one side of a key: speed in units/s and influence 0..1 (fraction of the
/// adjacent segment duration).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Ease {
    pub speed: f64,
    pub influence: f64,
}

impl Default for Ease {
    fn default() -> Self {
        Ease { speed: 0.0, influence: 1.0 / 6.0 }
    }
}

impl Ease {
    /// Easy Ease: zero speed, 33.33 % influence.
    pub const EASY: Ease = Ease { speed: 0.0, influence: 1.0 / 3.0 };
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Keyframe {
    pub time: Tick,
    pub value: Value,
    #[serde(default)]
    pub in_interp: Interp,
    #[serde(default)]
    pub out_interp: Interp,
    /// Per-dimension (or one entry for spatial / single-dimension values).
    #[serde(default)]
    pub in_ease: Vec<Ease>,
    #[serde(default)]
    pub out_ease: Vec<Ease>,
    /// Temporal continuous / auto Bezier flags.
    #[serde(default)]
    pub continuous: bool,
    #[serde(default)]
    pub auto_bezier: bool,
    /// Spatial tangents relative to the key value (spatial properties only).
    #[serde(default)]
    pub spatial_in: [f64; 3],
    #[serde(default)]
    pub spatial_out: [f64; 3],
    /// Spatial auto-Bezier: tangents computed from neighbours.
    #[serde(default = "yes")]
    pub spatial_auto: bool,
    #[serde(default)]
    pub spatial_continuous: bool,
    #[serde(default)]
    pub roving: bool,
    /// Keyframe color label: index into the label list (0 = None).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub label: u8,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

fn yes() -> bool {
    true
}

impl Keyframe {
    pub fn new(time: Tick, value: Value) -> Keyframe {
        Keyframe {
            time,
            value,
            in_interp: Interp::Linear,
            out_interp: Interp::Linear,
            in_ease: vec![],
            out_ease: vec![],
            continuous: false,
            auto_bezier: false,
            spatial_in: [0.0; 3],
            spatial_out: [0.0; 3],
            spatial_auto: true,
            spatial_continuous: false,
            roving: false,
            label: 0,
        }
    }
    pub fn hold(mut self) -> Keyframe {
        self.in_interp = Interp::Hold;
        self.out_interp = Interp::Hold;
        self
    }
    /// Easy Ease on both sides.
    pub fn eased(mut self) -> Keyframe {
        self.in_interp = Interp::Bezier;
        self.out_interp = Interp::Bezier;
        let n = self.value.dims().max(1);
        self.in_ease = vec![Ease::EASY; n];
        self.out_ease = vec![Ease::EASY; n];
        self
    }
    /// Shape of the keyframe icon in the timeline.
    pub fn icon(&self) -> KeyIcon {
        let side = |i: Interp, auto: bool| match i {
            Interp::Hold => KeyHalf::Hold,
            Interp::Linear => KeyHalf::Linear,
            Interp::Bezier if auto => KeyHalf::Auto,
            Interp::Bezier => KeyHalf::Bezier,
        };
        KeyIcon { left: side(self.in_interp, self.auto_bezier), right: side(self.out_interp, self.auto_bezier) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyHalf {
    Linear,
    Bezier,
    Auto,
    Hold,
}

/// Keyframe icon halves (diamond = linear, hourglass = bezier/ease, circle = auto, square = hold).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyIcon {
    pub left: KeyHalf,
    pub right: KeyHalf,
}

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}

/// Cubic Bezier in 1D.
fn bez(p0: f64, p1: f64, p2: f64, p3: f64, u: f64) -> f64 {
    let v = 1.0 - u;
    v * v * v * p0 + 3.0 * v * v * u * p1 + 3.0 * v * u * u * p2 + u * u * u * p3
}
fn bez_d(p0: f64, p1: f64, p2: f64, p3: f64, u: f64) -> f64 {
    let v = 1.0 - u;
    3.0 * v * v * (p1 - p0) + 6.0 * v * u * (p2 - p1) + 3.0 * u * u * (p3 - p2)
}

/// Solve `bez(x0..x3, u) = x` for u in 0..1 (x curve monotone).
fn solve_u(x0: f64, x1: f64, x2: f64, x3: f64, x: f64) -> f64 {
    if x <= x0 {
        return 0.0;
    }
    if x >= x3 {
        return 1.0;
    }
    let mut u = (x - x0) / (x3 - x0);
    for _ in 0..8 {
        let f = bez(x0, x1, x2, x3, u) - x;
        if f.abs() < 1e-12 {
            return u;
        }
        let d = bez_d(x0, x1, x2, x3, u);
        if d.abs() < 1e-12 {
            break;
        }
        let n = u - f / d;
        if !(0.0..=1.0).contains(&n) {
            break;
        }
        u = n;
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..60 {
        let mid = (lo + hi) * 0.5;
        if bez(x0, x1, x2, x3, mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) * 0.5
}

/// Fraction of progress 0..1 through a 1D Bezier temporal segment whose value goes from 0 to 1,
/// with normalised out/in speeds (speed × duration / Δvalue) and influences.
pub fn ease_progress(out_speed_n: f64, out_inf: f64, in_speed_n: f64, in_inf: f64, x: f64) -> f64 {
    // Overlapping influences are kept as-is, as in the reference motion graphics app (see segment_value).
    let (i0, i1) = (out_inf.clamp(0.0, 1.0), in_inf.clamp(0.0, 1.0));
    let u = solve_u(0.0, i0, 1.0 - i1, 1.0, x);
    bez(0.0, out_speed_n * i0, 1.0 - in_speed_n * i1, 1.0, u)
}

/// Spatial cubic segment with an arc-length table.
struct SpatialSeg {
    p: [[f64; 3]; 4],
    /// Cumulative length at u = i / N.
    table: Vec<f64>,
}

const ARC_N: usize = 96;

impl SpatialSeg {
    fn new(p: [[f64; 3]; 4]) -> SpatialSeg {
        let mut table = Vec::with_capacity(ARC_N + 1);
        table.push(0.0);
        let mut acc = 0.0;
        for i in 1..=ARC_N {
            acc += Self::arc(&p, (i - 1) as f64 / ARC_N as f64, i as f64 / ARC_N as f64);
            table.push(acc);
        }
        // A straight path (handles on the chord, not overshooting) is exactly as long as its chord;
        // pin the table to it so quadrature rounding never leaks into roving or path speed.
        if let Some(len) = Self::straight_length(&p)
            && acc > 0.0
        {
            table.iter_mut().for_each(|v| *v *= len / acc);
        }
        SpatialSeg { p, table }
    }
    fn straight_length(p: &[[f64; 3]; 4]) -> Option<f64> {
        let d = [p[3][0] - p[0][0], p[3][1] - p[0][1], p[3][2] - p[0][2]];
        let dd = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if dd <= 0.0 {
            return None;
        }
        for q in &p[1..3] {
            let v = [q[0] - p[0][0], q[1] - p[0][1], q[2] - p[0][2]];
            let along = (v[0] * d[0] + v[1] * d[1] + v[2] * d[2]) / dd;
            let off = [v[0] - along * d[0], v[1] - along * d[1], v[2] - along * d[2]];
            if !(0.0..=1.0).contains(&along) || off[0] * off[0] + off[1] * off[1] + off[2] * off[2] > 1e-18 * dd {
                return None;
            }
        }
        Some(dd.sqrt())
    }
    fn point(p: &[[f64; 3]; 4], u: f64) -> [f64; 3] {
        [bez(p[0][0], p[1][0], p[2][0], p[3][0], u), bez(p[0][1], p[1][1], p[2][1], p[3][1], u), bez(p[0][2], p[1][2], p[2][2], p[3][2], u)]
    }
    /// |dB/du|: parametric speed of the cubic.
    fn speed(p: &[[f64; 3]; 4], u: f64) -> f64 {
        let w = 1.0 - u;
        let mut sq = 0.0;
        for d in 0..3 {
            let v = 3.0 * w * w * (p[1][d] - p[0][d]) + 6.0 * w * u * (p[2][d] - p[1][d]) + 3.0 * u * u * (p[3][d] - p[2][d]);
            sq += v * v;
        }
        sq.sqrt()
    }
    /// Arc length over [a, b] by 5-point Gauss-Legendre quadrature.
    fn arc(p: &[[f64; 3]; 4], a: f64, b: f64) -> f64 {
        const X: [f64; 5] = [0.0, -0.538_469_310_105_683, 0.538_469_310_105_683, -0.906_179_845_938_664, 0.906_179_845_938_664];
        const W: [f64; 5] = [0.568_888_888_888_889, 0.478_628_670_499_366, 0.478_628_670_499_366, 0.236_926_885_056_189, 0.236_926_885_056_189];
        let (m, h) = ((a + b) / 2.0, (b - a) / 2.0);
        h * X.iter().zip(W).map(|(x, w)| w * Self::speed(p, m + h * x)).sum::<f64>()
    }
    fn length(&self) -> f64 {
        *self.table.last().unwrap_or(&0.0)
    }
    fn at_length(&self, s: f64) -> [f64; 3] {
        let len = self.length();
        if len <= 0.0 {
            return self.p[0];
        }
        // Past either end (an overshooting ease, e.g. CSS `cubic-bezier(.34,1.56,.64,1)`): carry on
        // along the end's direction, the way the 1D curve overshoots its end value.
        if s > len || s < 0.0 {
            let (end, from, to) = if s > len { (3, 2, 3) } else { (0, 1, 0) };
            let mut d = [0.0; 3];
            for (f, t) in [(from, to), (3 - to, to)] {
                d = [self.p[t][0] - self.p[f][0], self.p[t][1] - self.p[f][1], self.p[t][2] - self.p[f][2]];
                if d.iter().any(|v| v.abs() > 1e-12) {
                    break;
                }
            }
            let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-12);
            let over = if s > len { s - len } else { -s };
            return [0, 1, 2].map(|k| self.p[end][k] + d[k] / n * over);
        }
        let i = self.table.partition_point(|&v| v < s).clamp(1, ARC_N);
        let (a, b) = (self.table[i - 1], self.table[i]);
        let f = if b > a { (s - a) / (b - a) } else { 0.0 };
        // Newton-refine u inside the bracket so speed along the path is exact, not piecewise
        // (the reference motion graphics app moves at constant speed on linear paths; the reference motion graphics app oracle `ae_oracle_spatial_and_auto`).
        let (ua, ub) = ((i - 1) as f64 / ARC_N as f64, i as f64 / ARC_N as f64);
        let mut u = ua + f * (ub - ua);
        for _ in 0..4 {
            let d = Self::speed(&self.p, u);
            if d < 1e-12 {
                break;
            }
            u = (u - (a + Self::arc(&self.p, ua, u) - s) / d).clamp(ua, ub);
        }
        Self::point(&self.p, u)
    }
}

fn v3(v: &Value) -> [f64; 3] {
    v.as_vec3()
}

/// Auto-Bezier spatial tangents (Catmull-Rom style) for key `i`.
/// The reference motion graphics app' spatial auto-Bezier (Catmull-Rom): out tangent = (next - previous) / 6, in
/// tangent its negative; the first key uses (next - self) / 6, the last (self - previous) / 6.
/// Verified against the reference motion graphics app 22.6 (expr crate `ae_oracle_spatial_and_auto`).
fn auto_spatial(keys: &[Keyframe], i: usize) -> ([f64; 3], [f64; 3]) {
    if keys.len() < 2 {
        return ([0.0; 3], [0.0; 3]);
    }
    let a = v3(&keys[i.saturating_sub(1)].value);
    let c = v3(&keys[(i + 1).min(keys.len() - 1)].value);
    let tout = [(c[0] - a[0]) / 6.0, (c[1] - a[1]) / 6.0, (c[2] - a[2]) / 6.0];
    ([-tout[0], -tout[1], -tout[2]], tout)
}

/// Effective spatial tangents of key `i` (auto or stored).
pub fn spatial_tangents(keys: &[Keyframe], i: usize) -> ([f64; 3], [f64; 3]) {
    if keys[i].spatial_auto { auto_spatial(keys, i) } else { (keys[i].spatial_in, keys[i].spatial_out) }
}

/// Effective temporal ease of key `i` for dimension `d` (auto-Bezier keys get the neighbour slope).
fn effective_ease(keys: &[Keyframe], i: usize, d: usize, spatial: bool, out: bool) -> Ease {
    let k = &keys[i];
    let list = if out { &k.out_ease } else { &k.in_ease };
    if k.auto_bezier && keys.len() > 1 {
        // The reference motion graphics app 22.6: an Auto Bezier key takes the slope between its neighbours (an end key, the
        // slope of its one segment); on a motion path, the path length over that time
        // (engine `ae_kfops_oracle` hold-twice-*).
        let (a, c) = (i.saturating_sub(1), (i + 1).min(keys.len() - 1));
        let dt = (secs(keys[c].time) - secs(keys[a].time)).max(1e-12);
        let slope = if spatial {
            (a..c).map(|j| spatial_segment_length(keys, j)).sum::<f64>() / dt
        } else {
            let (va, vc) = (keys[a].value.components(), keys[c].value.components());
            (vc.get(d).unwrap_or(&0.0) - va.get(d).unwrap_or(&0.0)) / dt
        };
        return Ease { speed: slope, influence: 1.0 / 6.0 };
    }
    list.get(d).or(list.first()).copied().unwrap_or_default()
}

/// Influence the reference motion graphics app gives a linear key side (16.67 %); it shapes a segment whose other
/// side is Bezier. Verified against the reference motion graphics app 22.6 (expr crate `ae_oracle_eased_keys`).
pub const LINEAR_SIDE_INFLUENCE: f64 = 1.0 / 6.0;

/// The ease a key side presents in the Graph Editor and the Keyframe Velocity dialog: stored
/// Bezier eases, auto-Bezier slopes, or the equivalent of a linear side (speed of the straight
/// segment, 16.67 % influence). `None` for hold sides and sides without a neighbour.
pub fn side_ease(keys: &[Keyframe], i: usize, d: usize, spatial: bool, out: bool) -> Option<Ease> {
    let k = keys.get(i)?;
    let j = if out { i + 1 } else { i.checked_sub(1)? };
    let n = keys.get(j)?;
    let interp = if out { k.out_interp } else { k.in_interp };
    if interp == Interp::Hold || (!out && n.out_interp == Interp::Hold) || !k.value.interpolates() {
        return None;
    }
    let is_spatial = spatial && matches!(k.value, Value::Vec2(_) | Value::Vec3(_));
    if interp == Interp::Linear {
        let dur = (secs(k.time) - secs(n.time)).abs().max(1e-12);
        let dv = if is_spatial {
            let (a, b) = if out { (i, j) } else { (j, i) };
            spatial_segment_length(keys, a.min(b))
        } else {
            let a = k.value.components();
            let b = n.value.components();
            let dv = b.get(d).unwrap_or(&0.0) - a.get(d).unwrap_or(&0.0);
            if out { dv } else { -dv }
        };
        return Some(Ease { speed: dv / dur, influence: LINEAR_SIDE_INFLUENCE });
    }
    Some(effective_ease(keys, i, if is_spatial { 0 } else { d }, is_spatial, out))
}

/// A CSS timing function `cubic-bezier(x1, y1, x2, y2)` (or `linear`, `ease`, `ease-in`,
/// `ease-out`, `ease-in-out`), case-insensitive. `None` when it is not one, or x is outside 0..1.
pub fn css_curve(s: &str) -> Option<[f64; 4]> {
    let s = s.trim().to_ascii_lowercase();
    let c = match s.as_str() {
        "linear" => [0.0, 0.0, 1.0, 1.0],
        "ease" => [0.25, 0.1, 0.25, 1.0],
        "ease-in" => [0.42, 0.0, 1.0, 1.0],
        "ease-out" => [0.0, 0.0, 0.58, 1.0],
        "ease-in-out" => [0.42, 0.0, 0.58, 1.0],
        _ => {
            let args = s.strip_prefix("cubic-bezier(")?.strip_suffix(')')?;
            let v: Vec<f64> = args.split(',').map(|a| a.trim().parse::<f64>().ok()).collect::<Option<_>>()?;
            <[f64; 4]>::try_from(v).ok()?
        }
    };
    (c.iter().all(|v| v.is_finite()) && (0.0..=1.0).contains(&c[0]) && (0.0..=1.0).contains(&c[2])).then_some(c)
}

/// Shape segment `i` → `i + 1` exactly like the CSS curve `[x1, y1, x2, y2]` (x = time, y =
/// progress; y may leave 0..1 to overshoot): Bezier out-ease on key `i`, in-ease on key `i + 1`.
/// The segment's the reference motion graphics app cubic is (0, i0, 1 - i1, 1) in time and (0, s0 i0, 1 - s1 i1, 1) in
/// normalised value, so influence = x and speed = y / x (scaled to value units per second).
pub fn css_ease(keys: &mut [Keyframe], i: usize, [x1, y1, x2, y2]: [f64; 4], spatial: bool) {
    let (Some(a), Some(b)) = (keys.get(i), keys.get(i + 1)) else { return };
    let dur = (secs(b.time) - secs(a.time)).max(1e-12);
    let is_spatial = spatial && matches!(a.value, Value::Vec2(_) | Value::Vec3(_));
    let (ca, cb) = (a.value.components(), b.value.components());
    let dvs: Vec<f64> = if is_spatial {
        vec![spatial_segment_length(keys, i)]
    } else if ca.is_empty() || ca.len() != cb.len() {
        vec![1.0] // paths, gradients: dimension 0 is overall progress
    } else {
        ca.iter().zip(&cb).map(|(a, b)| b - a).collect()
    };
    // Influence 0 can't carry a slope: the smallest the reference motion graphics app influence (0.1 %) stands in.
    let (i0, i1) = (x1.max(1e-3), (1.0 - x2).max(1e-3));
    let out = dvs.iter().map(|dv| Ease { speed: y1 * dv / (i0 * dur), influence: i0 }).collect();
    let inn = dvs.iter().map(|dv| Ease { speed: (1.0 - y2) * dv / (i1 * dur), influence: i1 }).collect();
    let a = &mut keys[i];
    (a.out_interp, a.out_ease, a.auto_bezier, a.continuous) = (Interp::Bezier, out, false, false);
    let b = &mut keys[i + 1];
    (b.in_interp, b.in_ease, b.auto_bezier, b.continuous) = (Interp::Bezier, inn, false, false);
}

/// Arc length of the spatial segment `i` → `i + 1` (motion-path length).
pub fn spatial_segment_length(keys: &[Keyframe], i: usize) -> f64 {
    let (Some(a), Some(b)) = (keys.get(i), keys.get(i + 1)) else { return 0.0 };
    let p0 = v3(&a.value);
    let p3 = v3(&b.value);
    let (_, out_t) = spatial_tangents(keys, i);
    let (in_t, _) = spatial_tangents(keys, i + 1);
    SpatialSeg::new([p0, [p0[0] + out_t[0], p0[1] + out_t[1], p0[2] + out_t[2]], [p3[0] + in_t[0], p3[1] + in_t[1], p3[2] + in_t[2]], p3]).length()
}

/// Re-time roving keyframes: each run of roving keys between two fixed (non-roving) keys gets
/// times proportional to the motion-path length, so the layer moves through them at one
/// constant speed (the reference motion graphics app' "Rove Across Time"). The first and last keys never rove.
/// Returns true when any key time changed. Key order is preserved.
pub fn retime_roving(keys: &mut [Keyframe], spatial: bool) -> bool {
    let n = keys.len();
    if n < 3 {
        for k in keys.iter_mut() {
            k.roving = false;
        }
        return false;
    }
    keys[0].roving = false;
    keys[n - 1].roving = false;
    if !keys.iter().any(|k| k.roving) {
        return false;
    }
    let mut changed = false;
    let mut a = 0;
    while a < n - 1 {
        let Some(b) = (a + 1..n).find(|&j| !keys[j].roving) else { break };
        if b > a + 1 {
            // Cumulative path length (spatial) or value distance (other) of the run a..=b.
            let mut acc = vec![0.0];
            for i in a..b {
                let len = if spatial && matches!(keys[i].value, Value::Vec2(_) | Value::Vec3(_)) {
                    spatial_segment_length(keys, i)
                } else {
                    let x = keys[i].value.components();
                    let y = keys[i + 1].value.components();
                    x.iter().zip(&y).map(|(p, q)| (q - p) * (q - p)).sum::<f64>().sqrt()
                };
                acc.push(acc.last().unwrap_or(&0.0) + len);
            }
            let total = *acc.last().unwrap_or(&0.0);
            let (t0, t1) = (keys[a].time, keys[b].time);
            // The run moves like one segment: the fixed keys' outer eases shape the whole run
            // (the reference motion graphics app 22.6, engine `ae_kfops_oracle` rove-eased), so a length fraction maps to the
            // time where that eased progress is reached.
            let dur = (secs(t1) - secs(t0)).max(1e-12);
            let path = spatial && matches!(keys[a].value, Value::Vec2(_) | Value::Vec3(_));
            let side = |k: usize, out: bool| {
                let interp = if out { keys[k].out_interp } else { keys[k].in_interp };
                let e = if path && interp == Interp::Bezier {
                    effective_ease(keys, k, 0, true, out)
                } else {
                    Ease { speed: total / dur, influence: LINEAR_SIDE_INFLUENCE }
                };
                (e.speed * dur / total.max(1e-12), e.influence)
            };
            let ((so, io), (si, ii)) = (side(a, true), side(b, false));
            let time_of = |f: f64| {
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..60 {
                    let mid = (lo + hi) / 2.0;
                    if ease_progress(so, io, si, ii, mid) < f { lo = mid } else { hi = mid }
                }
                (lo + hi) / 2.0
            };
            for (o, i) in (a + 1..b).enumerate() {
                let f = if total > 1e-9 { time_of(acc[o + 1] / total) } else { (o + 1) as f64 / (b - a) as f64 };
                let span = i128::from(t1.0) - i128::from(t0.0);
                let tick = i128::from(t0.0) + (span as f64 * f).round() as i128;
                let nt = Tick(tick.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64);
                if nt != keys[i].time {
                    keys[i].time = nt;
                    changed = true;
                }
                // Roving keys pass speed straight through.
                keys[i].in_interp = Interp::Linear;
                keys[i].out_interp = Interp::Linear;
            }
        }
        a = b;
    }
    changed
}

/// Reverse a run of keys in time within `[first, last]` (Time-Reverse Keyframes): key `i` moves
/// to `first + last - t` and in/out sides swap. Temporal speeds change sign (a value rising out
/// of a key now falls into it), except spatial path speeds, which are magnitudes along the path.
/// Verified against the reference motion graphics app 22.6 (engine `ae_kfops_oracle`, reverse-*).
pub fn time_reverse(keys: &mut [Keyframe], spatial: bool) {
    let (Some(first), Some(last)) = (keys.first().map(|k| k.time), keys.last().map(|k| k.time)) else { return };
    for k in keys.iter_mut() {
        let tick = i128::from(first.0) + i128::from(last.0) - i128::from(k.time.0);
        k.time = Tick(tick.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64);
        std::mem::swap(&mut k.in_interp, &mut k.out_interp);
        std::mem::swap(&mut k.in_ease, &mut k.out_ease);
        std::mem::swap(&mut k.spatial_in, &mut k.spatial_out);
        if !(spatial && matches!(k.value, Value::Vec2(_) | Value::Vec3(_))) {
            k.in_ease.iter_mut().chain(k.out_ease.iter_mut()).for_each(|e| e.speed = -e.speed);
        }
    }
    keys.reverse();
}

/// Evaluate a keyframed property at `t`. `spatial` selects motion-path semantics for 2D/3D values.
pub fn evaluate(keys: &[Keyframe], t: Tick, spatial: bool) -> Option<Value> {
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.time {
        return Some(first.value.clone());
    }
    let last = keys.last()?;
    if t >= last.time {
        return Some(last.value.clone());
    }
    let i = keys.partition_point(|k| k.time <= t) - 1;
    Some(segment_value(keys, i, t, spatial))
}

/// Value inside segment `i` → `i+1` at time `t`.
pub fn segment_value(keys: &[Keyframe], i: usize, t: Tick, spatial: bool) -> Value {
    let a = &keys[i];
    let b = &keys[i + 1];
    if a.out_interp == Interp::Hold || !a.value.interpolates() {
        return a.value.clone();
    }
    let (t0, t1) = (secs(a.time), secs(b.time));
    let dur = (t1 - t0).max(1e-12);
    let x = ((secs(t) - t0) / dur).clamp(0.0, 1.0);
    let lin_out = a.out_interp == Interp::Linear;
    // A Hold in-side only matters for the segment it ends, which the out side above decides:
    // it shapes the incoming segment like a linear side, as in the Graph Editor and Lottie export.
    let lin_in = b.in_interp != Interp::Bezier;
    let is_spatial = spatial && matches!(a.value, Value::Vec2(_) | Value::Vec3(_));
    if is_spatial {
        let p0 = v3(&a.value);
        let p3 = v3(&b.value);
        let (_, out_t) = spatial_tangents(keys, i);
        let (in_t, _) = spatial_tangents(keys, i + 1);
        let seg = SpatialSeg::new([p0, [p0[0] + out_t[0], p0[1] + out_t[1], p0[2] + out_t[2]], [p3[0] + in_t[0], p3[1] + in_t[1], p3[2] + in_t[2]], p3]);
        let len = seg.length();
        let f = if lin_out && lin_in || len <= 1e-12 {
            x
        } else {
            let eo = if lin_out { Ease { speed: len / dur, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i, 0, true, true) };
            let ei = if lin_in { Ease { speed: len / dur, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i + 1, 0, true, false) };
            ease_progress(eo.speed * dur / len, eo.influence, ei.speed * dur / len, ei.influence, x)
        };
        let p = seg.at_length(f * len);
        return a.value.with_components(&p);
    }
    if lin_out && lin_in {
        return a.value.lerp(&b.value, x);
    }
    let ca = a.value.components();
    let cb = b.value.components();
    if ca.is_empty() || ca.len() != cb.len() {
        // Paths, gradients: ease on dimension 0 as overall progress.
        let eo = if lin_out { Ease { speed: 1.0 / dur, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i, 0, false, true) };
        let ei = if lin_in { Ease { speed: 1.0 / dur, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i + 1, 0, false, false) };
        let f = ease_progress(eo.speed * dur, eo.influence, ei.speed * dur, ei.influence, x);
        return a.value.lerp(&b.value, f);
    }
    let mut out = Vec::with_capacity(ca.len());
    for d in 0..ca.len() {
        let dv = cb[d] - ca[d];
        let eo = if lin_out { Ease { speed: dv / dur, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i, d, false, true) };
        let ei = if lin_in { Ease { speed: dv / dur, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i + 1, d, false, false) };
        // Bezier in (time, value) space directly: P1 = (i0, v0 + s0*i0*dur), P2 = (1-i1, v1 - s1*i1*dur).
        // The reference motion graphics app keeps overlapping influences (sum > 100 %) as they are; the curve stays monotonic in
        // time because both control points lie inside the segment (the reference motion graphics app oracle).
        let (i0, i1) = (eo.influence.clamp(0.0, 1.0), ei.influence.clamp(0.0, 1.0));
        let u = solve_u(0.0, i0, 1.0 - i1, 1.0, x);
        let v = bez(ca[d], ca[d] + eo.speed * i0 * dur, cb[d] - ei.speed * i1 * dur, cb[d], u);
        out.push(v);
    }
    a.value.with_components(&out)
}

/// One-sided velocity within a specific native segment, in units per layer second.
/// Scalar/vector temporal curves use the derivative of the same cubic as `segment_value`.
/// Spatial curves use a bounded difference of the actual arc-table evaluator, never a
/// sample from the next segment. A Hold interval has zero velocity; its jump is undefined.
pub fn segment_velocity(keys: &[Keyframe], i: usize, t: Tick, spatial: bool) -> Vec<f64> {
    let (Some(a), Some(b)) = (keys.get(i), keys.get(i.saturating_add(1))) else { return vec![] };
    let ca = a.value.components();
    let cb = b.value.components();
    if ca.is_empty() || ca.len() != cb.len() || b.time <= a.time {
        return vec![];
    }
    if a.out_interp == Interp::Hold || !a.value.interpolates() {
        return vec![0.0; ca.len()];
    }
    let span = i128::from(b.time.0) - i128::from(a.time.0);
    let dur = span as f64 / TICKS_PER_SECOND as f64;
    let x = ((i128::from(t.0) - i128::from(a.time.0)) as f64 / span as f64).clamp(0.0, 1.0);
    if spatial && matches!(a.value, Value::Vec2(_) | Value::Vec3(_)) {
        // Remain inside this segment even at a key or on a sub-millisecond interval.
        let h = (span / 100_000).max(1).min(i128::from(TICKS_PER_SECOND / 100_000));
        let at = i128::from(t.0).clamp(i128::from(a.time.0), i128::from(b.time.0));
        let lo = (at - h).max(i128::from(a.time.0));
        let hi = (at + h).min(i128::from(b.time.0));
        if hi <= lo {
            return vec![0.0; ca.len()];
        }
        let va = segment_value(keys, i, Tick(lo as i64), spatial).components();
        let vb = segment_value(keys, i, Tick(hi as i64), spatial).components();
        let dt = (hi - lo) as f64 / TICKS_PER_SECOND as f64;
        return va.iter().zip(vb).map(|(a, b)| (b - a) / dt).collect();
    }
    let lin_out = a.out_interp == Interp::Linear;
    let lin_in = b.in_interp != Interp::Bezier;
    ca.iter()
        .zip(&cb)
        .enumerate()
        .map(|(d, (v0, v1))| {
            let slope = (v1 - v0) / dur;
            if lin_out && lin_in {
                return slope;
            }
            let eo = if lin_out { Ease { speed: slope, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i, d, false, true) };
            let ei = if lin_in { Ease { speed: slope, influence: LINEAR_SIDE_INFLUENCE } } else { effective_ease(keys, i + 1, d, false, false) };
            // Overlapping influences stay as they are, matching segment_value (the reference motion graphics app oracle).
            let (i0, i1) = (eo.influence.clamp(0.0, 1.0), ei.influence.clamp(0.0, 1.0));
            // With zero temporal influence the first nonzero derivative order defines
            // the endpoint limit. Evaluate just inside rather than inventing a slope.
            let x = if x == 0.0 && i0 == 0.0 {
                1e-10
            } else if x == 1.0 && i1 == 0.0 {
                1.0 - 1e-10
            } else {
                x
            };
            let u = solve_u(0.0, i0, 1.0 - i1, 1.0, x);
            let derivative = |p0: f64, p1: f64, p2: f64, p3: f64| 3.0 * ((1.0 - u).powi(2) * (p1 - p0) + 2.0 * (1.0 - u) * u * (p2 - p1) + u * u * (p3 - p2));
            let dx = derivative(0.0, i0, 1.0 - i1, 1.0);
            if dx <= 0.0 {
                return 0.0;
            }
            derivative(*v0, v0 + eo.speed * i0 * dur, v1 - ei.speed * i1 * dur, *v1) / dx / dur
        })
        .collect()
}

/// Velocity at `t` in layer seconds. Interior keys choose the outgoing side;
/// endpoints choose the inward limit. Use `segment_velocity` for explicit sides.
/// The discontinuity at a changed-value Hold endpoint has no derivative (`[]`).
pub fn velocity(keys: &[Keyframe], t: Tick, spatial: bool) -> Vec<f64> {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else { return vec![] };
    if keys.len() < 2 || t < first.time || t > last.time {
        return vec![0.0; first.value.components().len()];
    }
    let next = keys.partition_point(|key| key.time <= t);
    if next >= 2 {
        let a = &keys[next - 2];
        let b = &keys[next - 1];
        if t == b.time && a.out_interp == Interp::Hold && a.value != b.value {
            return vec![];
        }
    }
    segment_velocity(keys, next.saturating_sub(1).min(keys.len() - 2), t, spatial)
}

/// Speed (magnitude of velocity).
pub fn speed(keys: &[Keyframe], t: Tick, spatial: bool) -> f64 {
    velocity(keys, t, spatial).iter().map(|v| v * v).sum::<f64>().sqrt()
}

/// Insert or replace (same time) a key; keeps keys sorted. Returns its index.
pub fn set_key(keys: &mut Vec<Keyframe>, key: Keyframe) -> usize {
    match keys.binary_search_by(|k| k.time.cmp(&key.time)) {
        Ok(i) => {
            let mut k = key;
            // Keep the existing interpolation when only the value changes.
            let old = &keys[i];
            k.in_interp = old.in_interp;
            k.out_interp = old.out_interp;
            k.in_ease = old.in_ease.clone();
            k.out_ease = old.out_ease.clone();
            k.auto_bezier = old.auto_bezier;
            k.continuous = old.continuous;
            k.spatial_in = old.spatial_in;
            k.spatial_out = old.spatial_out;
            k.spatial_auto = old.spatial_auto;
            k.spatial_continuous = old.spatial_continuous;
            k.roving = old.roving;
            k.label = old.label;
            keys[i] = k;
            i
        }
        Err(i) => {
            keys.insert(i, key);
            i
        }
    }
}

/// Index of the key exactly at `t`.
pub fn key_at(keys: &[Keyframe], t: Tick) -> Option<usize> {
    keys.binary_search_by(|k| k.time.cmp(&t)).ok()
}

/// Apply Easy Ease (in, out or both) to key `i`.
pub fn easy_ease(k: &mut Keyframe, ease_in: bool, ease_out: bool) {
    let n = k.value.dims().max(1);
    if ease_in {
        k.in_interp = Interp::Bezier;
        k.in_ease = vec![Ease::EASY; n];
    }
    if ease_out {
        k.out_interp = Interp::Bezier;
        k.out_ease = vec![Ease::EASY; n];
    }
    // The reference motion graphics app 22.6: easing one side breaks continuity; easing both keeps the flag (both speeds are 0).
    if ease_in != ease_out {
        k.continuous = false;
    }
    k.auto_bezier = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f64) -> Tick {
        Tick::from_seconds_f64(x)
    }

    /// M13.15: agents set gradients as plain JSON, not only the tagged form `get` returns.
    #[test]
    fn gradients_coerce_from_plain_json() {
        let g = Value::Gradient(Gradient::default());
        let plain = serde_json::json!({"colors": [[0, [0, 0.5, 1, 1]], [1, "#ffff00"]], "opacities": [[0, 1], [1, 0.5]]});
        let Some(Value::Gradient(a)) = g.coerce_json(&plain) else { panic!("object form") };
        assert_eq!(a.colors, vec![(0.0, [0.0, 0.5, 1.0, 1.0]), (1.0, [1.0, 1.0, 0.0, 1.0])]);
        assert_eq!(a.opacities, vec![(0.0, 1.0), (1.0, 0.5)]);
        let Some(Value::Gradient(b)) = g.coerce_json(&serde_json::json!(["#ff0000", "#00ff00", "#0000ff"])) else { panic!("list form") };
        assert_eq!(b.colors.iter().map(|c| c.0).collect::<Vec<_>>(), vec![0.0, 0.5, 1.0]);
        assert_eq!(b.opacities.len(), 3);
        // The tagged form (what prop.get returns) still round-trips.
        assert_eq!(g.coerce_json(&g.to_json()), Some(g.clone()));
        assert_eq!(g.coerce_json(&serde_json::json!(5)), None);
    }

    #[test]
    fn linear_and_hold() {
        let keys = vec![Keyframe::new(s(0.0), Value::Scalar(0.0)), Keyframe::new(s(2.0), Value::Scalar(100.0))];
        assert_eq!(evaluate(&keys, s(1.0), false), Some(Value::Scalar(50.0)));
        assert_eq!(evaluate(&keys, s(-1.0), false), Some(Value::Scalar(0.0)));
        assert_eq!(evaluate(&keys, s(3.0), false), Some(Value::Scalar(100.0)));
        let held = vec![Keyframe::new(s(0.0), Value::Scalar(0.0)).hold(), Keyframe::new(s(2.0), Value::Scalar(100.0))];
        assert_eq!(evaluate(&held, s(1.999), false), Some(Value::Scalar(0.0)));
    }

    #[test]
    fn hold_key_keeps_its_incoming_segment_linear() {
        // Hold on the second key (in and out, as KeyframeInterpolationType.HOLD sets it) holds
        // what comes after it, not the linear motion into it.
        let keys = vec![Keyframe::new(s(0.0), Value::Scalar(0.0)), Keyframe::new(s(2.0), Value::Scalar(100.0)).hold()];
        assert_eq!(evaluate(&keys, s(0.5), false), Some(Value::Scalar(25.0)));
        let keys = vec![Keyframe::new(s(0.0), Value::Vec2([0.0, 0.0])), Keyframe::new(s(2.0), Value::Vec2([100.0, 0.0])).hold()];
        let p = evaluate(&keys, s(0.5), true).unwrap().as_vec2();
        assert!((p[0] - 25.0).abs() < 0.01, "{p:?}");
    }

    #[test]
    fn easy_ease_is_symmetric_and_slow_at_ends() {
        let keys = vec![Keyframe::new(s(0.0), Value::Scalar(0.0)).eased(), Keyframe::new(s(1.0), Value::Scalar(100.0)).eased()];
        let mid = evaluate(&keys, s(0.5), false).unwrap().as_f64();
        assert!((mid - 50.0).abs() < 1e-6, "{mid}");
        let early = evaluate(&keys, s(0.1), false).unwrap().as_f64();
        assert!(early < 10.0 && early > 0.0, "{early}");
        let v0 = velocity(&keys, s(0.01), false)[0];
        let vm = velocity(&keys, s(0.5), false)[0];
        assert!(v0 < vm);
    }

    #[test]
    fn bezier_with_linear_speed_matches_linear() {
        let mut a = Keyframe::new(s(0.0), Value::Scalar(0.0));
        let mut b = Keyframe::new(s(2.0), Value::Scalar(100.0));
        a.out_interp = Interp::Bezier;
        b.in_interp = Interp::Bezier;
        a.out_ease = vec![Ease { speed: 50.0, influence: 1.0 / 3.0 }];
        b.in_ease = vec![Ease { speed: 50.0, influence: 1.0 / 3.0 }];
        let keys = vec![a, b];
        for i in 0..=20 {
            let t = i as f64 * 0.1;
            let v = evaluate(&keys, s(t), false).unwrap().as_f64();
            assert!((v - 50.0 * t).abs() < 1e-6, "{t} {v}");
        }
    }

    #[test]
    fn overlapping_influence_velocity_matches_values() {
        // Influences summing past 100 % are kept raw (as in the reference motion graphics app); the speed graph must agree.
        let mut a = Keyframe::new(s(0.0), Value::Scalar(0.0));
        a.out_interp = Interp::Bezier;
        a.out_ease = vec![Ease { speed: 120.0, influence: 0.5 }];
        let mut b = Keyframe::new(s(1.5), Value::Scalar(-80.0));
        b.in_interp = Interp::Bezier;
        b.in_ease = vec![Ease { speed: 0.0, influence: 0.6 }];
        let keys = [a, b];
        for t in [0.2, 0.7, 1.1] {
            let h = 1e-6;
            let num = (evaluate(&keys, s(t + h), false).unwrap().as_f64() - evaluate(&keys, s(t - h), false).unwrap().as_f64()) / (2.0 * h);
            let v = velocity(&keys, s(t), false)[0];
            assert!((v - num).abs() < 1e-3 * num.abs().max(1.0), "t={t}: velocity {v} vs numeric {num}");
        }
    }

    #[test]
    fn spatial_linear_constant_speed() {
        let keys = vec![Keyframe::new(s(0.0), Value::Vec2([0.0, 0.0])), Keyframe::new(s(1.0), Value::Vec2([300.0, 400.0]))];
        let p = evaluate(&keys, s(0.5), true).unwrap().as_vec2();
        assert!((p[0] - 150.0).abs() < 0.5 && (p[1] - 200.0).abs() < 0.5, "{p:?}");
    }

    #[test]
    fn spatial_auto_bezier_passes_through_keys() {
        let keys = vec![
            Keyframe::new(s(0.0), Value::Vec2([0.0, 0.0])),
            Keyframe::new(s(1.0), Value::Vec2([100.0, 100.0])),
            Keyframe::new(s(2.0), Value::Vec2([200.0, 0.0])),
        ];
        let p = evaluate(&keys, s(1.0), true).unwrap().as_vec2();
        assert_eq!(p, [100.0, 100.0]);
        // Curved: the midpoint of the first segment lies off the straight line.
        let m = evaluate(&keys, s(0.5), true).unwrap().as_vec2();
        assert!((m[0] - m[1]).abs() > 1.0, "{m:?}");
    }

    #[test]
    fn set_key_replaces_same_time() {
        let mut keys = vec![];
        set_key(&mut keys, Keyframe::new(s(1.0), Value::Scalar(1.0)).eased());
        set_key(&mut keys, Keyframe::new(s(0.0), Value::Scalar(0.0)));
        set_key(&mut keys, Keyframe::new(s(1.0), Value::Scalar(5.0)));
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[1].value, Value::Scalar(5.0));
        assert_eq!(keys[1].in_interp, Interp::Bezier);
    }

    #[test]
    fn colors_and_paths_interpolate() {
        let keys = vec![Keyframe::new(s(0.0), Value::Color([0.0, 0.0, 0.0, 1.0])), Keyframe::new(s(1.0), Value::Color([1.0, 0.5, 0.0, 1.0]))];
        assert_eq!(evaluate(&keys, s(0.5), false).unwrap().as_color(), [0.5, 0.25, 0.0, 1.0]);
        let a = ShapePath::rect([0.0, 0.0], 10.0, 10.0);
        let b = ShapePath::rect([0.0, 0.0], 20.0, 20.0);
        let keys = vec![Keyframe::new(s(0.0), Value::Path(a)), Keyframe::new(s(1.0), Value::Path(b))];
        let v = evaluate(&keys, s(0.5), false).unwrap();
        assert_eq!(v.as_path().unwrap().vertices[0], [-7.5, -7.5]);
    }

    #[test]
    fn roving_keys_get_constant_speed_times() {
        let mut keys = vec![
            Keyframe::new(s(0.0), Value::Vec2([0.0, 0.0])),
            Keyframe::new(s(0.2), Value::Vec2([300.0, 0.0])),
            Keyframe::new(s(2.0), Value::Vec2([400.0, 0.0])),
        ];
        for k in &mut keys {
            k.spatial_auto = false;
        }
        keys[1].roving = true;
        assert!(retime_roving(&mut keys, true));
        // 300 of 400 px → 75 % of the 2 s span.
        assert!((keys[1].time.seconds() - 1.5).abs() < 1e-6, "{}", keys[1].time.seconds());
        let v0 = speed(&keys, s(0.5), true);
        let v1 = speed(&keys, s(1.8), true);
        assert!((v0 - 200.0).abs() < 1.0 && (v1 - 200.0).abs() < 1.0, "{v0} {v1}");
        // First/last keys can't rove.
        keys[0].roving = true;
        retime_roving(&mut keys, true);
        assert!(!keys[0].roving);
    }

    #[test]
    fn side_ease_reports_linear_and_eased_sides() {
        let keys = vec![Keyframe::new(s(0.0), Value::Scalar(0.0)), Keyframe::new(s(2.0), Value::Scalar(100.0)).eased()];
        let out = side_ease(&keys, 0, 0, false, true).unwrap();
        assert!((out.speed - 50.0).abs() < 1e-9);
        let inn = side_ease(&keys, 1, 0, false, false).unwrap();
        assert_eq!(inn, Ease::EASY);
        assert!(side_ease(&keys, 0, 0, false, false).is_none());
    }

    #[test]
    fn time_reverse_mirrors_keys() {
        let mut keys =
            vec![Keyframe::new(s(1.0), Value::Scalar(0.0)).eased(), Keyframe::new(s(2.0), Value::Scalar(5.0)), Keyframe::new(s(4.0), Value::Scalar(10.0))];
        keys[0].out_interp = Interp::Hold;
        time_reverse(&mut keys, false);
        assert_eq!(keys.iter().map(|k| k.time.seconds().round() as i64).collect::<Vec<_>>(), vec![1, 3, 4]);
        assert_eq!(keys[0].value, Value::Scalar(10.0));
        assert_eq!(keys[2].in_interp, Interp::Hold);
    }

    #[test]
    fn extreme_tick_graph_edits_do_not_overflow() {
        let mut keys = vec![Keyframe::new(Tick(i64::MAX - 10), Value::Scalar(0.0)), Keyframe::new(Tick(i64::MAX), Value::Scalar(1.0))];
        time_reverse(&mut keys, false);
        assert_eq!(keys[0].time, Tick(i64::MAX - 10));
        assert_eq!(keys[0].value, Value::Scalar(1.0));
        assert!(velocity(&keys, Tick(i64::MAX), false).iter().all(|v| v.is_finite()));
        let mut middle = Keyframe::new(Tick::ZERO, Value::Vec3([1.0, 0.0, 0.0]));
        middle.roving = true;
        let mut path = vec![Keyframe::new(Tick(i64::MIN), Value::Vec3([0.0, 0.0, 0.0])), middle, Keyframe::new(Tick(i64::MAX), Value::Vec3([2.0, 0.0, 0.0]))];
        retime_roving(&mut path, true);
        assert!(path[1].time.0.abs() <= 1);
        assert!(velocity(&path, Tick(i64::MIN), true).iter().all(|v| v.is_finite()));
    }

    #[test]
    fn css_curves_match_the_css_formula() {
        // CSS cubic-bezier evaluated directly: solve x(u) = t, return y(u).
        let css = |[x1, y1, x2, y2]: [f64; 4], t: f64| bez(0.0, y1, y2, 1.0, solve_u(0.0, x1, x2, 1.0, t));
        for (name, spatial, a, b) in [
            ("ease", false, Value::Scalar(0.0), Value::Scalar(10.0)),
            ("cubic-bezier(.2,.8,.2,1)", false, Value::Vec2([0.0, 5.0]), Value::Vec2([40.0, -15.0])),
            ("cubic-bezier(.34, 1.56, .64, 1)", false, Value::Scalar(100.0), Value::Scalar(0.0)),
            ("cubic-bezier(.34,1.56,.64,1)", true, Value::Vec2([0.0, 0.0]), Value::Vec2([30.0, 40.0])),
            ("EASE-IN-OUT", true, Value::Vec2([10.0, 0.0]), Value::Vec2([10.0, 50.0])),
        ] {
            let c = css_curve(name).unwrap();
            let mut keys = vec![Keyframe::new(s(1.0), a.clone()), Keyframe::new(s(3.0), b.clone())];
            keys.iter_mut().for_each(|k| k.spatial_auto = false);
            css_ease(&mut keys, 0, c, spatial);
            for t in [0.1, 0.25, 0.5, 0.7, 0.9] {
                let got = evaluate(&keys, s(1.0 + 2.0 * t), spatial).unwrap().components();
                let f = css(c, t);
                let want: Vec<f64> = a.components().iter().zip(b.components()).map(|(a, b)| a + (b - a) * f).collect();
                for (g, w) in got.iter().zip(&want) {
                    assert!((g - w).abs() < 1e-3, "{name} t={t}: {got:?} vs {want:?}");
                }
            }
        }
        assert!(css_curve("cubic-bezier(1.2,0,1,1)").is_none() && css_curve("cubic-bezier(.1,.2,.3)").is_none() && css_curve("bounce").is_none());
    }

    proptest::proptest! {
        #[test]
        fn eased_values_stay_in_range(t in 0.0f64..1.0, i0 in 0.01f64..1.0, i1 in 0.01f64..1.0) {
            let mut a = Keyframe::new(s(0.0), Value::Scalar(0.0)).eased();
            let mut b = Keyframe::new(s(1.0), Value::Scalar(10.0)).eased();
            a.out_ease = vec![Ease { speed: 0.0, influence: i0 }];
            b.in_ease = vec![Ease { speed: 0.0, influence: i1 }];
            let v = evaluate(&[a, b], s(t), false).unwrap().as_f64();
            proptest::prop_assert!((-1e-9..=10.0 + 1e-9).contains(&v));
        }
    }
}

#[cfg(test)]
mod derivative_regressions {
    use super::*;
    fn scalar(t: f64, v: f64) -> Keyframe {
        Keyframe::new(Tick::from_seconds_f64(t), Value::Scalar(v))
    }
    #[test]
    fn signed_linear_and_one_sided_unequal_segments() {
        let keys = vec![scalar(0.0, 10.0), scalar(1.0, 0.0), scalar(4.0, 30.0)];
        assert_eq!(segment_velocity(&keys, 0, keys[1].time, false), vec![-10.0]);
        assert_eq!(segment_velocity(&keys, 1, keys[1].time, false), vec![10.0]);
        assert_eq!(velocity(&keys, keys[0].time, false), vec![-10.0]);
        assert_eq!(velocity(&keys, keys[2].time, false), vec![10.0]);
    }
    #[test]
    fn hold_has_no_smear_or_fake_endpoint_spike() {
        let mut keys = vec![scalar(0.0, 0.0), scalar(1.0, 100.0), scalar(2.0, 200.0)];
        keys[0].out_interp = Interp::Hold;
        assert_eq!(velocity(&keys, Tick(keys[1].time.0 - 1), false), vec![0.0]);
        assert!(velocity(&keys, keys[1].time, false).is_empty());
        assert_eq!(segment_velocity(&keys, 0, keys[1].time, false), vec![0.0]);
        assert_eq!(segment_velocity(&keys, 1, keys[1].time, false), vec![100.0]);
    }
    #[test]
    fn cubic_derivative_matches_render_evaluator_and_extrema() {
        let mut keys = vec![scalar(0.0, 0.0), scalar(3.0, 0.0)];
        keys[0].out_interp = Interp::Bezier;
        keys[1].in_interp = Interp::Bezier;
        keys[0].out_ease = vec![Ease { speed: 100.0, influence: 0.2 }];
        keys[1].in_ease = vec![Ease { speed: -100.0, influence: 0.7 }];
        for t in [0.1, 0.3, 0.9, 1.5, 2.1, 2.9] {
            let at = Tick::from_seconds_f64(t);
            let h = Tick::from_seconds_f64(0.00001);
            let va = evaluate(&keys, at - h, false).unwrap().components()[0];
            let vb = evaluate(&keys, at + h, false).unwrap().components()[0];
            let derivative = segment_velocity(&keys, 0, at, false)[0];
            assert!((derivative - (vb - va) / (2.0 * h.seconds())).abs() < 0.03, "{t}: {derivative}");
        }
    }
    #[test]
    fn auto_slope_recomputes_with_neighbors_but_manual_bezier_does_not() {
        let mut keys = vec![scalar(0.0, 0.0), scalar(1.0, 20.0), scalar(4.0, 80.0)];
        keys[1].auto_bezier = true;
        keys[1].in_interp = Interp::Bezier;
        keys[1].out_interp = Interp::Bezier;
        assert_eq!(side_ease(&keys, 1, 0, false, true).unwrap().speed, 20.0);
        keys[2].value = Value::Scalar(160.0);
        assert_eq!(side_ease(&keys, 1, 0, false, true).unwrap().speed, 40.0);
        assert_eq!(side_ease(&keys, 1, 0, false, false).unwrap().speed, 40.0);
        keys[1].auto_bezier = false;
        keys[1].in_ease = vec![Ease { speed: -5.0, influence: 0.2 }];
        keys[1].out_ease = vec![Ease { speed: 15.0, influence: 0.7 }];
        keys[2].value = Value::Scalar(300.0);
        assert_eq!(side_ease(&keys, 1, 0, false, false).unwrap().speed, -5.0);
        assert_eq!(side_ease(&keys, 1, 0, false, true).unwrap().speed, 15.0);
    }
}
