//! Keyframed parameters.
//!
//! A parameter is a static value or a list of keyframes (clip-relative ticks). Interpolation per
//! keyframe governs the segment leaving it: Linear, Hold, Bezier (with influence/speed handles),
//! Auto Bezier, Continuous Bezier, Ease In/Out (Bezier presets) — the reference editor's temporal set.

use assembly_geom::Vec2;
use assembly_time::Tick;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ParamValue {
    Float(f64),
    Vec2(Vec2),
    Color([f32; 4]),
    Bool(bool),
    Choice(u32),
    Text(String),
    /// Curve control points (x, y) in 0..1, sorted by x (colour grade curves).
    Curve(Vec<[f32; 2]>),
    /// A mask path (Bézier vertices in clip pixels); interpolates vertex-wise.
    Path(crate::mask::MaskPath),
}

impl ParamValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ParamValue::Float(v) => Some(*v),
            ParamValue::Choice(c) => Some(*c as f64),
            ParamValue::Bool(b) => Some(*b as u8 as f64),
            _ => None,
        }
    }
    pub fn as_vec2(&self) -> Option<Vec2> {
        match self {
            ParamValue::Vec2(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_color(&self) -> Option<[f32; 4]> {
        match self {
            ParamValue::Color(c) => Some(*c),
            _ => None,
        }
    }
    pub fn as_curve(&self) -> Option<&[[f32; 2]]> {
        match self {
            ParamValue::Curve(c) => Some(c),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ParamValue::Bool(b) => Some(*b),
            _ => None,
        }
    }
    /// Whether values of this kind can be interpolated (others hold).
    pub fn interpolates(&self) -> bool {
        matches!(self, ParamValue::Float(_) | ParamValue::Vec2(_) | ParamValue::Color(_) | ParamValue::Path(_) | ParamValue::Curve(_))
    }
    pub fn as_path(&self) -> Option<&crate::mask::MaskPath> {
        match self {
            ParamValue::Path(p) => Some(p),
            _ => None,
        }
    }
    fn components(&self) -> Vec<f64> {
        match self {
            ParamValue::Float(v) => vec![*v],
            ParamValue::Vec2(v) => vec![v.x, v.y],
            ParamValue::Color(c) => c.iter().map(|&x| x as f64).collect(),
            ParamValue::Path(p) => p.components(),
            _ => vec![],
        }
    }
    fn from_components(template: &ParamValue, c: &[f64]) -> ParamValue {
        match template {
            ParamValue::Float(_) => ParamValue::Float(c[0]),
            ParamValue::Vec2(_) => ParamValue::Vec2(Vec2::new(c[0], c[1])),
            ParamValue::Color(_) => ParamValue::Color([c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32]),
            ParamValue::Path(p) => ParamValue::Path(p.with_components(c)),
            other => other.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Interpolation {
    #[default]
    Linear,
    Hold,
    Bezier,
    AutoBezier,
    ContinuousBezier,
    EaseIn,
    EaseOut,
}

impl Interpolation {
    pub const ALL: [Interpolation; 7] = [
        Interpolation::Linear,
        Interpolation::Bezier,
        Interpolation::AutoBezier,
        Interpolation::ContinuousBezier,
        Interpolation::Hold,
        Interpolation::EaseIn,
        Interpolation::EaseOut,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Interpolation::Linear => "Linear",
            Interpolation::Hold => "Hold",
            Interpolation::Bezier => "Bezier",
            Interpolation::AutoBezier => "Auto Bezier",
            Interpolation::ContinuousBezier => "Continuous Bezier",
            Interpolation::EaseIn => "Ease In",
            Interpolation::EaseOut => "Ease Out",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Keyframe {
    /// Time relative to the start of the track item (clip time).
    pub time: Tick,
    pub value: ParamValue,
    /// Interpolation of the segment leaving this keyframe.
    pub interp: Interpolation,
    /// Temporal ease: influence (0..1) of the outgoing/incoming handles.
    #[serde(default = "default_influence")]
    pub out_influence: f64,
    #[serde(default = "default_influence")]
    pub in_influence: f64,
    /// FX-058 spatial interpolation of a point (Vec2) value at this keyframe: Linear (a corner on
    /// the motion path), Bezier (independent handles), Continuous Bezier (collinear handles) or
    /// Auto Bezier (handles from the neighbours). Linear = the path before spatial keys existed.
    #[serde(default, skip_serializing_if = "is_linear")]
    pub spatial: Interpolation,
    /// Spatial handles (Bezier / Continuous Bezier) as offsets from the value: towards the
    /// previous keyframe (`tan_in`) and the next one (`tan_out`).
    #[serde(default, skip_serializing_if = "is_zero2")]
    pub tan_in: [f64; 2],
    #[serde(default, skip_serializing_if = "is_zero2")]
    pub tan_out: [f64; 2],
}

fn default_influence() -> f64 {
    1.0 / 3.0
}
fn is_linear(i: &Interpolation) -> bool {
    *i == Interpolation::Linear
}
fn is_zero2(v: &[f64; 2]) -> bool {
    *v == [0.0, 0.0]
}

impl Keyframe {
    pub fn new(time: Tick, value: ParamValue) -> Self {
        Self {
            time,
            value,
            interp: Interpolation::Linear,
            out_influence: default_influence(),
            in_influence: default_influence(),
            spatial: Interpolation::Linear,
            tan_in: [0.0, 0.0],
            tan_out: [0.0, 0.0],
        }
    }
}

/// FX-058: the spatial handles (in, out) of keyframe `i`, as offsets from its point value: zero for
/// Linear, the stored ones for (Continuous) Bezier, Catmull-Rom from the neighbours for Auto
/// Bezier (zero at the first / last keyframe).
pub fn spatial_handles(k: &[Keyframe], i: usize) -> ([f64; 2], [f64; 2]) {
    let Some(kf) = k.get(i) else { return ([0.0; 2], [0.0; 2]) };
    match kf.spatial {
        Interpolation::Bezier | Interpolation::ContinuousBezier => (kf.tan_in, kf.tan_out),
        Interpolation::AutoBezier => {
            let pt = |j: usize| k.get(j).and_then(|x| x.value.as_vec2());
            match (i.checked_sub(1).and_then(pt), pt(i + 1)) {
                (Some(a), Some(b)) => {
                    let t = [(b.x - a.x) / 6.0, (b.y - a.y) / 6.0];
                    ([-t[0], -t[1]], t)
                }
                _ => ([0.0; 2], [0.0; 2]),
            }
        }
        _ => ([0.0; 2], [0.0; 2]),
    }
}

/// The point at arc-length fraction `e` of the cubic p0 → p3 (motion along a curved path keeps
/// the speed the temporal interpolation gives it).
fn cubic_at_length(p: [Vec2; 4], e: f64) -> Vec2 {
    let at = |u: f64| {
        let v = 1.0 - u;
        let (a, b, c, d) = (v * v * v, 3.0 * v * v * u, 3.0 * v * u * u, u * u * u);
        Vec2::new(a * p[0].x + b * p[1].x + c * p[2].x + d * p[3].x, a * p[0].y + b * p[1].y + c * p[2].y + d * p[3].y)
    };
    // ponytail: 64 chords; finer if long, tight paths ever drift visibly
    const N: usize = 64;
    let mut len = [0.0f64; N + 1];
    let mut prev = p[0];
    for (j, l) in len.iter_mut().enumerate().skip(1) {
        let q = at(j as f64 / N as f64);
        *l = (q.x - prev.x).hypot(q.y - prev.y);
        prev = q;
    }
    for j in 1..=N {
        len[j] += len[j - 1];
    }
    let target = e.clamp(0.0, 1.0) * len[N];
    if len[N] <= 0.0 {
        return at(e.clamp(0.0, 1.0));
    }
    let j = len.partition_point(|l| *l < target).clamp(1, N);
    let seg = (len[j] - len[j - 1]).max(1e-12);
    at((j as f64 - 1.0 + (target - len[j - 1]) / seg) / N as f64)
}

/// A (possibly animated) parameter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Param {
    pub value: ParamValue,
    /// Sorted by time. Empty = static.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
}

impl Param {
    pub fn new(value: ParamValue) -> Self {
        Self { value, keyframes: Vec::new() }
    }
    pub fn is_animated(&self) -> bool {
        !self.keyframes.is_empty()
    }
    /// Apply `f` to the static value and every keyframe value.
    pub fn map_values(&mut self, f: impl Fn(ParamValue) -> ParamValue) {
        self.value = f(std::mem::replace(&mut self.value, ParamValue::Float(0.0)));
        for k in &mut self.keyframes {
            k.value = f(std::mem::replace(&mut k.value, ParamValue::Float(0.0)));
        }
    }

    /// Set a value at `t`: updates the static value, or adds/replaces a keyframe when animated.
    pub fn set_at(&mut self, t: Tick, value: ParamValue) {
        if self.keyframes.is_empty() {
            self.value = value;
            return;
        }
        match self.keyframes.binary_search_by_key(&t, |k| k.time) {
            Ok(i) => self.keyframes[i].value = value,
            Err(i) => {
                let interp = self.keyframes.get(i.saturating_sub(1)).map(|k| k.interp).unwrap_or_default();
                let mut k = Keyframe::new(t, value);
                k.interp = interp;
                self.keyframes.insert(i, k);
            }
        }
    }

    /// Toggle animation (the stopwatch): on → one keyframe at `t` with the current value; off → keep value at `t`.
    pub fn toggle_animation(&mut self, t: Tick) {
        if self.keyframes.is_empty() {
            self.keyframes.push(Keyframe::new(t, self.value.clone()));
        } else {
            self.value = self.value_at(t);
            self.keyframes.clear();
        }
    }

    pub fn add_keyframe(&mut self, t: Tick) {
        let v = self.value_at(t);
        if self.keyframes.is_empty() {
            self.value = v.clone();
        }
        self.set_at_force(t, v);
    }

    /// Add or replace a keyframe at `t` (the parameter becomes animated).
    pub fn put_keyframe(&mut self, t: Tick, value: ParamValue) {
        self.set_at_force(t, value);
    }

    fn set_at_force(&mut self, t: Tick, value: ParamValue) {
        match self.keyframes.binary_search_by_key(&t, |k| k.time) {
            Ok(i) => self.keyframes[i].value = value,
            Err(i) => self.keyframes.insert(i, Keyframe::new(t, value)),
        }
    }

    /// Move the keyframes at `times` by `dt` and add `dv` to their (float) values, clamped to
    /// `lo..=hi` and (when moved in time) to `t_min..=t_max`: the timeline's keyframe drag and rubber-band segment
    /// drag. A moved keyframe replaces an unmoved one landing on the same time.
    pub fn shift_keyframes(&mut self, times: &[Tick], dt: Tick, dv: f64, (lo, hi): (f64, f64), (t_min, t_max): (Tick, Tick)) {
        let (moved, mut kept): (Vec<Keyframe>, Vec<Keyframe>) = std::mem::take(&mut self.keyframes).into_iter().partition(|k| times.contains(&k.time));
        for mut k in moved {
            if dt != Tick::ZERO {
                k.time = Tick(k.time.0.saturating_add(dt.0)).max(t_min).min(t_max.max(t_min));
            }
            if let ParamValue::Float(v) = k.value {
                k.value = ParamValue::Float((v + dv).max(lo).min(hi.max(lo)));
            }
            kept.retain(|x| x.time != k.time);
            let at = kept.partition_point(|x| x.time < k.time);
            kept.insert(at, k);
        }
        self.keyframes = kept;
    }

    pub fn remove_keyframe_at(&mut self, t: Tick) -> bool {
        if let Ok(i) = self.keyframes.binary_search_by_key(&t, |k| k.time) {
            let removed = self.keyframes.remove(i);
            if self.keyframes.is_empty() {
                self.value = removed.value;
            }
            true
        } else {
            false
        }
    }

    /// Evaluate at clip time `t`.
    pub fn value_at(&self, t: Tick) -> ParamValue {
        let k = &self.keyframes;
        if k.is_empty() {
            return self.value.clone();
        }
        if t <= k[0].time {
            return k[0].value.clone();
        }
        let last = &k[k.len() - 1];
        if t >= last.time {
            return last.value.clone();
        }
        let i = match k.binary_search_by_key(&t, |kf| kf.time) {
            Ok(i) => return k[i].value.clone(),
            Err(i) => i - 1,
        };
        let (a, b) = (&k[i], &k[i + 1]);
        if a.interp == Interpolation::Hold || !a.value.interpolates() {
            return a.value.clone();
        }
        let span = (b.time - a.time).0 as f64;
        let u = (t - a.time).0 as f64 / span;
        let e = ease(a, b, u);
        // FX-058: a curved spatial segment between two points
        if let (ParamValue::Vec2(pa), ParamValue::Vec2(pb)) = (&a.value, &b.value)
            && (a.spatial != Interpolation::Linear || b.spatial != Interpolation::Linear)
        {
            let (o, n) = (spatial_handles(k, i).1, spatial_handles(k, i + 1).0);
            let p = [*pa, Vec2::new(pa.x + o[0], pa.y + o[1]), Vec2::new(pb.x + n[0], pb.y + n[1]), *pb];
            if p.iter().all(|v| v.x.is_finite() && v.y.is_finite()) {
                return ParamValue::Vec2(cubic_at_length(p, e));
            }
        }
        // CLR-012: tone / hue curves blend point by point
        if let (ParamValue::Curve(ca), ParamValue::Curve(cb)) = (&a.value, &b.value) {
            return ParamValue::Curve(lerp_curves(ca, cb, e as f32));
        }
        let ca = a.value.components();
        let cb = b.value.components();
        if ca.len() != cb.len() {
            // e.g. mask paths with different vertex counts: hold
            return a.value.clone();
        }
        let c: Vec<f64> = ca.iter().zip(&cb).map(|(x, y)| x + (y - x) * e).collect();
        ParamValue::from_components(&a.value, &c)
    }

    pub fn f64_at(&self, t: Tick) -> f64 {
        self.value_at(t).as_f64().unwrap_or(0.0)
    }

    /// Allocation-free [`Param::f64_at`] for scalar parameters (Float / Choice / Bool), for
    /// per-sample evaluation in the audio mixer. Non-scalar values evaluate to 0.
    pub fn scalar_at(&self, t: Tick) -> f64 {
        let k = &self.keyframes;
        let s = |v: &ParamValue| v.as_f64().unwrap_or(0.0);
        if k.is_empty() {
            return s(&self.value);
        }
        if t <= k[0].time {
            return s(&k[0].value);
        }
        let last = &k[k.len() - 1];
        if t >= last.time {
            return s(&last.value);
        }
        let i = match k.binary_search_by_key(&t, |kf| kf.time) {
            Ok(i) => return s(&k[i].value),
            Err(i) => i - 1,
        };
        let (a, b) = (&k[i], &k[i + 1]);
        let (va, vb) = (s(&a.value), s(&b.value));
        if a.interp == Interpolation::Hold || !matches!(a.value, ParamValue::Float(_)) {
            return va;
        }
        let u = (t - a.time).0 as f64 / (b.time - a.time).0 as f64;
        va + (vb - va) * ease(a, b, u)
    }

    pub fn vec2_at(&self, t: Tick) -> Vec2 {
        self.value_at(t).as_vec2().unwrap_or_default()
    }

    /// Previous/next keyframe times for navigation.
    pub fn prev_keyframe(&self, t: Tick) -> Option<Tick> {
        self.keyframes.iter().rev().map(|k| k.time).find(|&k| k < t)
    }
    pub fn next_keyframe(&self, t: Tick) -> Option<Tick> {
        self.keyframes.iter().map(|k| k.time).find(|&k| k > t)
    }
}

/// Blend two curves (points in 0..1) at `u`: same point count → each point moves; otherwise
/// both are sampled at the union of their x positions first.
// ponytail: the resample is piecewise linear (the renderer draws a monotone spline through the
// points) and an empty list (a neutral hue curve) reads as y = 0.5; only in-between frames differ.
fn lerp_curves(a: &[[f32; 2]], b: &[[f32; 2]], u: f32) -> Vec<[f32; 2]> {
    let mix = |p: [f32; 2], q: [f32; 2]| [p[0] + (q[0] - p[0]) * u, p[1] + (q[1] - p[1]) * u];
    if a.len() == b.len() {
        return a.iter().zip(b).map(|(p, q)| mix(*p, *q)).collect();
    }
    // the curve editor appends new points at the end: sort before sampling
    let sorted = |c: &[[f32; 2]]| {
        let mut c = c.to_vec();
        c.sort_by(|p, q| p[0].total_cmp(&q[0]));
        c
    };
    let (a, b) = (sorted(a), sorted(b));
    let y_at = |c: &[[f32; 2]], x: f32| -> f32 {
        let (Some(first), Some(last)) = (c.first(), c.last()) else { return 0.5 };
        if x <= first[0] {
            return first[1];
        }
        if x >= last[0] {
            return last[1];
        }
        let i = c.partition_point(|p| p[0] <= x).clamp(1, c.len() - 1);
        let (p, q) = (c[i - 1], c[i]);
        p[1] + (q[1] - p[1]) * (x - p[0]) / (q[0] - p[0]).max(1e-6)
    };
    let mut xs: Vec<f32> = a.iter().chain(&b).map(|p| p[0]).collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup_by(|x, y| (*x - *y).abs() < 1e-6);
    xs.into_iter().map(|x| mix([x, y_at(&a, x)], [x, y_at(&b, x)])).collect()
}

/// Temporal easing for u∈[0,1] between two keyframes (1D cubic Bezier in time/value space).
fn ease(a: &Keyframe, b: &Keyframe, u: f64) -> f64 {
    let out_ease = matches!(a.interp, Interpolation::Bezier | Interpolation::AutoBezier | Interpolation::ContinuousBezier | Interpolation::EaseOut);
    let in_ease = matches!(b.interp, Interpolation::Bezier | Interpolation::AutoBezier | Interpolation::ContinuousBezier | Interpolation::EaseIn)
        || matches!(a.interp, Interpolation::Bezier | Interpolation::ContinuousBezier);
    if !out_ease && !in_ease {
        return u;
    }
    // Control points in normalized (time, value) space; flat handles = ease (velocity 0).
    let x1 = if out_ease { a.out_influence.clamp(0.01, 1.0) } else { 1.0 / 3.0 };
    let y1 = if out_ease { 0.0 } else { 1.0 / 3.0 };
    let x2 = if in_ease { 1.0 - b.in_influence.clamp(0.01, 1.0) } else { 2.0 / 3.0 };
    let y2 = if in_ease { 1.0 } else { 2.0 / 3.0 };
    cubic_bezier_y_for_x(x1, y1, x2, y2, u)
}

/// Solve a CSS-style cubic-bezier(x1,y1,x2,y2) for y at x (Newton + bisection).
pub fn cubic_bezier_y_for_x(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let bx = |s: f64| 3.0 * (1.0 - s) * (1.0 - s) * s * x1 + 3.0 * (1.0 - s) * s * s * x2 + s * s * s;
    let by = |s: f64| 3.0 * (1.0 - s) * (1.0 - s) * s * y1 + 3.0 * (1.0 - s) * s * s * y2 + s * s * s;
    let dbx = |s: f64| 3.0 * (1.0 - s) * (1.0 - s) * x1 + 6.0 * (1.0 - s) * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
    let mut s = x;
    for _ in 0..8 {
        let d = dbx(s);
        if d.abs() < 1e-9 {
            break;
        }
        let ns = s - (bx(s) - x) / d;
        if !(0.0..=1.0).contains(&ns) {
            break;
        }
        s = ns;
    }
    if (bx(s) - x).abs() > 1e-7 {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..60 {
            s = (lo + hi) / 2.0;
            if bx(s) < x { lo = s } else { hi = s }
        }
    }
    by(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_interpolate_between_keyframes() {
        // CLR-012: same point count → each point moves; different counts → resampled blend
        let sec = Tick::from_seconds_f64;
        let mut p = Param::new(ParamValue::Curve(vec![[0.0, 0.0], [1.0, 1.0]]));
        p.keyframes = vec![
            Keyframe::new(sec(0.0), ParamValue::Curve(vec![[0.0, 0.0], [1.0, 1.0]])),
            Keyframe::new(sec(1.0), ParamValue::Curve(vec![[0.0, 0.2], [1.0, 0.8]])),
            Keyframe::new(sec(2.0), ParamValue::Curve(vec![[0.0, 0.2], [1.0, 0.8], [0.5, 0.9]])),
        ];
        let at = |t: f64| p.value_at(sec(t)).as_curve().map(<[_]>::to_vec).unwrap_or_default();
        let near =
            |a: &[[f32; 2]], b: &[[f32; 2]]| a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (p[0] - q[0]).abs() < 1e-5 && (p[1] - q[1]).abs() < 1e-5);
        assert!(near(&at(0.5), &[[0.0, 0.1], [1.0, 0.9]]), "{:?}", at(0.5));
        assert!(near(&at(1.5), &[[0.0, 0.2], [0.5, 0.7], [1.0, 0.8]]), "{:?}", at(1.5));
        assert!(near(&at(2.0), &[[0.0, 0.2], [1.0, 0.8], [0.5, 0.9]]), "a key is returned as stored");
        // a neutral (empty) hue curve blends from y = 0.5
        let mut h = Param::new(ParamValue::Curve(vec![]));
        h.keyframes = vec![Keyframe::new(sec(0.0), ParamValue::Curve(vec![])), Keyframe::new(sec(1.0), ParamValue::Curve(vec![[0.3, 0.9]]))];
        assert!(near(h.value_at(sec(0.5)).as_curve().unwrap_or_default(), &[[0.3, 0.7]]));
    }

    #[test]
    fn spatial_bezier_curves_the_motion_path_at_even_speed() {
        // FX-058: (0,0) → (100,0) → (100,100) at 0 / 1 / 2 s
        let sec = Tick::from_seconds_f64;
        let pt = |x: f64, y: f64| ParamValue::Vec2(Vec2::new(x, y));
        let mut p = Param::new(pt(0.0, 0.0));
        p.keyframes = vec![Keyframe::new(sec(0.0), pt(0.0, 0.0)), Keyframe::new(sec(1.0), pt(100.0, 0.0)), Keyframe::new(sec(2.0), pt(100.0, 100.0))];
        assert_eq!(p.vec2_at(sec(0.5)), Vec2::new(50.0, 0.0), "linear: a straight line");
        // auto bezier on the corner rounds it: the first half dips above y = 0, keys stay put
        p.keyframes[1].spatial = Interpolation::AutoBezier;
        assert_eq!(spatial_handles(&p.keyframes, 1), ([-100.0 / 6.0, -100.0 / 6.0], [100.0 / 6.0, 100.0 / 6.0]));
        assert!(p.vec2_at(sec(0.75)).y < -1.0, "{:?}", p.vec2_at(sec(0.75)));
        assert_eq!(p.vec2_at(sec(1.0)), Vec2::new(100.0, 0.0));
        // a lopsided straight handle still moves at even speed along the path (arc length)
        p.keyframes[1].spatial = Interpolation::Linear;
        p.keyframes[0].spatial = Interpolation::Bezier;
        p.keyframes[0].tan_out = [90.0, 0.0];
        let mid = p.vec2_at(sec(0.5));
        assert!((mid.x - 50.0).abs() < 0.5 && mid.y.abs() < 1e-9, "{mid:?}");
        // serde: old keyframes (no spatial fields) read as Linear, and Linear writes none
        let old: Keyframe = serde_json::from_str(r#"{"time":0,"value":{"Vec2":{"x":1.0,"y":2.0}},"interp":"Linear"}"#).unwrap();
        assert_eq!((old.spatial, old.tan_in, old.tan_out), (Interpolation::Linear, [0.0; 2], [0.0; 2]));
        assert!(!serde_json::to_string(&old).unwrap().contains("spatial"));
        let back: Keyframe = serde_json::from_str(&serde_json::to_string(&p.keyframes[0]).unwrap()).unwrap();
        assert_eq!(back, p.keyframes[0]);
    }

    #[test]
    fn linear_and_hold() {
        let mut p = Param::new(ParamValue::Float(0.0));
        p.toggle_animation(Tick(0));
        p.set_at(Tick(100), ParamValue::Float(10.0));
        assert_eq!(p.f64_at(Tick(50)), 5.0);
        assert_eq!(p.f64_at(Tick(-5)), 0.0);
        assert_eq!(p.f64_at(Tick(500)), 10.0);
        p.keyframes[0].interp = Interpolation::Hold;
        assert_eq!(p.f64_at(Tick(99)), 0.0);
    }

    #[test]
    fn bezier_eases() {
        let mut p = Param::new(ParamValue::Vec2(Vec2::new(0.0, 0.0)));
        p.toggle_animation(Tick(0));
        p.set_at(Tick(1000), ParamValue::Vec2(Vec2::new(100.0, 50.0)));
        p.keyframes[0].interp = Interpolation::Bezier;
        p.keyframes[1].interp = Interpolation::Bezier;
        let early = p.vec2_at(Tick(100)).x;
        let mid = p.vec2_at(Tick(500)).x;
        assert!(early < 10.0, "ease-in start should be slow: {early}");
        assert!((mid - 50.0).abs() < 1.0, "symmetric ease midpoint: {mid}");
        // monotonic
        let mut last = -1.0;
        for i in 0..=100 {
            let v = p.vec2_at(Tick(i * 10)).x;
            assert!(v >= last - 1e-9);
            last = v;
        }
    }

    #[test]
    fn toggle_off_keeps_value() {
        let mut p = Param::new(ParamValue::Float(1.0));
        p.toggle_animation(Tick(0));
        p.set_at(Tick(10), ParamValue::Float(3.0));
        p.toggle_animation(Tick(5));
        assert!(!p.is_animated());
        assert_eq!(p.value, ParamValue::Float(2.0));
    }
}
