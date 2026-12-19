//! Bezier shapes for shape layers, masks and text.
//!
//! Geometry is kept in [`kurbo::BezPath`]; anti-aliased coverage is exact-area (`coverage`),
//! stroking and dashing come from tiny-skia (BSD-3). Path operations (trim, round corners,
//! pucker & bloat, zig zag, twist, wiggle, offset, merge) live in [`ops`]; curve-preserving booleans
//! (for Merge Paths) in [`boolean`] and curve offsetting in [`offset`].

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod boolean;
mod coverage;
pub mod feather;
mod fit;
pub mod interp;
pub mod offset;
pub mod ops;
pub mod trace;
pub mod varstroke;

use assembly_motion_geom::Mat3;
use assembly_motion_keyframe::ShapePath;
use assembly_motion_raster::Mask;
pub use kurbo::{BezPath, PathEl, Point};
use kurbo::{Shape, Vec2 as KVec2};

/// Convert the reference motion graphics app vertex/tangent model to a kurbo path.
pub fn to_kurbo(p: &ShapePath) -> BezPath {
    let mut out = BezPath::new();
    let n = p.vertices.len();
    if n == 0 {
        return out;
    }
    let v = |i: usize| Point::new(p.vertices[i][0], p.vertices[i][1]);
    let ot = |i: usize| p.out_tangents.get(i).copied().unwrap_or([0.0; 2]);
    let it = |i: usize| p.in_tangents.get(i).copied().unwrap_or([0.0; 2]);
    out.move_to(v(0));
    let seg = |out: &mut BezPath, a: usize, b: usize| {
        let (o, i) = (ot(a), it(b));
        if o == [0.0; 2] && i == [0.0; 2] {
            out.line_to(v(b));
        } else {
            out.curve_to(v(a) + KVec2::new(o[0], o[1]), v(b) + KVec2::new(i[0], i[1]), v(b));
        }
    };
    for i in 0..n - 1 {
        seg(&mut out, i, i + 1);
    }
    if p.closed && n > 1 {
        seg(&mut out, n - 1, 0);
        out.close_path();
    }
    out
}

