//! Exact-area anti-aliased fill coverage.
//!
//! Each flattened edge adds its signed area to an accumulation buffer; a running sum along each
//! row then gives every pixel's winding-weighted coverage. Pixels get the exact fraction of their
//! area inside the path (for one non-overlapping contour), which is what the reference motion graphics app' shape and
//! mask rasteriser produces (measured against the reference motion graphics app 22.6: tiny-skia's 4x4 supersampler sits about
//! 14 levels low on slanted edges, this is within a few levels of the reference motion graphics app).
//!
//! Overlapping contours: non-zero uses `min(1, |sum|)`, even-odd folds the sum into 0..1; both
//! are exact away from places where two partial edges share a pixel.

use assembly_motion_raster::Mask;
use kurbo::{BezPath, PathEl, Point};

use crate::FillRule;

/// Device-space flattening tolerance in pixels.
const TOLERANCE: f64 = 0.02;

/// Coverage this close to 0 or 1 is rounding residue, far below any output bit depth.
const SNAP: f32 = 1e-6;

/// Coverage of `path` (already in device space) in a `w × h` mask.
pub(crate) fn fill(path: &BezPath, w: u32, h: u32, rule: FillRule) -> Mask {
    let (wu, hu) = (w as usize, h as usize);
    let stride = wu + 2;
    let mut acc = vec![0f32; stride * hu];
    edges(path, |a, b| clip_x(&mut acc, stride, w as f64, h as f64, a, b));
    let mut out = Mask::new(w, h, 0.0);
    for (row, src) in out.data.chunks_mut(wu.max(1)).zip(acc.chunks(stride)) {
        let mut sum = 0f32;
        for (o, &a) in row.iter_mut().zip(src) {
            sum += a;
            let s = sum.abs();
            let c = match rule {
                FillRule::NonZero => s.min(1.0),
                FillRule::EvenOdd => {
                    let f = s % 2.0;
                    if f > 1.0 { 2.0 - f } else { f }
                }
            };
            // The f32 running sum leaves rounding residue (e.g. 7e-15) where the edges cancel:
            // pixels fully outside or inside the path get exactly 0 or 1.
            *o = if c < SNAP {
                0.0
            } else if c > 1.0 - SNAP {
                1.0
            } else {
                c
            };
        }
    }
    out
}

/// The line segments [`fill`] accumulates for `path` (already in device space): flattened to
/// [`TOLERANCE`], every subpath closed. A GPU rasteriser takes the same segments, so its coverage
/// matches this one to float rounding.
pub(crate) fn edges(path: &BezPath, mut line: impl FnMut(Point, Point)) {
    let (mut start, mut last) = (Point::ZERO, Point::ZERO);
    kurbo::flatten(path.elements().iter().copied(), TOLERANCE, |el| match el {
        PathEl::MoveTo(p) => {
            if last != start {
                line(last, start);
            }
            start = p;
            last = p;
        }
        PathEl::LineTo(p) => {
            line(last, p);
            last = p;
        }
        PathEl::ClosePath => {
            line(last, start);
            last = start;
        }
        _ => {}
    });
    if last != start {
        line(last, start);
    }
}

/// Split a segment at x = 0 and x = w, then clamp: the parts left of the mask become a vertical
/// edge at x = 0 (same winding for every pixel to the right), parts right of it fall off the row.
fn clip_x(acc: &mut [f32], stride: usize, w: f64, h: f64, a: Point, b: Point) {
    let mut cuts = [0.0, 1.0, 1.0, 1.0];
    let mut n = 1;
    for x in [0.0, w] {
        if (a.x - x) * (b.x - x) < 0.0 {
            cuts[n] = (x - a.x) / (b.x - a.x);
            n += 1;
        }
    }
    cuts[..=n].sort_by(f64::total_cmp);
    cuts[n] = 1.0;
    for i in 0..n {
        let p = a.lerp(b, cuts[i]);
        let q = a.lerp(b, cuts[i + 1]);
        let c = |p: Point| Point::new(p.x.clamp(0.0, w), p.y);
        edge(acc, stride, h, c(p), c(q));
    }
}

/// Signed-area accumulation of one edge (x already within 0..=w).
fn edge(acc: &mut [f32], stride: usize, h: f64, p0: Point, p1: Point) {
    if p0.y == p1.y {
        return;
    }
    let (dir, p0, p1) = if p0.y < p1.y { (1.0f64, p0, p1) } else { (-1.0, p1, p0) };
    let dxdy = (p1.x - p0.x) / (p1.y - p0.y);
    let y0 = p0.y.max(0.0);
    let y1 = p1.y.min(h);
    if y0 >= y1 {
        return;
    }
    let mut x = p0.x + (y0 - p0.y) * dxdy;
    let max_x = (stride - 1) as isize;
    let mut add = |row: usize, xi: isize, v: f64| {
        if let Some(a) = acc.get_mut(row * stride + xi.clamp(0, max_x) as usize) {
            *a += v as f32;
        }
    };
    for row in (y0.floor() as usize)..(y1.ceil() as usize) {
        let ry = row as f64;
        let dy = (ry + 1.0).min(y1) - ry.max(y0);
        let xnext = x + dxdy * dy;
        let d = dy * dir;
        let (xa, xb) = if x < xnext { (x, xnext) } else { (xnext, x) };
        let xaf = xa.floor();
        let xai = xaf as isize;
        let xbi = xb.ceil() as isize;
        if xbi <= xai + 1 {
            // Edge stays inside one pixel column: split by the mean x.
            let xm = 0.5 * (x + xnext) - xaf;
            add(row, xai, d - d * xm);
            add(row, xai + 1, d * xm);
        } else {
            let s = 1.0 / (xb - xa);
            let x0f = xa - xaf;
            let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
            let x1f = xb - xb.ceil() + 1.0;
            let am = 0.5 * s * x1f * x1f;
            add(row, xai, d * a0);
            if xbi == xai + 2 {
                add(row, xai + 1, d * (1.0 - a0 - am));
            } else {
                let a1 = s * (1.5 - x0f);
                add(row, xai + 1, d * (a1 - a0));
                for xi in xai + 2..xbi - 1 {
                    add(row, xi, d * s);
                }
                let a2 = a1 + (xbi - xai - 3) as f64 * s;
                add(row, xbi - 1, d * (1.0 - a2 - am));
            }
            add(row, xbi, d * am);
        }
        x = xnext;
    }
}