/// Convert a kurbo path (first subpath) back to the vertex model (quads are elevated).
pub fn from_kurbo(path: &BezPath) -> Vec<ShapePath> {
    let mut out = Vec::new();
    let mut cur: Option<ShapePath> = None;
    let mut last = Point::ZERO;
    let flush = |cur: &mut Option<ShapePath>, out: &mut Vec<ShapePath>| {
        if let Some(mut c) = cur.take() {
            // A closing segment ending on the first vertex duplicates it.
            if c.closed && c.vertices.len() > 1 {
                let f = c.vertices[0];
                let l = *c.vertices.last().unwrap_or(&f);
                if (f[0] - l[0]).abs() < 1e-9 && (f[1] - l[1]).abs() < 1e-9 {
                    let it = c.in_tangents.pop().unwrap_or([0.0; 2]);
                    c.vertices.pop();
                    c.out_tangents.pop();
                    c.in_tangents[0] = it;
                }
            }
            if !c.vertices.is_empty() {
                out.push(c);
            }
        }
    };
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                flush(&mut cur, &mut out);
                cur = Some(ShapePath {
                    vertices: vec![[p.x, p.y]],
                    in_tangents: vec![[0.0; 2]],
                    out_tangents: vec![[0.0; 2]],
                    closed: false,
                    feather: Vec::new(),
                });
                last = p;
            }
            PathEl::LineTo(p) => {
                if let Some(c) = cur.as_mut() {
                    c.vertices.push([p.x, p.y]);
                    c.in_tangents.push([0.0; 2]);
                    c.out_tangents.push([0.0; 2]);
                }
                last = p;
            }
            PathEl::QuadTo(q, p) => {
                let c1 = last + (q - last) * (2.0 / 3.0);
                let c2 = p + (q - p) * (2.0 / 3.0);
                if let Some(c) = cur.as_mut() {
                    if let Some(o) = c.out_tangents.last_mut() {
                        *o = [c1.x - last.x, c1.y - last.y];
                    }
                    c.vertices.push([p.x, p.y]);
                    c.in_tangents.push([c2.x - p.x, c2.y - p.y]);
                    c.out_tangents.push([0.0; 2]);
                }
                last = p;
            }
            PathEl::CurveTo(c1, c2, p) => {
                if let Some(c) = cur.as_mut() {
                    if let Some(o) = c.out_tangents.last_mut() {
                        *o = [c1.x - last.x, c1.y - last.y];
                    }
                    c.vertices.push([p.x, p.y]);
                    c.in_tangents.push([c2.x - p.x, c2.y - p.y]);
                    c.out_tangents.push([0.0; 2]);
                }
                last = p;
            }
            PathEl::ClosePath => {
                if let Some(c) = cur.as_mut() {
                    c.closed = true;
                }
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Rectangle path centred at `pos` with corner `roundness` (the reference motion graphics app draws clockwise from the top-right).
/// Rectangle path as the reference motion graphics app builds it (trim paths and dashes depend on this): it starts
/// at the top-right corner (rounded: at the top of the right edge) and runs clockwise.
pub fn rect(size: [f64; 2], pos: [f64; 2], roundness: f64) -> BezPath {
    const K: f64 = 0.552_284_749_8;
    let (hw, hh) = (size[0].abs() / 2.0, size[1].abs() / 2.0);
    let (l, r, t, b) = (pos[0] - hw, pos[0] + hw, pos[1] - hh, pos[1] + hh);
    let rad = roundness.clamp(0.0, hw.min(hh));
    let mut p = BezPath::new();
    if rad <= 0.0 {
        p.move_to((r, t));
        p.line_to((r, b));
        p.line_to((l, b));
        p.line_to((l, t));
        p.close_path();
        return p;
    }
    let c = rad * (1.0 - K);
    p.move_to((r, t + rad));
    p.line_to((r, b - rad));
    p.curve_to((r, b - c), (r - c, b), (r - rad, b));
    p.line_to((l + rad, b));
    p.curve_to((l + c, b), (l, b - c), (l, b - rad));
    p.line_to((l, t + rad));
    p.curve_to((l, t + c), (l + c, t), (l + rad, t));
    p.line_to((r - rad, t));
    p.curve_to((r - c, t), (r, t + c), (r, t + rad));
    p.close_path();
    p
}

pub fn ellipse(size: [f64; 2], pos: [f64; 2]) -> BezPath {
    to_kurbo(&ShapePath::ellipse(pos, size[0], size[1]))
}

/// Polystar: a star (`inner` radius used) or polygon, rotation in degrees, roundness in percent.
pub fn polystar(star: bool, points: f64, pos: [f64; 2], rotation: f64, inner: f64, outer: f64, inner_round: f64, outer_round: f64) -> BezPath {
    let n = points.max(3.0).round() as usize;
    let start = (rotation - 90.0).to_radians();
    // (point, angle, radius, roundness, [out, in] handle-length multipliers)
    let at = |a: f64, r: f64, round: f64| (Point::new(pos[0] + r * a.cos(), pos[1] + r * a.sin()), a, r, round, [1.0, 1.0]);
    // Rounded handle length: kappa/2 of the chord between neighbouring points on this radius, for
    // stars and polygons alike (fitted to the reference motion graphics app 22.6 pixels at 3, 5 and 8 points). Fractional Points
    // use their own spacing (360 / Points), so animating Points doesn't pop at x.5.
    let handle = |r: f64, round: f64| r * 0.552_284_749_8 * (std::f64::consts::PI / points.max(3.0)).sin() * round / 100.0;
    let frac = points.max(3.0).fract();
    let pts: Vec<_> = if star && frac > 1e-9 {
        // The reference motion graphics app 22.6 (frame oracle star-frac-points, 5.5): each point spans 360 / Points degrees; from
        // the top, an inner vertex, then a partial point over frac of a span with its tip at
        // inner + frac x (outer - inner), then the whole points. The layout turns by
        // (frac - 0.5) spans (none at the oracle's 5.5) so it meets the whole-number stars on
        // both sides and animating Points doesn't snap; the path starts at the first whole tip,
        // like whole-number stars.
        let span = std::f64::consts::TAU / points.max(3.0);
        let base = start + (frac - 0.5) * span;
        let a0 = base + frac * span;
        let whole = points.max(3.0).floor() as usize;
        let mut v = vec![at(base, inner, inner_round), at(base + frac * span * 0.5, inner + frac * (outer - inner), outer_round), at(a0, inner, inner_round)];
        for k in 0..whole {
            v.push(at(a0 + span * (k as f64 + 0.5), outer, outer_round));
            if k + 1 < whole {
                v.push(at(a0 + span * (k + 1) as f64, inner, inner_round));
            }
        }
        v.rotate_left(3);
        v
    } else if frac > 1e-9 {
        // Polygon, same idea (no the reference motion graphics app frame; the reference motion graphics app 22.6 animates polygon Points smoothly too): the whole
        // vertices sit 360 / Points degrees apart from the top, and the partial vertex sits in the
        // middle of the remaining gap, on the chord at frac 0 and on the circle at frac 1, so the
        // shape meets the whole-number polygons on both sides. With roundness, frac 0 is the
        // rounded edge split in half (the partial vertex on the curve's midpoint with the split's
        // handles, its neighbours' handles halved), blended towards a full vertex at frac 1, so
        // crossing a whole number doesn't pop either.
        let span = std::f64::consts::TAU / points.max(3.0);
        let whole = points.max(3.0).floor() as usize;
        let gap = std::f64::consts::TAU - span * (whole - 1) as f64;
        let mut v: Vec<_> = (0..whole).map(|k| at(start + span * k as f64, outer, outer_round)).collect();
        // The rounded edge from the last whole vertex round to the first, and its midpoint.
        let (p0, p3) = (v[whole - 1], v[0]);
        let dir = |a: f64| KVec2::new(-a.sin(), a.cos());
        let h = handle(outer, outer_round);
        let (q1, q2) = (p0.0 + dir(p0.1) * h, p3.0 - dir(p3.1) * h);
        let mid_r = ((p0.0.to_vec2() + 3.0 * (q1.to_vec2() + q2.to_vec2()) + p3.0.to_vec2()) / 8.0 - KVec2::new(pos[0], pos[1])).hypot();
        let mid_h = ((p3.0 - p0.0) + (q2 - q1)).hypot() / 8.0;
        let r = mid_r + frac * (outer - mid_r);
        let full = handle(r, outer_round);
        let mul = if full.abs() > 1e-12 { mid_h / full.abs() + frac * (1.0 - mid_h / full.abs()) } else { 1.0 };
        let mut partial = at(start + span * (whole - 1) as f64 + gap / 2.0, r, outer_round);
        partial.4 = [mul, mul];
        let near = 0.5 + 0.5 * frac;
        v[whole - 1].4[0] = near;
        v[0].4[1] = near;
        v.push(partial);
        v
    } else {
        let verts = if star { n * 2 } else { n };
        let step = std::f64::consts::TAU / verts as f64;
        (0..verts)
            .map(|i| if star && i % 2 == 1 { at(start + step * i as f64, inner, inner_round) } else { at(start + step * i as f64, outer, outer_round) })
            .collect()
    };
    let verts = pts.len();
    let mut path = BezPath::new();
    let tangent = |(p, a, r, round, mul): (Point, f64, f64, f64, [f64; 2]), sign: f64| -> Point {
        if round == 0.0 {
            return p;
        }
        // Tangent perpendicular to the radius, length proportional to the arc between vertices.
        let len = handle(r, round) * if sign > 0.0 { mul[0] } else { mul[1] };
        let d = KVec2::new(-a.sin(), a.cos()) * len * sign;
        p + d
    };
    path.move_to(pts[0].0);
    for i in 0..verts {
        let a = pts[i];
        let b = pts[(i + 1) % verts];
        if a.3 == 0.0 && b.3 == 0.0 {
            path.line_to(b.0);
        } else {
            path.curve_to(tangent(a, 1.0), tangent(b, -1.0), b.0);
        }
    }
    path.close_path();
    path
}

fn to_skia(path: &BezPath) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => pb.move_to(p.x as f32, p.y as f32),
            PathEl::LineTo(p) => pb.line_to(p.x as f32, p.y as f32),
            PathEl::QuadTo(a, p) => pb.quad_to(a.x as f32, a.y as f32, p.x as f32, p.y as f32),
            PathEl::CurveTo(a, b, p) => pb.cubic_to(a.x as f32, a.y as f32, b.x as f32, b.y as f32, p.x as f32, p.y as f32),
            PathEl::ClosePath => pb.close(),
        }
    }
    pb.finish()
}

fn from_skia(p: &tiny_skia::Path) -> BezPath {
    let mut out = BezPath::new();
    let pt = |p: tiny_skia::Point| Point::new(p.x as f64, p.y as f64);
    for seg in p.segments() {
        match seg {
            tiny_skia::PathSegment::MoveTo(a) => out.move_to(pt(a)),
            tiny_skia::PathSegment::LineTo(a) => out.line_to(pt(a)),
            tiny_skia::PathSegment::QuadTo(a, b) => out.quad_to(pt(a), pt(b)),
            tiny_skia::PathSegment::CubicTo(a, b, c) => out.curve_to(pt(a), pt(b), pt(c)),
            tiny_skia::PathSegment::Close => out.close_path(),
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// Anti-aliased coverage of `paths` (in local space) transformed by `m` into a `w × h` mask.
pub fn fill_coverage(paths: &[BezPath], m: &Mat3, w: u32, h: u32, rule: FillRule) -> Mask {
    let mut all = BezPath::new();
    for p in transform(paths, m) {
        all.extend(p.elements().iter().copied());
    }
    if w == 0 || h == 0 {
        return Mask::new(w, h, 0.0);
    }
    coverage::fill(&all, w, h, rule)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    #[default]
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    pub width: f64,
    pub cap: Cap,
    pub join: Join,
    pub miter: f64,
    /// Dash pattern (dash, gap, …) and offset.
    pub dash: Option<(Vec<f64>, f64)>,
    /// Stroke Taper (variable width at the ends).
    pub taper: Option<varstroke::Taper>,
    /// Stroke Wave (periodic width).
    pub wave: Option<varstroke::Wave>,
}

impl StrokeStyle {
    /// Whether the width varies along the path (Taper or Wave active).
    pub fn is_variable(&self) -> bool {
        self.taper.as_ref().is_some_and(|t| t.is_active()) || self.wave.as_ref().is_some_and(|w| w.is_active())
    }
}

impl Default for StrokeStyle {
    fn default() -> Self {
        StrokeStyle { width: 1.0, cap: Cap::Butt, join: Join::Miter, miter: 4.0, dash: None, taper: None, wave: None }
    }
}

/// Outline of a stroke as a fillable path (local space). `res_scale` = device/local scale.
pub fn stroke_outline(paths: &[BezPath], style: &StrokeStyle, res_scale: f64) -> Option<BezPath> {
    if style.width <= 0.0 {
        return None;
    }
    if style.is_variable() {
        return varstroke::outline(paths, style, res_scale);
    }
    let mut all = BezPath::new();
    for p in paths {
        all.extend(p.elements().iter().copied());
    }
    let mut sp = to_skia(&all)?;
    if let Some((d, off)) = &style.dash {
        let arr: Vec<f32> = d.iter().map(|v| v.max(0.0) as f32).collect();
        // An odd list repeats (SVG `stroke-dasharray: 5` = 5 on, 5 off).
        let arr = if arr.len() % 2 == 1 { [arr.clone(), arr].concat() } else { arr };
        // StrokeDash::new refuses empty and all-zero patterns (drawn solid).
        if let Some(dash) = tiny_skia::StrokeDash::new(arr, *off as f32) {
            sp = sp.dash(&dash, res_scale as f32)?;
        }
    }
    let st = tiny_skia::Stroke {
        width: style.width as f32,
        miter_limit: style.miter.max(1.0) as f32,
        line_cap: match style.cap {
            Cap::Butt => tiny_skia::LineCap::Butt,
            Cap::Round => tiny_skia::LineCap::Round,
            Cap::Square => tiny_skia::LineCap::Square,
        },
        line_join: match style.join {
            Join::Miter => tiny_skia::LineJoin::Miter,
            Join::Round => tiny_skia::LineJoin::Round,
            Join::Bevel => tiny_skia::LineJoin::Bevel,
        },
        dash: None,
    };
    let out = sp.stroke(&st, res_scale.max(0.01) as f32)?;
    Some(from_skia(&out))
}

/// Coverage of a stroke.
pub fn stroke_coverage(paths: &[BezPath], style: &StrokeStyle, m: &Mat3, w: u32, h: u32) -> Mask {
    // tiny-skia's curve offsetting is accurate to about a quarter of a res_scale unit; 8x keeps
    // curved strokes from coming out visibly thinner ththe reference motion graphics app'.
    match stroke_outline(paths, style, m.mean_scale() * 8.0) {
        Some(o) => fill_coverage(&[o], m, w, h, FillRule::NonZero),
        None => Mask::new(w, h, 0.0),
    }
}

/// The line segments (device space) whose exact-area coverage [`fill_coverage`] rasterises for
/// `paths` through `m`, in order: a GPU rasteriser fed these matches it to float rounding.
pub fn fill_segments(paths: &[BezPath], m: &Mat3, line: impl FnMut(Point, Point)) {
    let mut all = BezPath::new();
    for p in transform(paths, m) {
        all.extend(p.elements().iter().copied());
    }
    coverage::edges(&all, line);
}

/// [`fill_segments`] for [`stroke_coverage`].
pub fn stroke_segments(paths: &[BezPath], style: &StrokeStyle, m: &Mat3, line: impl FnMut(Point, Point)) {
    if let Some(o) = stroke_outline(paths, style, m.mean_scale() * 8.0) {
        fill_segments(&[o], m, line);
    }
}

/// Bounding box of paths in local space.
pub fn bounds(paths: &[BezPath]) -> Option<kurbo::Rect> {
    let mut r: Option<kurbo::Rect> = None;
    for p in paths {
        if p.elements().is_empty() {
            continue;
        }
        let b = p.bounding_box();
        r = Some(r.map_or(b, |a| a.union(b)));
    }
    r
}

/// Transform paths by an affine Mat3.
pub fn transform(paths: &[BezPath], m: &Mat3) -> Vec<BezPath> {
    let a = &m.0;
    let k = kurbo::Affine::new([a[0][0], a[1][0], a[0][1], a[1][1], a[0][2], a[1][2]]);
    paths.iter().map(|p| k * p.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_vertex_model() {
        let sp = ShapePath::ellipse([10.0, 20.0], 40.0, 30.0);
        let k = to_kurbo(&sp);
        let back = from_kurbo(&k);
        assert_eq!(back.len(), 1);
        let b = &back[0];
        assert!(b.closed);
        assert_eq!(b.vertices.len(), 4);
        for i in 0..4 {
            for c in 0..2 {
                assert!((b.vertices[i][c] - sp.vertices[i][c]).abs() < 1e-9);
                assert!((b.in_tangents[i][c] - sp.in_tangents[i][c]).abs() < 1e-9, "{i} {b:?}");
                assert!((b.out_tangents[i][c] - sp.out_tangents[i][c]).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn single_value_dash_list_repeats() {
        let line = || {
            let mut p = BezPath::new();
            p.move_to((10.0, 50.0));
            p.line_to((90.0, 50.0));
            p
        };
        let cov = |dash| {
            let st = StrokeStyle { width: 10.0, dash, ..Default::default() };
            stroke_coverage(&[line()], &st, &Mat3::IDENTITY, 100, 100).data.iter().sum::<f32>()
        };
        let solid = cov(None);
        // "20" = 20 on, 20 off: 10..30, 50..70 drawn, so half the line.
        let dashed = cov(Some((vec![20.0], 0.0)));
        assert!((dashed - solid / 2.0).abs() < 10.0, "{dashed} vs {solid}");
        // Offset by a whole dash: the line starts in a gap (30..50, 70..90).
        assert!((cov(Some((vec![20.0], 20.0))) - solid / 2.0).abs() < 10.0);
    }

    #[test]
    fn rect_coverage_area() {
        let r = rect([20.0, 10.0], [50.0, 50.0], 0.0);
        let m = fill_coverage(&[r], &Mat3::IDENTITY, 100, 100, FillRule::NonZero);
        let area: f32 = m.data.iter().sum();
        assert!((area - 200.0).abs() < 1.0, "{area}");
    }

    #[test]
    fn stroke_has_area() {
        let r = rect([40.0, 40.0], [50.0, 50.0], 0.0);
        let st = StrokeStyle { width: 4.0, ..Default::default() };
        let m = stroke_coverage(&[r], &st, &Mat3::IDENTITY, 100, 100);
        let area: f32 = m.data.iter().sum();
        assert!((area - 4.0 * 160.0).abs() < 40.0, "{area}");
    }

    #[test]
    fn star_has_right_vertex_count() {
        let p = polystar(true, 5.0, [0.0, 0.0], 0.0, 20.0, 50.0, 0.0, 0.0);
        let v = from_kurbo(&p);
        assert_eq!(v[0].vertices.len(), 10);
    }

    #[test]
    fn fractional_star_points_draw_a_partial_point() {
        // 5.5 points (the reference motion graphics app): 5 whole points 360 / 5.5 degrees apart plus a half point (tip at
        // 16 + 0.5 x 24 = 28) between the inner vertex at the top and the next inner vertex.
        let v = &from_kurbo(&polystar(true, 5.5, [0.0, 0.0], 0.0, 16.0, 40.0, 0.0, 0.0))[0].vertices;
        assert_eq!(v.len(), 12);
        let polar = |i: usize| (v[i][1].atan2(v[i][0]).to_degrees(), v[i][0].hypot(v[i][1]));
        let close = |(a, r): (f64, f64), (ea, er): (f64, f64)| (a - ea).abs() < 1e-6 && (r - er).abs() < 1e-6;
        let span = 360.0 / 5.5;
        assert!(close(polar(0), (-90.0 + span, 40.0)), "{:?}", polar(0));
        assert!(close(polar(9), (-90.0, 16.0)), "{:?}", polar(9));
        assert!(close(polar(10), (-90.0 + span / 4.0, 28.0)), "{:?}", polar(10));
    }

    #[test]
    fn fractional_polygon_points_grow_a_vertex() {
        let verts = |n: f64| from_kurbo(&polystar(false, n, [0.0, 0.0], 0.0, 0.0, 40.0, 0.0, 0.0))[0].vertices.clone();
        // 5.5: five vertices 360 / 5.5 degrees apart from the top, a sixth half-way out of the gap.
        let v = verts(5.5);
        assert_eq!(v.len(), 6);
        let span = 360.0 / 5.5;
        let ang = |p: [f64; 2]| p[1].atan2(p[0]).to_degrees();
        assert!((ang(v[1]) - (-90.0 + span)).abs() < 1e-9, "{v:?}");
        let gap = 360.0 - 4.0 * span;
        let chord = 40.0 * (gap / 2.0f64).to_radians().cos();
        assert!((v[5][0].hypot(v[5][1]) - (chord + 0.5 * (40.0 - chord))).abs() < 1e-9, "{v:?}");
        // Continuous with the whole-number polygons (5 just above 5, 6 just below 6).
        let near = |a: &[[f64; 2]], b: &[[f64; 2]]| a.iter().all(|p| b.iter().any(|q| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.05));
        let on_outline = |a: &[[f64; 2]], b: &[[f64; 2]]| {
            // every vertex of `a` lies on the outline of `b`
            a.iter().all(|p| {
                (0..b.len()).any(|i| {
                    let (s, e) = (b[i], b[(i + 1) % b.len()]);
                    let (dx, dy) = (e[0] - s[0], e[1] - s[1]);
                    let t = (((p[0] - s[0]) * dx + (p[1] - s[1]) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                    (s[0] + t * dx - p[0]).hypot(s[1] + t * dy - p[1]) < 0.05
                })
            })
        };
        let (w5, f5) = (verts(5.0), verts(5.0001));
        assert!(near(&w5, &f5) && on_outline(&f5, &w5), "{w5:?} {f5:?}");
        let (w6, f6) = (verts(6.0), verts(5.9999));
        assert!(near(&w6, &f6) && near(&f6, &w6), "{w6:?} {f6:?}");
    }

    #[test]
    fn rounded_fractional_points_do_not_pop_at_the_half() {
        // Roundness handles follow 360 / Points, not Points rounded: 5.4999 and 5.5001 match.
        for star in [true, false] {
            let p = |n: f64| polystar(star, n, [0.0, 0.0], 0.0, 20.0, 40.0, 50.0, 50.0);
            let (a, b) = (p(5.4999), p(5.5001));
            let pts = |b: &BezPath| b.elements().iter().filter_map(|e| if let PathEl::CurveTo(c1, _, _) = e { Some(*c1) } else { None }).collect::<Vec<_>>();
            for (x, y) in pts(&a).iter().zip(pts(&b)) {
                assert!(x.distance(y) < 0.05, "star {star}: {x:?} vs {y:?}");
            }
        }
    }

    /// Largest distance from a point on outline `a` to outline `b` (both ways), sampled.
    fn outline_gap(a: &BezPath, b: &BezPath) -> f64 {
        use kurbo::ParamCurve;
        let samples = |p: &BezPath| p.segments().flat_map(|s| (0..=512).map(move |i| s.eval(i as f64 / 512.0))).collect::<Vec<_>>();
        let (sa, sb) = (samples(a), samples(b));
        let one = |x: &[Point], y: &[Point]| x.iter().map(|p| y.iter().map(|q| p.distance(*q)).fold(f64::MAX, f64::min)).fold(0.0, f64::max);
        one(&sa, &sb).max(one(&sb, &sa))
    }

    #[test]
    fn rounded_polygon_points_do_not_pop_at_whole_numbers() {
        // Just past a whole number the partial vertex sits on the rounded edge's midpoint with the
        // split's handles, so the outline matches the whole-number polygon.
        for round in [0.0, 50.0, 100.0] {
            let p = |n: f64| polystar(false, n, [0.0, 0.0], 0.0, 0.0, 100.0, 0.0, round);
            for (whole, near) in [(3.0, 3.0001), (5.0, 5.0001), (6.0, 5.9999)] {
                let d = outline_gap(&p(whole), &p(near));
                assert!(d < 0.3, "round {round}: {whole} vs {near}: {d}");
            }
        }
    }

    #[test]
    fn animating_star_points_does_not_snap() {
        // Just past / short of a whole number the star matches the whole-number one: same first
        // vertex, and every vertex of each lies on a vertex of the other.
        let verts = |n: f64| from_kurbo(&polystar(true, n, [0.0, 0.0], 0.0, 16.0, 40.0, 0.0, 0.0))[0].vertices.clone();
        let near = |a: &[[f64; 2]], b: &[[f64; 2]]| a.iter().all(|p| b.iter().any(|q| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.05));
        for (whole, frac) in [(5.0, 5.0001), (6.0, 5.9999)] {
            let (w, f) = (verts(whole), verts(frac));
            assert!(near(&w, &f) && near(&f, &w), "{whole} vs {frac}");
        }
        let (w, f) = (verts(5.0), verts(5.0001));
        assert!((w[0][0] - f[0][0]).hypot(w[0][1] - f[0][1]) < 0.05, "first vertex {:?} vs {:?}", w[0], f[0]);
    }
}
