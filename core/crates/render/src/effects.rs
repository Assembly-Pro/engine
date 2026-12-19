//! CPU reference implementations of the video effects in `assembly_project::effect`.
//!
//! Effects operate in place on a layer [`Image`] (premultiplied linear f32). Spatial parameters are
//! authored in full-resolution clip pixels; `FxCtx::px_scale` converts them to the working image
//! (so ½/¼ playback resolution renders the same look). Colour-grading math runs on display-encoded
//! straight colour where artists expect it (contrast, levels, posterize), linear light elsewhere.

use assembly_color::{GradeSpace, hsl_to_rgb, linear_to_srgb, luma709, rgb_to_hsl, srgb_to_linear};
use assembly_geom::{Affine, Vec2};
use assembly_project::{EffectInstance, ParamValue};
use assembly_time::Tick;
use rayon::prelude::*;
use std::sync::Arc;

use crate::image::Image;

/// Context for evaluating an effect at a time.
pub struct FxCtx<'a> {
    /// Media time used to evaluate keyframes.
    pub t: Tick,
    /// Working-image pixels per full-resolution clip pixel.
    pub px_scale: f32,
    /// Seconds since the clip start (for animated generators such as Noise/Strobe).
    pub seconds: f64,
    /// Formatted sequence timecode (for the Timecode effect).
    pub timecode: &'a str,
    pub clip_name: &'a str,
    /// The project (LUT library for colour grade); `None` in isolated effect tests.
    pub project: Option<&'a assembly_project::Project>,
    /// The clip's surroundings (other frames, other tracks, sequence geometry) for temporal,
    /// track-reading and reframing effects; `None` in isolated tests and adjustment layers.
    pub env: Option<&'a dyn crate::vfx::FxEnv>,
    /// The sequence's working colour space: Colour grade grades HDR (PQ / HLG) working spaces in their
    /// own signal, normalised to HDR White ([`assembly_color::GradeSpace`]).
    pub working: assembly_color::WorkingSpace,
    /// Float SDR (`SequenceSettings::unclamped_sdr`): effects keep super-whites (values above 1)
    /// instead of clipping them ([`dec_u`], [`GradeSpace::SdrFloat`]).
    pub unclamped: bool,
}

pub(crate) fn f(e: &EffectInstance, id: &str, cx: &FxCtx) -> f32 {
    e.f64_at(id, cx.t) as f32
}
pub(crate) fn b(e: &EffectInstance, id: &str) -> bool {
    e.param(id).and_then(|p| p.value.as_bool()).unwrap_or(false)
}
/// A section switch (missing in older projects = on).
fn on(e: &EffectInstance, id: &str) -> bool {
    e.param(id).and_then(|p| p.value.as_bool()).unwrap_or(true)
}
fn text<'e>(e: &'e EffectInstance, id: &str) -> &'e str {
    match e.param(id).map(|p| &p.value) {
        Some(ParamValue::Text(s)) => s,
        _ => "",
    }
}
pub(crate) fn choice(e: &EffectInstance, id: &str) -> u32 {
    match e.param(id).map(|p| &p.value) {
        Some(ParamValue::Choice(c)) => *c,
        _ => 0,
    }
}
pub(crate) fn color(e: &EffectInstance, id: &str, cx: &FxCtx) -> [f32; 4] {
    e.param(id).and_then(|p| p.value_at(cx.t).as_color()).unwrap_or([1.0; 4])
}
/// A point param in working-image pixels; NaN components default to the image centre.
pub(crate) fn point(e: &EffectInstance, id: &str, cx: &FxCtx, img: &Image) -> Vec2 {
    let v = e.param(id).map(|p| p.vec2_at(cx.t)).unwrap_or(Vec2::new(f64::NAN, f64::NAN));
    Vec2::new(
        if v.x.is_nan() { img.w as f64 / 2.0 } else { v.x * cx.px_scale as f64 },
        if v.y.is_nan() { img.h as f64 / 2.0 } else { v.y * cx.px_scale as f64 },
    )
}

#[inline]
pub(crate) fn enc(c: [f32; 3]) -> [f32; 3] {
    [linear_to_srgb(c[0].max(0.0)), linear_to_srgb(c[1].max(0.0)), linear_to_srgb(c[2].max(0.0))]
}
#[inline]
pub(crate) fn dec(c: [f32; 3]) -> [f32; 3] {
    [srgb_to_linear(c[0].clamp(0.0, 1.0)), srgb_to_linear(c[1].clamp(0.0, 1.0)), srgb_to_linear(c[2].clamp(0.0, 1.0))]
}
/// [`dec`], keeping values above 1 (super-whites) when `unclamped` (float SDR sequences), up to
/// [`FLOAT_SDR_MAX`] so a runaway op (a negative gamma at black) stays finite.
#[inline]
pub(crate) fn dec_u(c: [f32; 3], unclamped: bool) -> [f32; 3] {
    if unclamped { c.map(|v| srgb_to_linear(v.clamp(0.0, FLOAT_SDR_MAX))) } else { dec(c) }
}
/// The largest encoded value float SDR keeps (the largest half float; `fx.wgsl` `dec`).
pub(crate) const FLOAT_SDR_MAX: f32 = 65504.0;

pub(crate) fn hash3(x: usize, y: usize, z: u64) -> f32 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F) ^ z.wrapping_mul(0x1656_67B1_9E37_79F9);
    h ^= h >> 31;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 29;
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// Apply one effect. Unknown/unimplemented ids are a no-op (they still round-trip in the project).
pub fn apply(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    if !e.enabled || img.w == 0 || img.h == 0 {
        return;
    }
    if crate::vfx::apply(img, e, cx) {
        return;
    }
    if crate::plugin_fx::apply(img, e, cx) {
        return;
    }
    // FX-078: Transform with a Shutter Angle averages the transform over the open shutter
    // (centred on the frame), one sample per 1/16 of a frame
    // ponytail: timeline frame rate at media time (speed changes not folded in)
    if let Some(shutter) = crate::gpufx::transform_shutter(e, cx) {
        let fps = cx.env.map_or(24.0, |v| v.frame_rate());
        let fps = if fps.is_finite() && fps > 0.0 { fps } else { 24.0 };
        let n = ((shutter * 16.0).ceil() as usize).clamp(2, 16);
        let mut acc = vec![0.0f32; img.px.len()];
        for i in 0..n {
            let dt = (i as f64 / (n - 1) as f64 - 0.5) * shutter / fps;
            let cxi = FxCtx { t: cx.t + Tick::from_seconds_f64(dt), seconds: cx.seconds + dt, ..*cx };
            let mut s = img.clone();
            crate::gpufx::transform_op(e, &cxi, img.w, img.h).apply(&mut s);
            for (a, v) in acc.iter_mut().zip(&s.px) {
                *a += v / n as f32;
            }
        }
        img.px = acc;
        return;
    }
    // effects with a GPU implementation: evaluated parameters + CPU reference (`gpufx`)
    if let Some(op) = crate::gpufx::FxOp::eval(e, cx, img.w, img.h) {
        op.apply_with(img, cx.unclamped);
        return;
    }
    match e.effect.as_str() {
        "color_grade" => lumetri(img, e, cx),
        "fast_color_corrector" => fast_color_corrector(img, e, cx),
        "rgb_curves" | "luma_curve" => legacy_curves(img, e, cx),
        "three_way_color_corrector" => three_way(img, e, cx),
        "rgb_color_corrector" => rgb_color_corrector(img, e, cx),
        "luma_corrector" => luma_corrector(img, e, cx),
        "change_color" => change_color(img, e, cx),
        "median" => {
            let r = (f(e, "radius", cx) * cx.px_scale).round().clamp(0.0, 4.0) as isize;
            if r > 0 {
                median(img, r);
            }
        }
        "noise" => {
            let amt = f(e, "amount", cx) / 100.0;
            let colored = b(e, "color");
            let clip = b(e, "clip");
            let frame = (cx.seconds * 30.0) as u64;
            let hi = cx.unclamped;
            let w = img.w;
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let p = &mut row[x * 4..x * 4 + 4];
                    let a = p[3];
                    if a <= 0.0 {
                        continue;
                    }
                    let n0 = hash3(x, y, frame) - 0.5;
                    let ns = if colored { [n0, hash3(x, y, frame + 7777) - 0.5, hash3(x, y, frame + 99_991) - 0.5] } else { [n0; 3] };
                    let c = enc([p[0] / a, p[1] / a, p[2] / a]);
                    let mut o = [c[0] + ns[0] * amt, c[1] + ns[1] * amt, c[2] + ns[2] * amt];
                    if clip {
                        o = o.map(|v| v.clamp(0.0, 1.0));
                    }
                    let o = dec_u(o, hi);
                    p[0] = o[0] * a;
                    p[1] = o[1] * a;
                    p[2] = o[2] * a;
                }
            });
        }
        "mosaic" => {
            let bx = f(e, "horizontal", cx).max(1.0) as usize;
            let by = f(e, "vertical", cx).max(1.0) as usize;
            mosaic(img, bx, by);
        }
        "find_edges" => {
            let inv = b(e, "invert");
            let blend = f(e, "blend", cx) / 100.0;
            let src = img.clone();
            let w = img.w;
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let l = |dx: isize, dy: isize| {
                        let p = src.get_clamped(x as isize + dx, y as isize + dy);
                        luma709(p[0], p[1], p[2])
                    };
                    let gx = l(1, -1) + 2.0 * l(1, 0) + l(1, 1) - l(-1, -1) - 2.0 * l(-1, 0) - l(-1, 1);
                    let gy = l(-1, 1) + 2.0 * l(0, 1) + l(1, 1) - l(-1, -1) - 2.0 * l(0, -1) - l(1, -1);
                    let mut m = (gx * gx + gy * gy).sqrt().min(1.0);
                    if !inv {
                        m = 1.0 - m;
                    }
                    let o = src.get(x, y);
                    let a = o[3];
                    for k in 0..3 {
                        row[x * 4 + k] = m * a * (1.0 - blend) + o[k] * blend;
                    }
                }
            });
        }
        "emboss" => {
            let dir = (f(e, "direction", cx) as f64).to_radians();
            let relief = f(e, "relief", cx) * cx.px_scale.max(0.25);
            let contrast = f(e, "contrast", cx) / 100.0;
            let blend = f(e, "blend", cx) / 100.0;
            let (dx, dy) = ((dir.cos() as f32) * relief, (-dir.sin() as f32) * relief);
            let src = img.clone();
            let w = img.w;
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let a = src.sample_bilinear_clamped(x as f32 + 0.5 + dx, y as f32 + 0.5 + dy);
                    let bq = src.sample_bilinear_clamped(x as f32 + 0.5 - dx, y as f32 + 0.5 - dy);
                    let v = srgb_to_linear((0.5 + (luma709(a[0], a[1], a[2]) - luma709(bq[0], bq[1], bq[2])) * contrast * 2.0).clamp(0.0, 1.0));
                    let o = src.get(x, y);
                    for k in 0..3 {
                        row[x * 4 + k] = v * o[3] * (1.0 - blend) + o[k] * blend;
                    }
                }
            });
        }
        "replicate" => {
            let n = f(e, "count", cx).clamp(1.0, 16.0) as usize;
            let src = img.clone();
            let (w, h) = (img.w, img.h);
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let u = (x * n) % w;
                    let v = (y * n) % h;
                    let s = src.sample_bilinear_clamped((u as f32 + 0.5) + (n as f32 - 1.0) * 0.5 / n as f32, v as f32 + 0.5);
                    row[x * 4..x * 4 + 4].copy_from_slice(&s);
                }
            });
        }
        "strobe" => {
            let period = f(e, "period", cx).max(0.001) as f64;
            let dur = f(e, "duration", cx) as f64;
            if (cx.seconds % period) < dur {
                let c = color(e, "color", cx);
                let blend = f(e, "blend", cx) / 100.0;
                let lc = dec([c[0], c[1], c[2]]);
                img.map_rgb(|o, _, _| [lc[0] + (o[0] - lc[0]) * blend, lc[1] + (o[1] - lc[1]) * blend, lc[2] + (o[2] - lc[2]) * blend]);
            }
        }
        "twirl" | "wave_warp" | "lens_distortion" => {
            if let Some(m) = Warp::of(e, cx, img.w, img.h) {
                warp(img, |x, y| m.sample(x, y));
            }
        }
        "basic_3d" => {
            let sw = (f(e, "swivel", cx) as f64).to_radians();
            let tl = (f(e, "tilt", cx) as f64).to_radians();
            let dist = f(e, "distance", cx) as f64;
            let (w, h) = (img.w as f64, img.h as f64);
            let focal = w.max(h) * 1.2;
            // inverse perspective mapping: ray through (x,y) intersected with rotated plane
            warp_opt(img, |x, y| {
                let (px, py) = (x - w / 2.0, y - h / 2.0);
                let (ss, cs) = sw.sin_cos();
                let (st, ct) = tl.sin_cos();
                // plane normal after rotation (Ry(swivel) * Rx(tilt)) of (0,0,1)
                let n = [ss * ct, -st, cs * ct];
                let u = [cs, 0.0, -ss];
                let v = [ss * st, ct, cs * st];
                let z0 = focal + dist * 10.0;
                let dir = [px, py, focal];
                let denom = n[0] * dir[0] + n[1] * dir[1] + n[2] * dir[2];
                if denom.abs() < 1e-9 {
                    return None;
                }
                let tt = (n[2] * z0) / denom;
                if tt <= 0.0 {
                    return None;
                }
                let hit = [dir[0] * tt, dir[1] * tt, dir[2] * tt - z0];
                let su = hit[0] * u[0] + hit[1] * u[1] + hit[2] * u[2];
                let sv = hit[0] * v[0] + hit[1] * v[1] + hit[2] * v[2];
                Some((su + w / 2.0, sv + h / 2.0))
            });
        }
        "drop_shadow" => {
            let c = color(e, "color", cx);
            let op = f(e, "opacity", cx) / 100.0;
            let dir = (f(e, "direction", cx) as f64).to_radians();
            let dist = f(e, "distance", cx) as f64 * cx.px_scale as f64;
            let soft = f(e, "softness", cx) * cx.px_scale * 0.5;
            let only = b(e, "only");
            let (dx, dy) = (dir.sin() * dist, -dir.cos() * dist);
            let lc = dec([c[0], c[1], c[2]]);
            let mut sh = img.transformed(img.w, img.h, &Affine::translate(dx, dy));
            sh.px.par_chunks_mut(4).for_each(|p| {
                let a = p[3] * op;
                p[0] = lc[0] * a;
                p[1] = lc[1] * a;
                p[2] = lc[2] * a;
                p[3] = a;
            });
            if soft > 0.3 {
                gaussian(&mut sh, soft, soft, false);
            }
            if !only {
                crate::blend::composite(&mut sh, img, 1.0, crate::blend::Blend::Normal);
            }
            *img = sh;
        }
        "bevel_alpha" => {
            let th = f(e, "thickness", cx) * cx.px_scale;
            let ang = (f(e, "angle", cx) as f64).to_radians();
            let inten = f(e, "intensity", cx) / 100.0;
            let src = img.clone();
            let (lx, ly) = (ang.cos() as f32, -ang.sin() as f32);
            let w = img.w;
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let a = |dx: f32, dy: f32| src.sample_bilinear_clamped(x as f32 + 0.5 + dx, y as f32 + 0.5 + dy)[3];
                    let gx = a(th, 0.0) - a(-th, 0.0);
                    let gy = a(0.0, th) - a(0.0, -th);
                    let shade = -(gx * lx + gy * ly) * inten;
                    let p = &mut row[x * 4..x * 4 + 4];
                    for k in 0..3 {
                        p[k] = (p[k] + shade * p[3]).clamp(0.0, p[3]);
                    }
                }
            });
        }
        "chroma_key" | "color_key" => key(img, e, cx),
        "luma_key" => {
            let th = f(e, "threshold", cx) / 100.0;
            let cut = f(e, "cutoff", cx) / 100.0;
            img.px.par_chunks_mut(4).for_each(|p| {
                if p[3] <= 0.0 {
                    return;
                }
                let l = linear_to_srgb(luma709(p[0] / p[3], p[1] / p[3], p[2] / p[3]).max(0.0));
                let a = if l <= cut {
                    0.0
                } else if l >= th.max(cut + 1e-3) {
                    1.0
                } else {
                    (l - cut) / (th - cut).max(1e-3)
                };
                for v in p.iter_mut() {
                    *v *= a;
                }
            });
        }
        "four_color_gradient" => {
            let cs = [color(e, "c1", cx), color(e, "c2", cx), color(e, "c3", cx), color(e, "c4", cx)];
            let op = f(e, "opacity", cx) / 100.0;
            let (w, h) = (img.w as f32, img.h as f32);
            let pts = [(0.25 * w, 0.25 * h), (0.75 * w, 0.25 * h), (0.25 * w, 0.75 * h), (0.75 * w, 0.75 * h)];
            let blend_exp = 1.0 + f(e, "blend", cx) / 100.0;
            fill_over(img, op, |x, y| {
                let mut acc = [0.0f32; 3];
                let mut wsum = 0.0;
                for (i, p) in pts.iter().enumerate() {
                    let d = ((x - p.0).powi(2) + (y - p.1).powi(2)).sqrt().max(1.0);
                    let wgt = 1.0 / d.powf(blend_exp);
                    for k in 0..3 {
                        acc[k] += cs[i][k] * wgt;
                    }
                    wsum += wgt;
                }
                dec(acc.map(|v| v / wsum))
            });
        }
        "ramp" => {
            let s = point(e, "start", cx, img);
            let en = point(e, "end", cx, img);
            let sc = color(e, "start_color", cx);
            let ec = color(e, "end_color", cx);
            let radial = choice(e, "shape") == 1;
            let blend = f(e, "blend", cx) / 100.0;
            let (vx, vy) = (en.x - s.x, en.y - s.y);
            let len2 = (vx * vx + vy * vy).max(1e-9);
            fill_over(img, 1.0 - blend, |x, y| {
                let t = if radial {
                    ((x as f64 - s.x).hypot(y as f64 - s.y) / len2.sqrt()) as f32
                } else {
                    (((x as f64 - s.x) * vx + (y as f64 - s.y) * vy) / len2) as f32
                }
                .clamp(0.0, 1.0);
                dec([sc[0] + (ec[0] - sc[0]) * t, sc[1] + (ec[1] - sc[1]) * t, sc[2] + (ec[2] - sc[2]) * t])
            });
        }
        "circle" => {
            let c = point(e, "center", cx, img);
            let r = f(e, "radius", cx) * cx.px_scale;
            let col = color(e, "color", cx);
            let op = f(e, "opacity", cx) / 100.0;
            let lc = dec([col[0], col[1], col[2]]);
            let w = img.w;
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let d = ((x as f64 + 0.5 - c.x).hypot(y as f64 + 0.5 - c.y)) as f32;
                    let a = (r - d + 0.5).clamp(0.0, 1.0) * op;
                    if a > 0.0 {
                        let p = &mut row[x * 4..x * 4 + 4];
                        for k in 0..3 {
                            p[k] = lc[k] * a + p[k] * (1.0 - a);
                        }
                        p[3] = a + p[3] * (1.0 - a);
                    }
                }
            });
        }
        "grid" => {
            let size = (f(e, "size", cx) * cx.px_scale).max(1.0);
            let border = f(e, "border", cx) * cx.px_scale;
            let col = color(e, "color", cx);
            let op = f(e, "opacity", cx) / 100.0;
            let lc = dec([col[0], col[1], col[2]]);
            let w = img.w;
            let (ox, oy) = (img.w as f32 / 2.0, img.h as f32 / 2.0);
            img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                for x in 0..w {
                    let gx = ((x as f32 - ox).rem_euclid(size)).min(size - (x as f32 - ox).rem_euclid(size));
                    let gy = ((y as f32 - oy).rem_euclid(size)).min(size - (y as f32 - oy).rem_euclid(size));
                    let a = ((border * 0.5 - gx.min(gy) + 0.5).clamp(0.0, 1.0)) * op;
                    if a > 0.0 {
                        let p = &mut row[x * 4..x * 4 + 4];
                        for k in 0..3 {
                            p[k] = lc[k] * a + p[k] * (1.0 - a);
                        }
                        p[3] = a + p[3] * (1.0 - a);
                    }
                }
            });
        }
        "lens_flare" => {
            let c = point(e, "center", cx, img);
            let br = f(e, "brightness", cx) / 100.0;
            let blend = f(e, "blend", cx) / 100.0;
            let (w, h) = (img.w as f64, img.h as f64);
            let (mx, my) = (w / 2.0, h / 2.0);
            let scale = w.max(h);
            let wi = img.w;
            img.px.par_chunks_mut(wi * 4).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                    let d = (px - c.x).hypot(py - c.y) / scale;
                    let mut add = [1.0f32, 0.9, 0.7].map(|k| k * (0.35 * (-d * 18.0).exp() + 0.08 * (-d * 3.0).exp()) as f32);
                    for (i, (t, rad, tint)) in [(0.5, 0.05, [0.4f32, 0.6, 1.0]), (1.3, 0.03, [1.0, 0.5, 0.3]), (1.7, 0.08, [0.4, 1.0, 0.5])].iter().enumerate()
                    {
                        let gx = c.x + (mx - c.x) * 2.0 * t / 2.0 * 2.0;
                        let gy = c.y + (my - c.y) * 2.0 * t / 2.0 * 2.0;
                        let dd = (px - gx).hypot(py - gy) / scale;
                        let ring = (1.0 - ((dd - rad) / 0.01).abs()).max(0.0) as f32 * 0.15 + if dd < *rad { 0.06 } else { 0.0 };
                        let _ = i;
                        for k in 0..3 {
                            add[k] += tint[k] * ring;
                        }
                    }
                    let p = &mut row[x * 4..x * 4 + 4];
                    for k in 0..3 {
                        p[k] += add[k] * br * (1.0 - blend) * p[3].max(0.0);
                    }
                }
            });
        }
        "timecode" | "clip_name" => {
            let (text, family) = if e.effect == "timecode" { (cx.timecode.to_string(), "JetBrains Mono") } else { (cx.clip_name.to_string(), "Inter") };
            let pos = point(e, "position", cx, img);
            let px = (f(e, "size", cx) / 100.0 * img.h as f32 * 0.5).max(6.0);
            let box_alpha = if e.effect == "timecode" { (f(e, "opacity", cx) / 100.0).clamp(0.0, 1.0) * 0.8 } else { 0.8 };
            crate::graphics::burn_text(img, &text, family, pos, px, box_alpha);
        }
        _ => {}
    }
}

/// Fill an opaque generated colour over the image at `op` opacity (Generate category).
pub(crate) fn fill_over(img: &mut Image, op: f32, f: impl Fn(f32, f32) -> [f32; 3] + Sync) {
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let c = f(x as f32 + 0.5, y as f32 + 0.5);
            let p = &mut row[x * 4..x * 4 + 4];
            for k in 0..3 {
                p[k] = c[k] * op + p[k] * (1.0 - op);
            }
            p[3] = op + p[3] * (1.0 - op);
        }
    });
}

pub(crate) fn warp(img: &mut Image, f: impl Fn(f64, f64) -> (f64, f64) + Sync) {
    warp_opt(img, |x, y| Some(f(x, y)));
}

/// FX-071: the sample maps of the warp distortions (output pixel → the input point it shows),
/// shared by their renders and by the effect point rings, which also need the inverse
/// ([`Warp::unsample`]: where an input point ends up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Warp {
    Twirl {
        c: Vec2,
        ang: f64,
        rad: f64,
    },
    WaveWarp {
        ux: f64,
        uy: f64,
        hgt: f64,
        wid: f64,
        phase: f64,
    },
    Lens {
        cx: f64,
        cy: f64,
        k: f64,
        norm: f64,
    },
    Spherize {
        c: Vec2,
        r: f64,
    },
    /// Magnify's lens (fully covering, opacity ≥ 50 %): `square` = square shape.
    Magnify {
        c: Vec2,
        m: f64,
        r: f64,
        square: bool,
    },
    /// Turbulent Displace's fractal-noise displacement (`kind` = Displacement menu index,
    /// `pin` = Pinning, `ev` = evolution offsets, `size` / `off` in working pixels).
    Turbulent {
        kind: u32,
        amount: f32,
        size: f32,
        off: (f32, f32),
        cplx: f32,
        seed: u64,
        ev: (f32, f32, f32),
        pin: u32,
        wh: (f32, f32),
    },
}

impl Warp {
    /// The warp of effect `e` on a `w`×`h` working image (None: not a warp, or it does nothing).
    pub fn of(e: &EffectInstance, cx: &FxCtx, w: usize, h: usize) -> Option<Warp> {
        let img = Image { w, h, px: Vec::new() };
        Some(match e.effect.as_str() {
            "twirl" | "twirl_legacy" => Warp::Twirl {
                c: point(e, "center", cx, &img),
                ang: (f(e, "angle", cx) as f64).to_radians(),
                rad: f(e, "radius", cx) as f64 / 100.0 * (w.min(h) as f64),
            },
            "wave_warp" => {
                let dir = (f(e, "direction", cx) as f64).to_radians();
                Warp::WaveWarp {
                    ux: dir.sin(),
                    uy: -dir.cos(),
                    hgt: f(e, "height", cx) as f64 * cx.px_scale as f64,
                    wid: (f(e, "width", cx) as f64 * cx.px_scale as f64).max(1.0),
                    phase: cx.seconds * f(e, "speed", cx) as f64 * std::f64::consts::TAU,
                }
            }
            "lens_distortion" => Warp::Lens {
                cx: w as f64 / 2.0 + f(e, "h_decentering", cx) as f64 / 100.0 * w as f64 / 2.0,
                cy: h as f64 / 2.0 + f(e, "v_decentering", cx) as f64 / 100.0 * h as f64 / 2.0,
                k: f(e, "curvature", cx) as f64 / 100.0,
                norm: (w as f64 / 2.0).hypot(h as f64 / 2.0),
            },
            "spherize" => {
                let r = (f(e, "radius", cx) * cx.px_scale) as f64;
                if r < 0.5 {
                    return None;
                }
                Warp::Spherize { c: crate::vfx::pv(e, "center", cx, &img), r }
            }
            "magnify" | "magnify_legacy" => {
                if f(e, "opacity", cx) < 50.0 {
                    return None;
                }
                let c = crate::vfx::pv(e, "center", cx, &img);
                Warp::Magnify {
                    c,
                    m: (f(e, "magnification", cx) / 100.0).max(0.01) as f64,
                    r: (f(e, "size", cx) * cx.px_scale) as f64,
                    square: choice(e, "shape") == 1,
                }
            }
            "turbulent_displace" => {
                use crate::vfx::{bv, chv, fv, pv};
                let kind = chv(e, "displacement");
                let amount = fv(e, "amount", cx) * cx.px_scale;
                if amount.abs() < 1e-4 {
                    return None;
                }
                let size = (fv(e, "size", cx) * cx.px_scale).max(0.5);
                let o = pv(e, "offset", cx, &img);
                let mut cplx = fv(e, "complexity", cx).clamp(1.0, 10.0);
                if (3..=5).contains(&kind) {
                    cplx = (cplx * 0.5).max(1.0);
                }
                let evo = fv(e, "evolution", cx) / 360.0;
                let ev = if bv(e, "cycle") {
                    let revs = fv(e, "cycle_revs", cx).max(1.0);
                    let th = (evo.rem_euclid(revs) / revs) * std::f32::consts::TAU;
                    (th.cos() * 0.8, th.sin() * 0.8, 0.0)
                } else {
                    (0.0, 0.0, evo)
                };
                Warp::Turbulent {
                    kind,
                    amount,
                    size,
                    off: (((o.x - w as f64 / 2.0) / size as f64) as f32, ((o.y - h as f64 / 2.0) / size as f64) as f32),
                    cplx,
                    seed: fv(e, "seed", cx).max(0.0) as u64,
                    ev,
                    pin: chv(e, "pinning"),
                    wh: (w as f32, h as f32),
                }
            }
            _ => return None,
        })
    }

    /// The input point output pixel (x, y) shows.
    pub fn sample(&self, x: f64, y: f64) -> (f64, f64) {
        match *self {
            Warp::Twirl { c, ang, rad } => {
                let (dx, dy) = (x - c.x, y - c.y);
                let d = (dx * dx + dy * dy).sqrt();
                if d >= rad {
                    return (x, y);
                }
                let k = 1.0 - d / rad;
                let a = ang * k * k;
                let (s, co) = a.sin_cos();
                (c.x + dx * co - dy * s, c.y + dx * s + dy * co)
            }
            Warp::WaveWarp { ux, uy, hgt, wid, phase } => {
                let along = x * ux + y * uy;
                let off = hgt * (along / wid * std::f64::consts::TAU - phase).sin();
                (x - uy * off, y + ux * off)
            }
            Warp::Lens { cx, cy, k, norm } => {
                let (dx, dy) = ((x - cx) / norm, (y - cy) / norm);
                let r2 = dx * dx + dy * dy;
                let s = 1.0 - k * r2;
                (cx + dx * s * norm, cy + dy * s * norm)
            }
            Warp::Spherize { c, r } => {
                let (dx, dy) = (x - c.x, y - c.y);
                let d = dx.hypot(dy);
                if d >= r || d < 1e-9 {
                    return (x, y);
                }
                let n = d / r;
                let k = 1.0 - 0.5 * (1.0 - n * n).sqrt();
                (c.x + dx * k, c.y + dy * k)
            }
            Warp::Magnify { c, m, r, square } => {
                let (dx, dy) = (x - c.x, y - c.y);
                if (if square { dx.abs().max(dy.abs()) } else { dx.hypot(dy) }) < r { (c.x + dx / m, c.y + dy / m) } else { (x, y) }
            }
            Warp::Turbulent { kind, amount, size, off, cplx, seed, ev, pin, wh: (w, h) } => {
                use crate::vfx::{fbm, smoothstep};
                let n = |x: f32, y: f32, ch: f32| fbm(x + ev.0 + ch * 31.7, y + ev.1, ev.2 + ch * 3.1, cplx, seed);
                let (u, v) = (x as f32 / size + off.0, y as f32 / size + off.1);
                let (dx, dy) = match kind {
                    0 | 3 => (n(u, v, 0.0), n(u, v, 1.0)),
                    1 | 4 | 2 | 5 => {
                        let eps = 0.05;
                        let gx = (n(u + eps, v, 0.0) - n(u - eps, v, 0.0)) / (2.0 * eps);
                        let gy = (n(u, v + eps, 0.0) - n(u, v - eps, 0.0)) / (2.0 * eps);
                        if kind == 1 || kind == 4 { (gx * 0.3, gy * 0.3) } else { (-gy * 0.3, gx * 0.3) }
                    }
                    6 => (0.0, n(u, v, 0.0)),
                    7 => (n(u, v, 0.0), 0.0),
                    _ => {
                        let q = n(u, v, 0.0);
                        (q, q)
                    }
                };
                let (px, py) = (x as f32, y as f32);
                let edge = |d: f32, len: f32| smoothstep(1.0, (len * 0.1).max(2.0), d);
                let (kx, ky) = match pin {
                    1 => {
                        let k = edge(px.min(w - px), w).min(edge(py.min(h - py), h));
                        (k, k)
                    }
                    2 => {
                        let k = edge(px.min(w - px), w);
                        (k, k)
                    }
                    3 => {
                        let k = edge(py.min(h - py), h);
                        (k, k)
                    }
                    _ => (1.0, 1.0),
                };
                (x - (dx * amount * kx) as f64, y - (dy * amount * ky) as f64)
            }
        }
    }

    /// Where input point (x, y) shows in the output (the inverse of [`sample`](Self::sample)):
    /// exact for Twirl and Magnify, Newton steps otherwise. None if it doesn't converge (a fold).
    pub fn unsample(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        match *self {
            // twirl keeps the distance to the centre: turn back by that distance's angle
            Warp::Twirl { c, ang, rad } => {
                let (dx, dy) = (x - c.x, y - c.y);
                let d = (dx * dx + dy * dy).sqrt();
                if d >= rad {
                    return Some((x, y));
                }
                let k = 1.0 - d / rad;
                let (s, co) = (-ang * k * k).sin_cos();
                return Some((c.x + dx * co - dy * s, c.y + dx * s + dy * co));
            }
            // a point the lens covers without showing it (between r / m and r) is nowhere
            Warp::Magnify { c, m, r, square } => {
                let d = |dx: f64, dy: f64| if square { dx.abs().max(dy.abs()) } else { dx.hypot(dy) };
                let (dx, dy) = (x - c.x, y - c.y);
                return if d(dx, dy) * m < r {
                    Some((c.x + dx * m, c.y + dy * m))
                } else if d(dx, dy) < r {
                    None
                } else {
                    Some((x, y))
                };
            }
            _ => {}
        }
        // ponytail: 2-D Newton with a finite-difference Jacobian from the point itself; a warp
        // strong enough to fold the picture may land on one of its copies or give up
        let (mut qx, mut qy) = (x, y);
        for _ in 0..60 {
            let (sx, sy) = self.sample(qx, qy);
            let (rx, ry) = (sx - x, sy - y);
            if rx.hypot(ry) < 1e-4 {
                return Some((qx, qy));
            }
            let h = 1e-3;
            let (ax, ay) = self.sample(qx + h, qy);
            let (bx, by) = self.sample(qx, qy + h);
            let (j00, j10, j01, j11) = ((ax - sx) / h, (ay - sy) / h, (bx - sx) / h, (by - sy) / h);
            let det = j00 * j11 - j01 * j10;
            if !det.is_finite() || det.abs() < 1e-9 {
                return None;
            }
            qx -= (j11 * rx - j01 * ry) / det;
            qy -= (j00 * ry - j10 * rx) / det;
        }
        None
    }
}

/// FX-071: Basic 3D's plane as a homography from input (layer) pixels to output pixels on a
/// `w`×`h` image: the forward map of the render's ray cast (same swivel / tilt / distance / focal
/// length), for the effect point rings.
pub(crate) fn basic_3d_homography(e: &EffectInstance, cx: &FxCtx, w: usize, h: usize) -> [f64; 9] {
    let (ss, cs) = (f(e, "swivel", cx) as f64).to_radians().sin_cos();
    let (st, ct) = (f(e, "tilt", cx) as f64).to_radians().sin_cos();
    let (w, h) = (w as f64, h as f64);
    let focal = w.max(h) * 1.2;
    let z0 = focal + f(e, "distance", cx) as f64 * 10.0;
    // plane point of input (x, y): (x - w/2) u + (y - h/2) v + (0, 0, z0); projected with `focal`
    let (u, v) = ([cs, 0.0, -ss], [ss * st, ct, cs * st]);
    let row = |k: usize, c: f64| [u[k], v[k], c - u[k] * w / 2.0 - v[k] * h / 2.0];
    let (x, y, z) = (row(0, 0.0), row(1, 0.0), row(2, z0));
    [
        focal * x[0] + w / 2.0 * z[0],
        focal * x[1] + w / 2.0 * z[1],
        focal * x[2] + w / 2.0 * z[2],
        focal * y[0] + h / 2.0 * z[0],
        focal * y[1] + h / 2.0 * z[1],
        focal * y[2] + h / 2.0 * z[2],
        z[0],
        z[1],
        z[2],
    ]
}

pub(crate) fn warp_opt(img: &mut Image, f: impl Fn(f64, f64) -> Option<(f64, f64)> + Sync) {
    let src = img.clone();
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let p = match f(x as f64 + 0.5, y as f64 + 0.5) {
                Some((u, v)) => src.sample_bilinear(u as f32, v as f32),
                None => [0.0; 4],
            };
            row[x * 4..x * 4 + 4].copy_from_slice(&p);
        }
    });
}

pub(crate) fn crop(img: &mut Image, l: f32, t: f32, r: f32, b: f32, feather: f32) {
    let (w, h) = (img.w as f32, img.h as f32);
    crop_px(img, l * w, w * (1.0 - r), t * h, h * (1.0 - b), feather.max(0.0));
}

/// Fade alpha towards the edges of the rectangle x0..x1 × y0..y1 (working pixels): over `fe`
/// pixels inside it, or a half-pixel antialiased edge when `fe` is 0.
pub(crate) fn crop_px(img: &mut Image, x0: f32, x1: f32, y0: f32, y1: f32, fe: f32) {
    let wi = img.w;
    img.px.par_chunks_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let py = y as f32 + 0.5;
        for x in 0..wi {
            let px = x as f32 + 0.5;
            let d = (px - x0).min(x1 - px).min(py - y0).min(y1 - py);
            let a = if fe > 0.0 { (d / fe).clamp(0.0, 1.0) } else { (d + 0.5).clamp(0.0, 1.0) };
            if a < 1.0 {
                for v in &mut row[x * 4..x * 4 + 4] {
                    *v *= a;
                }
            }
        }
    });
}

pub(crate) fn key(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let ultra = e.effect == "chroma_key";
    let hi = cx.unclamped;
    let kc = if ultra { color(e, "key_color", cx) } else { color(e, "color", cx) };
    let kycc = assembly_color::rgb_to_ycbcr(kc[0], kc[1], kc[2], assembly_color::Matrix::Bt709);
    let (tol, soft, spill, output) = if ultra {
        let tol = 0.05 + f(e, "tolerance", cx) / 100.0 * 0.25 + f(e, "transparency", cx) / 100.0 * 0.05;
        (tol, 0.05 + f(e, "soften", cx) / 100.0 * 0.2 + f(e, "pedestal", cx) / 100.0 * 0.05, f(e, "spill", cx) / 100.0, choice(e, "output"))
    } else {
        (f(e, "tolerance", cx) / 255.0 * 0.6 + 0.01, f(e, "feather", cx) / 50.0 * 0.2 + 0.01, 0.0, 0)
    };
    let dom = if kc[1] >= kc[0] && kc[1] >= kc[2] {
        1
    } else if kc[2] >= kc[0] {
        2
    } else {
        0
    };
    img.px.par_chunks_mut(4).for_each(|p| {
        if p[3] <= 0.0 {
            return;
        }
        let c = enc([p[0] / p[3], p[1] / p[3], p[2] / p[3]]);
        let ycc = assembly_color::rgb_to_ycbcr(c[0], c[1], c[2], assembly_color::Matrix::Bt709);
        let d = ((ycc[1] - kycc[1]).powi(2) + (ycc[2] - kycc[2]).powi(2)).sqrt() + (ycc[0] - kycc[0]).abs() * 0.15;
        let alpha = ((d - tol) / soft).clamp(0.0, 1.0);
        let mut o = c;
        if spill > 0.0 {
            let others = (o[(dom + 1) % 3] + o[(dom + 2) % 3]) / 2.0;
            if o[dom] > others {
                o[dom] -= (o[dom] - others) * spill;
            }
        }
        let a = p[3] * alpha;
        let lo = dec_u(o, hi);
        match output {
            1 => {
                p.copy_from_slice(&[alpha * p[3], alpha * p[3], alpha * p[3], p[3]]);
            }
            _ => {
                p[0] = lo[0] * a;
                p[1] = lo[1] * a;
                p[2] = lo[2] * a;
                p[3] = a;
            }
        }
    });
}

/// The grading signal of the effect's section: HDR White (`white_id`) applies in HDR working
/// spaces only.
fn grade_space(e: &EffectInstance, cx: &FxCtx, white_id: &str) -> GradeSpace {
    match GradeSpace::new(cx.working, f(e, white_id, cx)) {
        GradeSpace::Sdr if cx.unclamped => GradeSpace::SdrFloat,
        gs => gs,
    }
}

/// Run `f` on a grading signal that may exceed 1 (HDR highlights above HDR White) by scaling it
/// into 0…1 first and back afterwards, so operations defined on 0…1 (LUTs, HSL) keep the
/// highlights instead of clipping them. SDR signals are clamped as before.
#[inline]
fn within_unit(v: [f32; 3], hdr: bool, f: impl Fn([f32; 3]) -> [f32; 3]) -> [f32; 3] {
    if !hdr {
        return f(v.map(|q| q.clamp(0.0, 1.0)));
    }
    let m = v[0].max(v[1]).max(v[2]).max(1.0);
    let o = f(v.map(|q| (q / m).max(0.0)));
    o.map(|q| q * m)
}

/// The colour grade's first pass (Basic Correction, Creative tone, Vignette), its parameters evaluated.
/// [`color_grade`] runs [`LumetriTone::px`] per pixel; the GPU effect stage
/// (`gpufx::FxOp::ColorGrade`) runs the same numbers in WGSL.
#[derive(Clone, Debug, PartialEq)]
pub struct LumetriTone {
    pub gs: GradeSpace,
    /// White balance gains and exposure, in linear light.
    pub gains: [f32; 3],
    pub exposure: f32,
    /// Blacks / whites endpoints.
    pub b0: f32,
    pub w0: f32,
    pub sh: f32,
    pub hl: f32,
    pub contrast: f32,
    pub specular: f32,
    pub faded: f32,
    pub creative_on: bool,
    pub st: [f32; 3],
    pub ht: [f32; 3],
    pub tbal: f32,
    pub sat: f32,
    pub vib: f32,
    pub va: f32,
    pub vmid: f32,
    pub vfeather: f32,
    /// Vignette shape: x stretch, superellipse exponent, corner normaliser.
    pub vsx: f32,
    pub vp: f32,
    pub vnorm: f32,
    /// Working image size (the vignette's frame).
    pub w: f32,
    pub h: f32,
}

impl LumetriTone {
    pub fn eval(e: &EffectInstance, cx: &FxCtx, w: usize, h: usize) -> Self {
        let (basic_on, creative_on, vignette_on) = (on(e, "basic_on"), on(e, "creative_on"), on(e, "vignette_on"));
        let bf = |id: &str| if basic_on { f(e, id, cx) } else { 0.0 };
        // HDR: the sliders work on the PQ / HLG signal normalised to HDR White (cd/m²)
        let gs = grade_space(e, cx, "hdr_white");
        let specular = if gs.is_hdr() { bf("hdr_specular") / 100.0 } else { 0.0 };
        let temp = bf("temperature") / 100.0;
        let tint = bf("tint") / 100.0;
        let exposure = 2f32.powf(bf("exposure"));
        let bl = bf("blacks") / 100.0;
        let wh = bf("whites") / 100.0;
        let sat = if basic_on { f(e, "saturation", cx) / 100.0 } else { 1.0 } * if creative_on { f(e, "creative_sat", cx) / 100.0 } else { 1.0 };
        let (st, ht) = (color(e, "shadow_tint", cx), color(e, "highlight_tint", cx));
        let vround = f(e, "vignette_roundness", cx) / 100.0;
        let (w, h) = (w as f32, h as f32);
        let aspect = w / h;
        // Vignette shape: 0 follows the frame (an ellipse), +100 is a circle, -100 a rounded
        // rectangle (superellipse exponent 2 → 8). Normalised so the frame corner is distance 1.
        let vsx = if vround > 0.0 { aspect.powf(vround) } else { 1.0 };
        let vp = 2.0 + 6.0 * (-vround).clamp(0.0, 1.0);
        let vnorm = vdist(vp, vsx, 1.0).max(1e-6);
        LumetriTone {
            gs,
            gains: [1.0 + 0.35 * temp, 1.0 - 0.3 * tint, 1.0 - 0.35 * temp],
            exposure,
            b0: -bl * 0.15,
            w0: 1.0 - wh * 0.15,
            sh: bf("shadows") / 100.0,
            hl: bf("highlights") / 100.0,
            contrast: bf("contrast") / 100.0,
            specular,
            faded: if creative_on { f(e, "faded_film", cx) / 100.0 } else { 0.0 },
            creative_on,
            st: [st[0], st[1], st[2]],
            ht: [ht[0], ht[1], ht[2]],
            // Tint Balance moves the split between the shadow and highlight tints (+: more highlight tint)
            tbal: if creative_on { f(e, "tint_balance", cx) / 100.0 } else { 0.0 },
            sat,
            vib: if creative_on { f(e, "vibrance", cx) / 100.0 } else { 0.0 },
            va: if vignette_on { f(e, "vignette_amount", cx) } else { 0.0 },
            vmid: f(e, "vignette_midpoint", cx) / 100.0,
            vfeather: f(e, "vignette_feather", cx) / 100.0,
            vsx,
            vp,
            vnorm,
            w,
            h,
        }
    }

    /// One pixel (straight working colour, already through the Input LUT) at (x, y).
    #[inline]
    pub fn px(&self, c: [f32; 3], x: usize, y: usize) -> [f32; 3] {
        let hdr = self.gs.is_hdr();
        let (sh, hl, contrast, specular, faded, va) = (self.sh, self.hl, self.contrast, self.specular, self.faded, self.va);
        // white balance + exposure in linear light
        let (g, ex) = (self.gains, self.exposure);
        let lin = [c[0] * g[0] * ex, c[1] * g[1] * ex, c[2] * g[2] * ex];
        let mut v = self.gs.encode(lin);
        // whites / blacks: endpoints
        let (b0, w0) = (self.b0, self.w0);
        v = v.map(|q| (q - b0) / (w0 - b0).max(1e-3));
        // highlights / shadows: luma-weighted lift/compress, hue preserving
        let l = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
        let ws = (1.0 - l).clamp(0.0, 1.0).powi(3);
        let whl = l.clamp(0.0, 1.0).powi(3);
        let nl = (l + sh * 0.35 * ws + hl * 0.35 * whl).max(0.0);
        if l > 1e-5 {
            let k = nl / l;
            v = v.map(|q| q * k);
        }
        // contrast: smooth S-curve around mid grey (HDR: over 0 … HDR White; speculars above it
        // keep their distance from white)
        if contrast.abs() > 1e-4 {
            let k = 1.0 + contrast;
            v = v.map(|q| {
                if hdr && q > 1.0 {
                    return q;
                }
                let q = q.clamp(0.0, 1.0);
                let s = q * q * (3.0 - 2.0 * q);
                if k >= 1.0 { q + (s - q) * (k - 1.0) } else { 0.5 + (q - 0.5) * k }
            });
        }
        // HDR Specular: brightness of the highlights above HDR White
        if specular.abs() > 1e-4 {
            v = v.map(|q| if q > 1.0 { 1.0 + (q - 1.0) * (1.0 + specular).max(0.0) } else { q });
        }
        // faded film: lift blacks and compress
        if faded > 0.0 {
            v = v.map(|q| q * (1.0 - 0.25 * faded) + 0.12 * faded);
        }
        // split tone
        if self.creative_on {
            let (st, ht) = (self.st, self.ht);
            let l2 = (0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2] + 0.5 * self.tbal).clamp(0.0, 1.0);
            for k in 0..3 {
                v[k] += (st[k] - 0.5) * 0.3 * (1.0 - l2) + (ht[k] - 0.5) * 0.3 * l2;
            }
        }
        // saturation & vibrance
        let l3 = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
        let cur_sat = v[0].max(v[1]).max(v[2]) - v[0].min(v[1]).min(v[2]);
        let s = self.sat * (1.0 + self.vib * (1.0 - cur_sat.clamp(0.0, 1.0)));
        v = v.map(|q| l3 + (q - l3) * s);
        // vignette
        if va.abs() > 1e-4 {
            let nx = (x as f32 / self.w - 0.5) * 2.0 * self.vsx;
            let ny = (y as f32 / self.h - 0.5) * 2.0;
            let d = vdist(self.vp, nx, ny) / self.vnorm;
            let edge = ((d - self.vmid * 0.9) / (self.vfeather.max(0.01) * 0.9)).clamp(0.0, 1.0);
            let e2 = edge * edge * (3.0 - 2.0 * edge);
            let k = 1.0 + va * 0.2 * e2;
            v = v.map(|q| if va < 0.0 { q * k.max(0.0) } else { q + (1.0 - q) * (k - 1.0) });
        }
        self.gs.decode(v)
    }
}

/// The vignette's superellipse distance of exponent `p`.
#[inline]
fn vdist(p: f32, a: f32, b: f32) -> f32 {
    (a.abs().powf(p) + b.abs().powf(p)).powf(1.0 / p)
}

/// Whether the colour grade's Creative ▸ Sharpen runs.
pub(crate) fn lumetri_sharpen(e: &EffectInstance, cx: &FxCtx) -> f32 {
    if on(e, "creative_on") { f(e, "sharpen", cx) / 100.0 } else { 0.0 }
}

/// The colour grade parts the GPU effect stage does not run: every HDR working space. False:
/// [`LumetriTone`], [`LumetriGrade`] (with the Input and Look LUTs, [`lumetri_luts`]),
/// [`LumetriHsl`] (with its Refine and Correction ▸ Sharpen, [`HslRefine`]) and Sharpen are the
/// whole effect.
pub(crate) fn lumetri_needs_cpu(e: &EffectInstance, cx: &FxCtx) -> bool {
    grade_space(e, cx, "hdr_white").is_hdr()
}

/// The colour grade's Creative ▸ Sharpen as an unsharp mask (radius, amount), None when it is off.
pub(crate) fn lumetri_sharpen_mask(e: &EffectInstance, cx: &FxCtx) -> Option<(f32, f32)> {
    let sharpen = lumetri_sharpen(e, cx);
    (sharpen.abs() > 1e-3).then(|| (1.2 * cx.px_scale.max(0.35), sharpen.max(-1.0)))
}

/// The colour grade's Input LUT (Basic Correction) and Creative ▸ Look LUT, resolved (None: unset, its
/// section off, or not found).
pub(crate) fn lumetri_luts(e: &EffectInstance, cx: &FxCtx) -> (Option<Arc<assembly_color::Lut>>, Option<Arc<assembly_color::Lut>>) {
    let lut = |sec: &str, id: &str| if on(e, sec) { crate::luts::resolve(cx.project, text(e, id)) } else { None };
    (lut("basic_on", "input_lut"), lut("creative_on", "look_lut"))
}

/// The Input LUT step that precedes [`LumetriTone::px`].
#[inline]
pub(crate) fn lumetri_input_lut(gs: GradeSpace, c: [f32; 3], l: &assembly_color::Lut) -> [f32; 3] {
    gs.decode(within_unit(gs.encode(c), gs.is_hdr(), |v| l.apply(v)))
}

fn lumetri(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let (input_lut, look_lut) = lumetri_luts(e, cx);
    let tone = LumetriTone::eval(e, cx, img.w, img.h);
    let gs = tone.gs;
    img.map_rgb(|c, x, y| {
        let c = match &input_lut {
            Some(l) => lumetri_input_lut(gs, c, l),
            None => c,
        };
        tone.px(c, x, y)
    });
    if let Some(grade) = LumetriGrade::eval(e, cx, look_lut.is_some()) {
        img.map_rgb(|c, _, _| grade.px(c, look_lut.as_deref()));
    }
    hsl_secondary(img, e, cx);
    if let Some((radius, amount)) = lumetri_sharpen_mask(e, cx) {
        unsharp(img, radius, amount, 0.0);
    }
}

// ---------- blur kernels ----------

/// Box radii for an n-pass box blur approximating a Gaussian of sigma (Kovesi / Wells).
fn boxes_for_gauss(sigma: f32, n: usize) -> Vec<usize> {
    let wideal = ((12.0 * sigma * sigma / n as f32) + 1.0).sqrt();
    let mut wl = wideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let mideal = (12.0 * sigma * sigma - (n as i32 * wl * wl) as f32 - 4.0 * n as f32 * wl as f32 - 3.0 * n as f32) / (-4.0 * wl as f32 - 4.0);
    let m = mideal.round() as i32;
    (0..n as i32).map(|i| (((if i < m { wl } else { wu }) - 1) / 2).max(0) as usize).collect()
}

fn box_rows(px: &mut [f32], w: usize, r: usize, repeat: bool) {
    if r == 0 {
        return;
    }
    px.par_chunks_mut(w * 4).for_each_init(
        || vec![0f32; w * 4],
        |tmp, row| {
            tmp.copy_from_slice(row);
            let inv = 1.0 / (2 * r + 1) as f32;
            let fetch = |i: isize| -> usize { if repeat { i.clamp(0, w as isize - 1) as usize } else { i as usize } };
            let mut acc = [0f32; 4];
            for i in -(r as isize)..=(r as isize) {
                if repeat || (i >= 0 && (i as usize) < w) {
                    let j = fetch(i);
                    for k in 0..4 {
                        acc[k] += tmp[j * 4 + k];
                    }
                }
            }
            for x in 0..w {
                for k in 0..4 {
                    row[x * 4 + k] = acc[k] * inv;
                }
                let out_i = x as isize - r as isize;
                let in_i = x as isize + r as isize + 1;
                if repeat || out_i >= 0 {
                    let j = fetch(out_i);
                    for k in 0..4 {
                        acc[k] -= tmp[j * 4 + k];
                    }
                }
                if repeat || (in_i as usize) < w {
                    let j = fetch(in_i);
                    for k in 0..4 {
                        acc[k] += tmp[j * 4 + k];
                    }
                }
            }
        },
    );
}

fn transpose(img: &Image) -> Image {
    let (w, h) = (img.w, img.h);
    let mut out = Image::new(h, w);
    const B: usize = 32;
    out.px.par_chunks_mut(h * 4 * B).enumerate().for_each(|(bi, chunk)| {
        let x0 = bi * B;
        let rows = chunk.len() / (h * 4);
        for y in 0..h {
            for dx in 0..rows {
                let x = x0 + dx;
                let s = (y * w + x) * 4;
                let d = (dx * h + y) * 4;
                chunk[d..d + 4].copy_from_slice(&img.px[s..s + 4]);
            }
        }
    });
    out
}

/// Gaussian blur via 3 box passes per axis (O(1) per pixel for any radius).
pub fn gaussian(img: &mut Image, sigma_x: f32, sigma_y: f32, repeat_edge: bool) {
    let (rx, ry) = gaussian_boxes(img.w, img.h, sigma_x, sigma_y);
    box_blur(img, &rx, &ry, repeat_edge);
}

/// The box radii [`gaussian`] runs on a `w`×`h` image, per axis (empty: that axis is untouched).
pub(crate) fn gaussian_boxes(w: usize, h: usize, sigma_x: f32, sigma_y: f32) -> (Vec<u32>, Vec<u32>) {
    // beyond a few image sizes every radius gives the same (flat) result; cap to keep box sizes sane
    let sigma_x = if sigma_x.is_finite() { sigma_x.min(w.max(8) as f32 * 2.0) } else { 0.0 };
    let sigma_y = if sigma_y.is_finite() { sigma_y.min(h.max(8) as f32 * 2.0) } else { 0.0 };
    let radii = |s: f32| if s > 0.3 { boxes_for_gauss(s, 3).into_iter().map(|r| r.min(u32::MAX as usize) as u32).collect() } else { Vec::new() };
    (radii(sigma_x), radii(sigma_y))
}

/// Box passes of radii `rx` along rows, then `ry` along columns.
pub(crate) fn box_blur(img: &mut Image, rx: &[u32], ry: &[u32], repeat_edge: bool) {
    for r in rx {
        box_rows(&mut img.px, img.w, *r as usize, repeat_edge);
    }
    if !ry.is_empty() {
        let mut t = transpose(img);
        for r in ry {
            box_rows(&mut t.px, t.w, *r as usize, repeat_edge);
        }
        *img = transpose(&t);
    }
}

pub(crate) fn unsharp(img: &mut Image, radius: f32, amount: f32, threshold: f32) {
    let (rx, ry) = gaussian_boxes(img.w, img.h, radius, radius);
    unsharp_boxes(img, &rx, &ry, amount, threshold);
}

/// Unsharp mask against a repeat-edge box-Gaussian of radii `rx` / `ry`.
pub(crate) fn unsharp_boxes(img: &mut Image, rx: &[u32], ry: &[u32], amount: f32, threshold: f32) {
    let mut blurred = img.clone();
    box_blur(&mut blurred, rx, ry, true);
    img.px.par_chunks_mut(4).zip(blurred.px.par_chunks(4)).for_each(|(p, bq)| {
        for k in 0..3 {
            let d = p[k] - bq[k];
            if d.abs() >= threshold * p[3] {
                p[k] = (p[k] + d * amount).clamp(0.0, p[3].max(p[k] + d * amount).max(0.0));
                p[k] = p[k].max(0.0);
            }
        }
    });
}

/// Average of `steps` edge-clamped bilinear taps along (dx, dy), centred on each pixel (no-op
/// below 2 steps).
pub(crate) fn directional_taps(img: &mut Image, dx: f32, dy: f32, steps: usize) {
    if steps < 2 {
        return;
    }
    let src = img.clone();
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = [0f32; 4];
            for s in 0..steps {
                let t = s as f32 / (steps - 1) as f32 - 0.5;
                let p = src.sample_bilinear_clamped(x as f32 + 0.5 + dx * t, y as f32 + 0.5 + dy * t);
                for k in 0..4 {
                    acc[k] += p[k];
                }
            }
            for k in 0..4 {
                row[x * 4 + k] = acc[k] / steps as f32;
            }
        }
    });
}

pub(crate) fn median(img: &mut Image, r: isize) {
    let src = img.clone();
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each_init(Vec::new, |buf: &mut Vec<f32>, (y, row)| {
        for x in 0..w {
            for k in 0..4 {
                buf.clear();
                for dy in -r..=r {
                    for dx in -r..=r {
                        buf.push(src.get_clamped(x as isize + dx, y as isize + dy)[k]);
                    }
                }
                let mid = buf.len() / 2;
                buf.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                row[x * 4 + k] = buf[mid];
            }
        }
    });
}

pub(crate) fn mosaic(img: &mut Image, bx: usize, by: usize) {
    let (w, h) = (img.w, img.h);
    let bw = (w as f32 / bx as f32).max(1.0);
    let bh = (h as f32 / by as f32).max(1.0);
    let src = img.clone();
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let cy = ((y as f32 / bh).floor() + 0.5) * bh;
        for x in 0..w {
            let cxp = ((x as f32 / bw).floor() + 0.5) * bw;
            let p = src.sample_bilinear_clamped(cxp, cy);
            row[x * 4..x * 4 + 4].copy_from_slice(&p);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::find_effect;

    fn cx() -> FxCtx<'static> {
        FxCtx {
            t: Tick::ZERO,
            px_scale: 1.0,
            seconds: 0.0,
            timecode: "00:00:01:00",
            clip_name: "x",
            project: None,
            env: None,
            working: assembly_color::WorkingSpace::Rec709,
            unclamped: false,
        }
    }

    /// FX-078: Transform's Shutter Angle (Use Composition's Shutter Angle off) smears an animated
    /// move over the open shutter; checked / 0° / a static transform stay sharp and GPU-able.
    #[test]
    fn transform_shutter_angle_blurs_animated_motion() {
        // a 4 px white bar on black, moved 240 px per second = 10 px per 24 fps frame
        let (w, h) = (96, 16);
        let src = Image { w, h, px: (0..w * h).flat_map(|i| if (46..50).contains(&(i % w)) { [1.0f32; 4] } else { [0.0, 0.0, 0.0, 1.0] }).collect() };
        let mut e = find_effect("transform").unwrap().instance();
        let pos = e.params.get_mut("position").unwrap();
        pos.put_keyframe(Tick::ZERO, ParamValue::Vec2(Vec2::new(48.0, 8.0)));
        pos.put_keyframe(Tick::from_seconds_f64(1.0), ParamValue::Vec2(Vec2::new(288.0, 8.0)));
        let cx = FxCtx { t: Tick::from_seconds_f64(0.05), ..cx() };
        let lit = |img: &Image| (0..w).filter(|&x| img.get(x, 8)[0] > 0.02).count();
        let render = |e: &EffectInstance| {
            let mut img = src.clone();
            apply(&mut img, e, &cx);
            img
        };
        let sharp = render(&e);
        assert!(crate::gpufx::FxOp::eval(&e, &cx, w, h).is_some(), "checked: a plain GPU resample");
        e.params.get_mut("use_comp_shutter").unwrap().value = ParamValue::Bool(false);
        assert_eq!(render(&e).px, sharp.px, "0°: no blur");
        e.params.get_mut("shutter_angle").unwrap().value = ParamValue::Float(360.0);
        let blur = render(&e);
        assert!(crate::gpufx::FxOp::eval(&e, &cx, w, h).is_none(), "blurred: CPU");
        assert!(lit(&blur) >= lit(&sharp) + 8, "smeared over ~10 px: {} vs {}", lit(&blur), lit(&sharp));
        let peak = |img: &Image| (0..w).map(|x| img.get(x, 8)[0]).fold(0.0f32, f32::max);
        assert!(peak(&blur) < 0.7 && peak(&sharp) > 0.99, "peak {}", peak(&blur));
        // energy kept: same total brightness
        let sum = |img: &Image| (0..w).map(|x| img.get(x, 8)[0]).sum::<f32>();
        assert!((sum(&blur) - sum(&sharp)).abs() < 0.5, "{} vs {}", sum(&blur), sum(&sharp));
        let half = {
            e.params.get_mut("shutter_angle").unwrap().value = ParamValue::Float(180.0);
            lit(&render(&e))
        };
        assert!(half > lit(&sharp) && half < lit(&blur), "180° blurs half as far: {half}");
        // static transform: nothing to blur
        let mut st = find_effect("transform").unwrap().instance();
        st.params.get_mut("use_comp_shutter").unwrap().value = ParamValue::Bool(false);
        st.params.get_mut("shutter_angle").unwrap().value = ParamValue::Float(360.0);
        assert!(crate::gpufx::FxOp::eval(&st, &cx, w, h).is_some());
    }

    /// The GPU-plan op of a colour grade with Input / Look LUTs, Sharpen or HSL Secondary
    /// (`FxOp::apply`) is the full CPU effect, bit for bit (CLR-086).
    #[test]
    fn lumetri_lut_op_matches_the_cpu_effect() {
        let input = format!("builtin:{}", crate::luts::input_builtins().next().map(|b| b.id.as_str()).unwrap_or(""));
        let look = crate::luts::builtins().iter().find(|b| b.id.starts_with("look-")).map(|b| format!("builtin:{}", b.id)).unwrap_or_default();
        for (k, v) in [
            ("input_lut", ParamValue::Text(input)),
            ("look_lut", ParamValue::Text(look)),
            ("sharpen", ParamValue::Float(45.0)),
            ("hsl_on", ParamValue::Bool(true)),
        ] {
            let mut e = find_effect("color_grade").expect("color_grade").instance();
            if let Some(p) = e.params.get_mut(k) {
                p.value = v;
            }
            if let Some(p) = e.params.get_mut("exposure") {
                p.value = ParamValue::Float(0.5);
            }
            let mut a = Image::new(9, 7);
            for (i, q) in a.px.iter_mut().enumerate() {
                *q = if i % 4 == 3 { 1.0 } else { (i % 13) as f32 / 12.0 };
            }
            let mut b = a.clone();
            lumetri(&mut a, &e, &cx());
            let op = crate::gpufx::FxOp::eval(&e, &cx(), 9, 7).expect("GPU op");
            assert!(op.gpu_ok(), "{k}");
            op.apply(&mut b);
            assert_eq!(a.px, b.px, "{k}");
        }
    }

    #[test]
    fn every_effect_runs_and_stays_finite() {
        for def in assembly_project::effect_defs() {
            if def.kind != assembly_project::EffectKind::Video || def.intrinsic {
                continue;
            }
            let mut img = Image::filled(24, 16, [0.2, 0.4, 0.1, 1.0]);
            let mut e = def.instance();
            // push params away from identity so code paths run
            for (id, p) in e.params.iter_mut() {
                if let ParamValue::Float(v) = &mut p.value
                    && let Some(assembly_project::ParamKind::Float { soft_max, .. }) = def.param(id).map(|d| &d.kind)
                {
                    *v = (*v + soft_max * 0.3).min(*soft_max);
                }
            }
            apply(&mut img, &e, &cx());
            assert!(img.px.iter().all(|v| v.is_finite()), "{}", def.id);
        }
    }

    #[test]
    fn gaussian_preserves_mean_and_blurs() {
        let mut img = Image::new(64, 64);
        for y in 28..36 {
            for x in 28..36 {
                let i = (y * 64 + x) * 4;
                img.px[i..i + 4].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
            }
        }
        let sum0: f32 = img.px.iter().sum();
        gaussian(&mut img, 4.0, 4.0, false);
        let sum1: f32 = img.px.iter().sum();
        assert!((sum0 - sum1).abs() / sum0 < 0.02, "{sum0} {sum1}");
        assert!(img.get(32, 32)[0] < 0.9 && img.get(24, 32)[0] > 0.01);
    }

    #[test]
    fn flip_and_crop() {
        let mut img = Image::new(4, 1);
        img.px[0..4].copy_from_slice(&[1.0, 0.0, 0.0, 1.0]);
        apply(&mut img, &find_effect("horizontal_flip").unwrap().instance(), &cx());
        assert_eq!(img.get(3, 0), [1.0, 0.0, 0.0, 1.0]);
        let mut e = find_effect("crop").unwrap().instance();
        e.params.get_mut("right").unwrap().value = ParamValue::Float(50.0);
        apply(&mut img, &e, &cx());
        assert_eq!(img.get(3, 0)[3], 0.0);
    }

    #[test]
    fn identity_lumetri_is_identity() {
        let mut img = Image::filled(8, 8, [0.18, 0.3, 0.05, 1.0]);
        let before = img.clone();
        apply(&mut img, &find_effect("color_grade").unwrap().instance(), &cx());
        for (a, b) in img.px.iter().zip(&before.px) {
            assert!((a - b).abs() < 2e-3, "{a} {b}");
        }
    }
}

/// Monotone cubic (Fritsch–Carlson) interpolation through sorted control points, as a LUT of `n`
/// entries over x ∈ [0, 1]. Monotone curves never overshoot, which keeps tone curves well-behaved.
pub fn curve_lut(points: &[[f32; 2]], n: usize) -> Vec<f32> {
    let mut pts: Vec<[f32; 2]> = points.to_vec();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
    pts.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-6);
    if pts.len() < 2 {
        let y = pts.first().map_or(0.0, |p| p[1]);
        return if pts.is_empty() { (0..n).map(|i| i as f32 / (n - 1) as f32).collect() } else { vec![y; n] };
    }
    let m = pts.len();
    let d: Vec<f32> = (0..m - 1).map(|i| (pts[i + 1][1] - pts[i][1]) / (pts[i + 1][0] - pts[i][0]).max(1e-6)).collect();
    let mut t = vec![0f32; m];
    t[0] = d[0];
    t[m - 1] = d[m - 2];
    for i in 1..m - 1 {
        t[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 };
    }
    for i in 0..m - 1 {
        if d[i].abs() < 1e-9 {
            t[i] = 0.0;
            t[i + 1] = 0.0;
            continue;
        }
        let a = t[i] / d[i];
        let b = t[i + 1] / d[i];
        let h = a * a + b * b;
        if h > 9.0 {
            let k = 3.0 / h.sqrt();
            t[i] = k * a * d[i];
            t[i + 1] = k * b * d[i];
        }
    }
    (0..n)
        .map(|j| {
            let x = j as f32 / (n - 1) as f32;
            if x <= pts[0][0] {
                return pts[0][1];
            }
            if x >= pts[m - 1][0] {
                return pts[m - 1][1];
            }
            let i = pts.partition_point(|p| p[0] <= x) - 1;
            let hh = pts[i + 1][0] - pts[i][0];
            let u = (x - pts[i][0]) / hh;
            let (h00, h10, h01, h11) = (2.0 * u * u * u - 3.0 * u * u + 1.0, u * u * u - 2.0 * u * u + u, -2.0 * u * u * u + 3.0 * u * u, u * u * u - u * u);
            h00 * pts[i][1] + h10 * hh * t[i] + h01 * pts[i + 1][1] + h11 * hh * t[i + 1]
        })
        .collect()
}

/// Periodic (hue) curve: points around the colour wheel, neutral 0.5 where there are none.
fn hue_lut(points: &[[f32; 2]], n: usize) -> Option<Vec<f32>> {
    if points.is_empty() {
        return None;
    }
    // wrap: repeat points one period left and right, then sample 0..1
    let mut ext = Vec::new();
    for off in [-1.0f32, 0.0, 1.0] {
        for p in points {
            ext.push([p[0] + off, p[1]]);
        }
    }
    let lut = curve_lut(&ext.iter().map(|p| [(p[0] + 1.0) / 3.0, p[1]]).collect::<Vec<_>>(), n * 3);
    Some(lut[n..2 * n].to_vec())
}

fn curve_param(e: &EffectInstance, id: &str, cx: &FxCtx) -> Option<Vec<[f32; 2]>> {
    e.param(id).and_then(|p| p.value_at(cx.t).as_curve().map(|c| c.to_vec()))
}

fn is_identity_curve(c: &[[f32; 2]]) -> bool {
    c.iter().all(|p| (p[0] - p[1]).abs() < 1e-4)
}

/// Wheel offset (zero-mean RGB direction for a wheel position).
fn wheel_rgb(v: Vec2) -> [f32; 3] {
    let len = (v.x * v.x + v.y * v.y).sqrt().min(1.0) as f32;
    if len < 1e-5 {
        return [0.0; 3];
    }
    let a = (v.y).atan2(v.x) as f32;
    let tau = std::f32::consts::TAU;
    [a.cos() * len, (a - tau / 3.0).cos() * len, (a + tau / 3.0).cos() * len]
}

/// Looks: our own procedural grades (no third-party LUTs), applied on display-encoded colour.
pub fn apply_look(look: u32, c: [f32; 3]) -> [f32; 3] {
    let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let mix = |a: [f32; 3], b: [f32; 3], k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k];
    let s_curve = |v: f32, k: f32| {
        let x = v.clamp(0.0, 1.0);
        x + (x * x * (3.0 - 2.0 * x) - x) * k
    };
    match look {
        1 => {
            // teal shadows, orange highlights
            let shadow = [0.0, 0.08, 0.1];
            let high = [0.1, 0.04, -0.06];
            let c = [c[0] + shadow[0] * (1.0 - l) + high[0] * l, c[1] + shadow[1] * (1.0 - l) + high[1] * l, c[2] + shadow[2] * (1.0 - l) + high[2] * l];
            c.map(|v| s_curve(v, 0.35))
        }
        2 => {
            let c = [c[0] * 1.06 + 0.02, c[1] * 1.0 + 0.01, c[2] * 0.9];
            mix(c, [l, l, l], 0.15).map(|v| v * 0.94 + 0.04)
        }
        3 => [c[0] * 0.9, c[1] * 0.98, c[2] * 1.1 + 0.02].map(|v| s_curve(v, 0.2)),
        4 => mix(c, [l, l, l], 0.55).map(|v| s_curve(v, 0.6)),
        5 => mix(c, [l, l, l], 0.25).map(|v| 0.08 + v * 0.84),
        6 => [l, l, l].map(|v| s_curve(v, 0.3)),
        7 => [c[0] * 1.1 + 0.03, c[1] * 1.02 + 0.01, c[2] * 0.82].map(|v| s_curve(v, 0.15)),
        8 => [c[0] * 0.75, c[1] * 0.85, c[2] * 1.15].map(|v| v * 0.8),
        _ => c,
    }
}

/// Entries of the colour grade's curve tables (over signal 0 … 1).
pub const LUMETRI_CURVE_N: usize = 1024;

/// The colour grade's second pass (Creative ▸ Look, Color Wheels, Curves), its parameters evaluated (the
/// Look LUT is resolved separately: [`lumetri_luts`]). The GPU effect stage runs the same
/// numbers (`gpufx::FxOp::ColorGrade`).
#[derive(Clone, Debug, PartialEq)]
pub struct LumetriGrade {
    pub gs: GradeSpace,
    /// Procedural look (0: none) and its intensity.
    pub look: u32,
    pub look_k: f32,
    pub wheels: bool,
    pub ws: [f32; 3],
    pub wm: [f32; 3],
    pub wh: [f32; 3],
    pub ls: f32,
    pub lm: f32,
    pub lh: f32,
    /// Curve tables of [`LUMETRI_CURVE_N`] entries: luma, red, green, blue, Hue vs Sat, Hue vs
    /// Hue, Hue vs Luma, Luma vs Sat, Sat vs Sat (None: that curve does nothing).
    pub curves: [Option<Vec<f32>>; 9],
}

impl LumetriGrade {
    /// None when the pass changes nothing (and no Look LUT is set: `look_lut`).
    pub fn eval(e: &EffectInstance, cx: &FxCtx, look_lut: bool) -> Option<Self> {
        const N: usize = LUMETRI_CURVE_N;
        let (creative_on, curves_on, wheels_on) = (on(e, "creative_on"), on(e, "curves_on"), on(e, "wheels_on"));
        let lut = |id: &str| curve_param(e, id, cx).filter(|c| curves_on && !is_identity_curve(c)).map(|c| curve_lut(&c, N));
        let hue = |id: &str| curve_param(e, id, cx).filter(|_| curves_on).and_then(|c| hue_lut(&c, N));
        let curves = [
            lut("curve_luma"),
            lut("curve_red"),
            lut("curve_green"),
            lut("curve_blue"),
            hue("hue_vs_sat"),
            hue("hue_vs_hue"),
            hue("hue_vs_luma"),
            hue("luma_vs_sat"),
            hue("sat_vs_sat"),
        ];
        // Creative ▸ Look: a LUT ("Browse…" / built-in) takes precedence over the procedural menu
        let look = if creative_on && !look_lut { choice(e, "look") } else { 0 };
        let v2 = |id: &str| e.param(id).map(|p| p.vec2_at(cx.t)).unwrap_or_default();
        let (ws, wm, wh) = (wheel_rgb(v2("wheel_shadows")), wheel_rgb(v2("wheel_midtones")), wheel_rgb(v2("wheel_highlights")));
        let (ls, lm, lh) = (f(e, "wheel_shadows_l", cx) / 100.0, f(e, "wheel_midtones_l", cx) / 100.0, f(e, "wheel_highlights_l", cx) / 100.0);
        let wheels = wheels_on && (ws.iter().chain(&wm).chain(&wh).any(|v| v.abs() > 1e-5) || ls.abs() + lm.abs() + lh.abs() > 1e-5);
        if !(curves.iter().any(Option::is_some) || look > 0 || look_lut || wheels) {
            return None;
        }
        // HDR: curves, wheels and looks span 0 … the curves' HDR Range (cd/m²)
        let gs = grade_space(e, cx, "curves_hdr_range");
        Some(LumetriGrade { gs, look, look_k: f(e, "look_intensity", cx) / 100.0, wheels, ws, wm, wh, ls, lm, lh, curves })
    }

    /// One pixel (straight working colour), with the Look LUT if any.
    #[inline]
    pub fn px(&self, c: [f32; 3], look_lut: Option<&assembly_color::Lut>) -> [f32; 3] {
        const N: usize = LUMETRI_CURVE_N;
        let (gs, look, look_k) = (self.gs, self.look, self.look_k);
        let hdr = gs.is_hdr();
        let sample = |l: &Vec<f32>, x: f32| {
            // above HDR White a curve continues with slope 1 from its end point
            if hdr && x > 1.0 {
                return l.get(N - 1).copied().unwrap_or(1.0) + (x - 1.0);
            }
            let p = x.clamp(0.0, 1.0) * (N - 1) as f32;
            let i = p as usize;
            let j = (i + 1).min(N - 1);
            let (a, b) = (l.get(i).copied().unwrap_or(0.0), l.get(j).copied().unwrap_or(0.0));
            a + (b - a) * (p - i as f32)
        };
        let [luma_c, red_c, green_c, blue_c, hvs, hvh, hvl, lvs, svs] = &self.curves;
        let mut v = gs.encode(c);
        if let Some(l) = look_lut {
            let lk = within_unit(v, hdr, |u| l.apply(u));
            v = [v[0] + (lk[0] - v[0]) * look_k, v[1] + (lk[1] - v[1]) * look_k, v[2] + (lk[2] - v[2]) * look_k];
        } else if look > 0 {
            let lk = if hdr { within_unit(v, true, |u| apply_look(look, u)) } else { apply_look(look, v) };
            v = [v[0] + (lk[0] - v[0]) * look_k, v[1] + (lk[1] - v[1]) * look_k, v[2] + (lk[2] - v[2]) * look_k];
        }
        if self.wheels {
            let (ws, wm, wh, ls, lm, lh) = (self.ws, self.wm, self.wh, self.ls, self.lm, self.lh);
            let l = (0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]).clamp(0.0, 1.0);
            let wsh = (1.0 - l).powi(2);
            let whi = l * l;
            let wmid = (1.0 - wsh - whi).max(0.0);
            for k in 0..3 {
                // lift (shadows), gamma-ish (midtones), gain (highlights)
                v[k] += (ws[k] * 0.3 + ls * 0.3) * wsh;
                v[k] += (wm[k] * 0.3 + lm * 0.3) * wmid;
                v[k] *= 1.0 + (wh[k] * 0.5 + lh * 0.5) * whi;
            }
        }
        if let Some(l) = luma_c {
            v = v.map(|q| sample(l, q));
        }
        if let Some(l) = red_c {
            v[0] = sample(l, v[0]);
        }
        if let Some(l) = green_c {
            v[1] = sample(l, v[1]);
        }
        if let Some(l) = blue_c {
            v[2] = sample(l, v[2]);
        }
        if hvs.is_some() || hvh.is_some() || hvl.is_some() || lvs.is_some() || svs.is_some() {
            v = within_unit(v, hdr, |u| {
                let mut h = rgb_to_hsl(u[0], u[1], u[2]);
                let (h0, s0, l0) = (h[0], h[1], h[2]);
                if let Some(t) = hvh {
                    h[0] = (h[0] + (sample(t, h0) - 0.5)).rem_euclid(1.0);
                }
                let mut sm = 1.0;
                if let Some(t) = hvs {
                    sm *= sample(t, h0) * 2.0;
                }
                if let Some(t) = lvs {
                    sm *= sample(t, l0) * 2.0;
                }
                if let Some(t) = svs {
                    sm *= sample(t, s0) * 2.0;
                }
                h[1] = (h[1] * sm).clamp(0.0, 1.0);
                if let Some(t) = hvl {
                    h[2] = (h[2] + (sample(t, h0) - 0.5) * 0.5).clamp(0.0, 1.0);
                }
                hsl_to_rgb(h[0], h[1], h[2])
            });
        }
        gs.decode(v)
    }
}

/// Fast Color Corrector (legacy), on display-encoded colour: White Balance gains that turn the
/// chosen colour white, Input levels with Gray (a gamma), Output levels, then Hue Angle rotation,
/// Saturation and a Balance cast (Magnitude toward Balance Angle on the hue circle, red = 0°).
/// Show Split View keeps the right (Horizontal) or lower (Vertical) part uncorrected; Split View
/// Percent is the corrected part's share.
fn fast_color_corrector(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let split = b(e, "split_view").then(|| {
        let vertical = choice(e, "split_layout") == 1;
        let at = f(e, "split_percent", cx).clamp(0.0, 100.0) / 100.0 * if vertical { img.h } else { img.w } as f32;
        (vertical, at)
    });
    let wb = color(e, "white_balance", cx);
    let wbl = luma709(wb[0], wb[1], wb[2]).max(1e-3);
    let gain = [0, 1, 2].map(|k| (wbl / wb[k].max(1e-3)).min(8.0));
    let (ib, iw) = (f(e, "input_black", cx) / 255.0, f(e, "input_white", cx) / 255.0);
    let span = (iw - ib).abs().max(1e-3) * if iw < ib { -1.0 } else { 1.0 };
    let gamma = 1.0 / f(e, "input_gray", cx).clamp(0.1, 10.0);
    let (ob, ow) = (f(e, "output_black", cx) / 255.0, f(e, "output_white", cx) / 255.0);
    let hue = f(e, "hue_angle", cx) / 360.0;
    let sat = f(e, "saturation", cx).clamp(0.0, 200.0) / 100.0;
    let mag = f(e, "balance_magnitude", cx).clamp(0.0, 100.0) / 100.0;
    let cast = hsl_to_rgb((f(e, "balance_angle", cx) / 360.0).rem_euclid(1.0), 1.0, 0.5).map(|v| (v - 0.5) * 0.2 * mag);
    let hi = cx.unclamped;
    img.map_rgb(|c, x, y| {
        if let Some((vertical, at)) = split
            && (if vertical { y } else { x }) as f32 + 0.5 >= at
        {
            return c;
        }
        let mut v = enc(c);
        for k in 0..3 {
            let x = (v[k] * gain[k] - ib) / span;
            v[k] = ob + x.clamp(0.0, 1.0).powf(gamma) * (ow - ob);
        }
        if hue.abs() > 1e-6 || (sat - 1.0).abs() > 1e-6 {
            let mut h = rgb_to_hsl(v[0], v[1], v[2]);
            h[0] = (h[0] + hue).rem_euclid(1.0);
            h[1] = (h[1] * sat).clamp(0.0, 1.0);
            v = hsl_to_rgb(h[0], h[1], h[2]);
        }
        dec_u([v[0] + cast[0], v[1] + cast[1], v[2] + cast[2]], hi)
    });
}

/// The shared frame of the legacy correctors (Three-Way, RGB Color Corrector, Luma Corrector):
/// Tonal Range Definition, Secondary Color Correction, Output and Show Split View (our own maths).
struct LegacyCc {
    /// shadow threshold / softness, highlight threshold / softness (0…1)
    tonal: [f32; 4],
    sec: HslKey,
    /// a Secondary range is narrower than everything
    limited: bool,
    invert: bool,
    /// 0 Composite, 1 Luma, 2 Mask, 3 Tonal Range
    output: u32,
    split: Option<(bool, f32)>,
    /// float SDR: the composite keeps super-whites
    hi: bool,
}

impl LegacyCc {
    fn of(img: &Image, e: &EffectInstance, cx: &FxCtx) -> LegacyCc {
        let pct = |id: &str| f(e, id, cx).clamp(0.0, 100.0) / 100.0;
        let center = color(e, "sec_center", cx);
        let hue_range = f(e, "sec_hue_range", cx).clamp(0.0, 360.0);
        let sec = HslKey {
            hc: rgb_to_hsl(center[0], center[1], center[2])[0],
            hr: (hue_range / 360.0).max(1e-3),
            sat: [pct("sec_sat_min"), pct("sec_sat_max")],
            luma: [pct("sec_luma_min"), pct("sec_luma_max")],
            soft: [(pct("sec_soften") * 0.3).max(0.01); 3],
            on: [hue_range < 360.0, true, true],
        };
        LegacyCc {
            tonal: ["shadow_threshold", "shadow_softness", "highlight_threshold", "highlight_softness"].map(pct),
            limited: hue_range < 360.0 || sec.sat != [0.0, 1.0] || sec.luma != [0.0, 1.0],
            sec,
            invert: b(e, "sec_invert"),
            output: choice(e, "output"),
            split: b(e, "split_view").then(|| {
                let vertical = choice(e, "split_layout") == 1;
                (vertical, f(e, "split_percent", cx).clamp(0.0, 100.0) / 100.0 * if vertical { img.h } else { img.w } as f32)
            }),
            hi: cx.unclamped,
        }
    }

    /// (shadows, midtones, highlights) weights of a display luma.
    fn ranges(&self, l: f32) -> [f32; 3] {
        let smooth = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a).max(1e-4)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let [st, ss, ht, hs] = self.tonal;
        let wsh = 1.0 - smooth(st - ss / 2.0, st + ss / 2.0, l);
        let whi = smooth(ht - hs / 2.0, ht + hs / 2.0, l);
        [wsh, (1.0 - wsh - whi).max(0.0), whi]
    }

    /// The weight of a Tonal Range choice (0 Master, 1 Highlights, 2 Midtones, 3 Shadows).
    fn range_weight(&self, range: u32, l: f32) -> f32 {
        let [s, m, h] = self.ranges(l);
        match range {
            1 => h,
            2 => m,
            3 => s,
            _ => 1.0,
        }
    }

    /// Run `correct` (display-encoded in and out) over the picture, limited by the Secondary key,
    /// shown as the Output view, outside the split view's uncorrected part.
    fn run(&self, img: &mut Image, correct: impl Fn([f32; 3]) -> [f32; 3] + Sync) {
        img.map_rgb(|c, x, y| {
            if let Some((vertical, at)) = self.split
                && (if vertical { y } else { x }) as f32 + 0.5 >= at
            {
                return c;
            }
            let orig = enc(c);
            if self.output == 3 {
                let [s, m, h] = self.ranges(luma709(orig[0], orig[1], orig[2]).clamp(0.0, 1.0));
                return dec([if s >= m && s >= h {
                    0.0
                } else if h >= m {
                    1.0
                } else {
                    0.5
                }; 3]);
            }
            let v = correct(orig);
            let key = match (self.limited, self.invert) {
                (true, inv) => {
                    let k = self.sec.key(orig);
                    if inv { 1.0 - k } else { k }
                }
                (false, true) => 0.0,
                (false, false) => 1.0,
            };
            match self.output {
                1 => dec([luma709(v[0], v[1], v[2]) * key + luma709(orig[0], orig[1], orig[2]) * (1.0 - key); 3]),
                2 => dec([key; 3]),
                _ => dec_u([0, 1, 2].map(|k| orig[k] + (v[k] - orig[k]) * key), self.hi),
            }
        });
    }
}

/// Three-Way Color Corrector (legacy), on display-encoded colour (our own maths): Master levels
/// (input black / gray / white, output black / white), then Shadows / Midtones / Highlights balance
/// wheels (lift, offset, gain as the colour grade's Color Wheels) and per-range saturation, the ranges set by
/// Tonal Range Definition, then Master Saturation; the rest is [`LegacyCc`].
fn three_way(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let w = |id: &str| wheel_rgb(e.param(id).map(|p| p.vec2_at(cx.t)).unwrap_or_default());
    let (ws, wm, wh) = (w("shadows"), w("midtones"), w("highlights"));
    let pct = |id: &str| f(e, id, cx).clamp(0.0, 200.0) / 100.0;
    let sat = pct("master_saturation");
    let range_sat = [pct("shadow_saturation"), pct("midtone_saturation"), pct("highlight_saturation")];
    let (ib, iw) = (f(e, "input_black", cx) / 255.0, f(e, "input_white", cx) / 255.0);
    let span = (iw - ib).abs().max(1e-3) * if iw < ib { -1.0 } else { 1.0 };
    let gamma = 1.0 / f(e, "input_gray", cx).clamp(0.1, 10.0);
    let (ob, ow) = (f(e, "output_black", cx) / 255.0, f(e, "output_white", cx) / 255.0);
    let levels = ib.abs() > 1e-6 || (iw - 1.0).abs() > 1e-6 || (gamma - 1.0).abs() > 1e-6 || ob.abs() > 1e-6 || (ow - 1.0).abs() > 1e-6;
    let cc = LegacyCc::of(img, e, cx);
    let identity =
        ws.iter().chain(&wm).chain(&wh).all(|v| v.abs() < 1e-5) && [sat].iter().chain(&range_sat).all(|s| (s - 1.0).abs() < 1e-6) && !levels && cc.output == 0;
    if identity {
        return;
    }
    cc.run(img, |mut v| {
        if levels {
            for q in &mut v {
                *q = ob + ((*q - ib) / span).clamp(0.0, 1.0).powf(gamma) * (ow - ob);
            }
        }
        let [wsh, wmid, whi] = cc.ranges(luma709(v[0], v[1], v[2]).clamp(0.0, 1.0));
        for k in 0..3 {
            v[k] += ws[k] * 0.3 * wsh + wm[k] * 0.3 * wmid;
            v[k] *= 1.0 + wh[k] * 0.5 * whi;
        }
        let s = sat * (range_sat[0] * wsh + range_sat[1] * wmid + range_sat[2] * whi);
        let yl = luma709(v[0], v[1], v[2]);
        v.map(|q| yl + (q - yl) * s)
    });
}

/// Gamma, Pedestal, Gain of one display value (our own maths): `x^(1/gamma) * gain + pedestal`.
fn gpg(x: f32, [gamma, pedestal, gain]: [f32; 3]) -> f32 {
    x.max(0.0).powf(1.0 / gamma.clamp(0.1, 10.0)) * gain + pedestal
}

/// RGB Color Corrector (legacy), on display-encoded colour: Gamma / Pedestal / Gain, master
/// combined with each channel's own (gammas and gains multiply, pedestals add), applied to the
/// Tonal Range chosen; the rest is [`LegacyCc`].
fn rgb_color_corrector(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let read = |pre: &str| ["gamma", "pedestal", "gain"].map(|k| f(e, &format!("{pre}{k}"), cx));
    let m = read("");
    let ch = ["red_", "green_", "blue_"].map(|c| {
        let v = read(c);
        [m[0] * v[0], m[1] + v[1], m[2] * v[2]]
    });
    let cc = LegacyCc::of(img, e, cx);
    if ch.iter().all(|c| (c[0] - 1.0).abs() < 1e-6 && c[1].abs() < 1e-6 && (c[2] - 1.0).abs() < 1e-6) && cc.output == 0 {
        return;
    }
    let range = choice(e, "tonal_range");
    cc.run(img, |v| {
        let w = cc.range_weight(range, luma709(v[0], v[1], v[2]).clamp(0.0, 1.0));
        [0, 1, 2].map(|k| v[k] + (gpg(v[k], ch[k]) - v[k]) * w)
    });
}

/// Luma Corrector (legacy), on display-encoded colour: Brightness, Contrast about Contrast Level,
/// then Gamma / Pedestal / Gain on the luma, every channel moved by the luma change (colour kept),
/// applied to the Tonal Range chosen; the rest is [`LegacyCc`].
fn luma_corrector(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let bright = f(e, "brightness", cx).clamp(-100.0, 100.0) / 200.0;
    let contrast = 1.0 + f(e, "contrast", cx).clamp(-100.0, 100.0) / 100.0;
    let level = f(e, "contrast_level", cx).clamp(0.0, 100.0) / 100.0;
    let m = ["gamma", "pedestal", "gain"].map(|k| f(e, k, cx));
    let cc = LegacyCc::of(img, e, cx);
    if bright.abs() < 1e-6 && (contrast - 1.0).abs() < 1e-6 && (m[0] - 1.0).abs() < 1e-6 && m[1].abs() < 1e-6 && (m[2] - 1.0).abs() < 1e-6 && cc.output == 0 {
        return;
    }
    let range = choice(e, "tonal_range");
    cc.run(img, |v| {
        let y = luma709(v[0], v[1], v[2]);
        let w = cc.range_weight(range, y.clamp(0.0, 1.0));
        let d = (gpg((y - level) * contrast + level + bright, m) - y) * w;
        v.map(|q| q + d)
    });
}

/// Change Color (legacy, our own maths on display-encoded colour): pixels near Color To Change
/// (by RGB distance, hue, or chroma = rg chromaticity) form a mask that is softened by Matching
/// Softness; the mask gets Hue / Lightness / Saturation Transform. View ▸ Color Correction Mask
/// shows the mask (white = changed).
fn change_color(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let key = color(e, "color", cx);
    let key = [key[0], key[1], key[2]];
    let (dh, dl, ds) = (f(e, "hue", cx) / 360.0, f(e, "lightness", cx).clamp(-100.0, 100.0) / 100.0, f(e, "saturation", cx).clamp(-100.0, 100.0) / 100.0);
    let (tol, soft) = (f(e, "tolerance", cx).clamp(0.0, 100.0) / 100.0, f(e, "softness", cx).clamp(0.0, 100.0) / 100.0 + 1e-4);
    let (view_mask, mode, invert) = (choice(e, "view") == 1, choice(e, "match"), b(e, "invert"));
    if !view_mask && dh.abs() < 1e-6 && dl.abs() < 1e-6 && ds.abs() < 1e-6 {
        return;
    }
    let chroma = |c: [f32; 3]| {
        let s = (c[0] + c[1] + c[2]).max(1e-6);
        [c[0] / s, c[1] / s]
    };
    let (key_h, key_c) = (rgb_to_hsl(key[0], key[1], key[2])[0], chroma(key));
    img.map_rgb(|c, _, _| {
        let ec = enc(c);
        let mut hsl = rgb_to_hsl(ec[0], ec[1], ec[2]);
        let d = match mode {
            1 => {
                let d = (hsl[0] - key_h).abs();
                d.min(1.0 - d) * 2.0
            }
            2 => {
                let p = chroma(ec);
                ((p[0] - key_c[0]).powi(2) + (p[1] - key_c[1]).powi(2)).sqrt() * 1.5
            }
            _ => ((ec[0] - key[0]).powi(2) + (ec[1] - key[1]).powi(2) + (ec[2] - key[2]).powi(2)).sqrt() / 3f32.sqrt(),
        };
        let m = 1.0 - ((d - tol) / soft).clamp(0.0, 1.0);
        let m = if invert { 1.0 - m } else { m };
        if view_mask {
            return dec([m; 3]);
        }
        hsl[0] = (hsl[0] + dh * m).rem_euclid(1.0);
        hsl[1] = (hsl[1] * (1.0 + ds * m)).clamp(0.0, 1.0);
        hsl[2] = (hsl[2] + dl * m * if dl > 0.0 { 1.0 - hsl[2] } else { hsl[2] }).clamp(0.0, 1.0);
        dec(hsl_to_rgb(hsl[0], hsl[1], hsl[2]))
    });
}

/// RGB Curves (Master, then Red / Green / Blue) and Luma Curve (the luma moved along its curve,
/// chroma kept), legacy, on display-encoded colour.
fn legacy_curves(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    const N: usize = 256;
    let lut = |id: &str| curve_param(e, id, cx).filter(|c| !is_identity_curve(c)).map(|c| curve_lut(&c, N));
    let sample = |l: &[f32], x: f32| {
        let p = x.clamp(0.0, 1.0) * (N - 1) as f32;
        let i = p as usize;
        let (a, b) = (l.get(i).copied().unwrap_or(0.0), l.get((i + 1).min(N - 1)).copied().unwrap_or(0.0));
        a + (b - a) * (p - i as f32)
    };
    let hi = cx.unclamped;
    if e.effect == "luma_curve" {
        let Some(l) = lut("luma") else { return };
        img.map_rgb(|c, _, _| {
            let v = enc(c);
            let y = luma709(v[0], v[1], v[2]);
            let d = sample(&l, y) - y;
            dec_u(v.map(|q| q + d), hi)
        });
        return;
    }
    let [m, r, g, b] = ["master", "red", "green", "blue"].map(lut);
    if [&m, &r, &g, &b].iter().all(|l| l.is_none()) {
        return;
    }
    img.map_rgb(|c, _, _| {
        let mut v = enc(c);
        for (k, ch) in [&r, &g, &b].into_iter().enumerate() {
            if let Some(l) = &m {
                v[k] = sample(l, v[k]);
            }
            if let Some(l) = ch {
                v[k] = sample(l, v[k]);
            }
        }
        dec(v)
    });
}

/// The HSL Secondary key: hue centre / range (0..1 turns), saturation and luma min / max (0..1),
/// a softness per axis (shared Soften + the axis' own) and per-axis switches.
#[derive(Clone, Debug, PartialEq)]
pub struct HslKey {
    pub hc: f32,
    pub hr: f32,
    pub sat: [f32; 2],
    pub luma: [f32; 2],
    pub soft: [f32; 3],
    pub on: [bool; 3],
}

impl HslKey {
    fn of(e: &EffectInstance, cx: &FxCtx) -> HslKey {
        // softness keys missing from a grade read with the defaults of when it was saved (shared
        // Soften 20, per-axis 0), not today's (0 / 20)
        let saved = |e: &EffectInstance, id: &str, old: f32| e.param(id).map_or(old, |p| p.f64_at(cx.t) as f32);
        HslKey {
            hc: f(e, "hsl_hue", cx) / 360.0,
            hr: (f(e, "hsl_hue_range", cx) / 360.0).max(1e-3),
            sat: [f(e, "hsl_sat_min", cx) / 100.0, f(e, "hsl_sat_max", cx) / 100.0],
            luma: [f(e, "hsl_luma_min", cx) / 100.0, f(e, "hsl_luma_max", cx) / 100.0],
            soft: ["hsl_hue_soft", "hsl_sat_soft", "hsl_luma_soft"].map(|id| ((saved(e, "hsl_soft", 20.0) + saved(e, id, 0.0)) / 100.0 * 0.3).max(0.01)),
            on: [on(e, "hsl_hue_on"), on(e, "hsl_sat_on"), on(e, "hsl_luma_on")],
        }
    }

    /// The key of one pixel's grading signal (0…1 per channel).
    #[inline]
    fn key(&self, v: [f32; 3]) -> f32 {
        let h = rgb_to_hsl(v[0], v[1], v[2]);
        let [hsoft, ssoft, lsoft] = self.soft;
        // a band [lo, hi] with soft edges; an end at 0 / 1 is open (keeps pure black / full saturation)
        let band = |x: f32, [lo, hi]: [f32; 2], soft: f32| {
            let a = if lo <= 0.0 { 1.0 } else { ((x - lo) / soft).clamp(0.0, 1.0) };
            let b = if hi >= 1.0 { 1.0 } else { ((hi - x) / soft).clamp(0.0, 1.0) };
            a.min(b)
        };
        let dh = (h[0] - self.hc).abs().min(1.0 - (h[0] - self.hc).abs());
        let mh = if self.on[0] { 1.0 - ((dh - self.hr / 2.0) / hsoft).clamp(0.0, 1.0) } else { 1.0 };
        let ms = if self.on[1] { band(h[1], self.sat, ssoft) } else { 1.0 };
        let ml = if self.on[2] { band(h[2], self.luma, lsoft) } else { 1.0 };
        mh * ms * ml
    }
}

/// Colour grade ▸ HSL Secondary, its parameters evaluated: the key, Refine (Denoise, Blur), Invert,
/// the mask view and the Correction. [`hsl_secondary`] runs it on the CPU; without Refine or
/// Correction ▸ Sharpen ([`LumetriHsl::per_pixel`]) the GPU effect stage runs the same numbers
/// (`gpufx::FxOp::ColorGrade`).
#[derive(Clone, Debug, PartialEq)]
pub struct LumetriHsl {
    pub gs: GradeSpace,
    pub key: HslKey,
    pub invert: bool,
    pub contrast: f32,
    /// Show Mask: 0 off, 1 colour / grey, 2 colour / black, 3 white / black.
    pub show_mask: u32,
    pub htemp: f32,
    pub htint: f32,
    pub hsat: f32,
    pub hshift: f32,
    /// The Correction wheel's colour offset and its lightness.
    pub hwheel: [f32; 3],
    pub hlight: f32,
    /// 3-wheel Correction: shadow and highlight wheels (rgb offset, lightness); `hwheel` /
    /// `hlight` are the midtones. None = one wheel for every tone.
    pub hwheel3: Option<[[f32; 4]; 2]>,
    pub denoise: f32,
    pub blur: f32,
    pub sharpen: f32,
}

/// HSL Secondary's Refine (Denoise, Blur) and Correction ▸ Sharpen, evaluated for a working
/// image: the passes [`hsl_refined`] runs on the CPU and the GPU effect stage runs as key-plane
/// passes (`gpufx::FxOp::ColorGrade`).
#[derive(Clone, Debug, PartialEq)]
pub struct HslRefine {
    /// Denoise: median radius (0 = off) and how much of the median is mixed in.
    pub median: u32,
    pub denoise: f32,
    /// Blur: box radii (three repeat-edge passes per axis; empty = off).
    pub blur: Vec<u32>,
    /// Correction ▸ Sharpen through the key: box radii along x, y and the amount (None = off).
    pub sharpen: Option<(Vec<u32>, Vec<u32>, f32)>,
}

impl LumetriHsl {
    /// The Refine / Sharpen passes for a `w`×`h` working image at `px_scale`.
    pub fn refine(&self, px_scale: f32, w: usize, h: usize) -> HslRefine {
        let median = if self.denoise > 0.0 { ((1.0 + 2.0 * self.denoise) * px_scale).round().clamp(1.0, 1e6) as u32 } else { 0 };
        let sigma = self.blur * 20.0 * px_scale;
        let blur =
            if self.blur > 0.0 && sigma >= 0.3 { boxes_for_gauss(sigma, 3).into_iter().map(|r| r.min(u32::MAX as usize) as u32).collect() } else { Vec::new() };
        let sharpen = (self.show_mask == 0 && self.sharpen.abs() > 1e-3).then(|| {
            let r = 1.2 * px_scale.max(0.35);
            let (rx, ry) = gaussian_boxes(w, h, r, r);
            (rx, ry, self.sharpen)
        });
        HslRefine { median, denoise: self.denoise.min(1.0), blur, sharpen }
    }

    /// None when HSL Secondary is off.
    pub fn eval(e: &EffectInstance, cx: &FxCtx) -> Option<Self> {
        if !b(e, "hsl_on") {
            return None;
        }
        Some(LumetriHsl {
            gs: grade_space(e, cx, "curves_hdr_range"),
            key: HslKey::of(e, cx),
            invert: b(e, "hsl_invert"),
            contrast: f(e, "hsl_contrast", cx) / 100.0,
            show_mask: choice(e, "hsl_show_mask"),
            htemp: f(e, "hsl_temp", cx) / 100.0,
            htint: f(e, "hsl_tint", cx) / 100.0,
            hsat: f(e, "hsl_sat", cx) / 100.0,
            hshift: f(e, "hsl_hue_shift", cx) / 360.0,
            hwheel: wheel_rgb(e.param("hsl_wheel").map(|p| p.vec2_at(cx.t)).unwrap_or_default()),
            hlight: f(e, "hsl_wheel_l", cx) / 100.0,
            hwheel3: (choice(e, "hsl_wheel_mode") == 1).then(|| {
                ["sh", "hi"].map(|k| {
                    let w = wheel_rgb(e.param(&format!("hsl_wheel_{k}")).map(|p| p.vec2_at(cx.t)).unwrap_or_default());
                    [w[0], w[1], w[2], f(e, &format!("hsl_wheel_{k}_l"), cx) / 100.0]
                })
            }),
            denoise: f(e, "hsl_denoise", cx).clamp(0.0, 100.0) / 100.0,
            blur: f(e, "hsl_blur", cx).clamp(0.0, 100.0) / 100.0,
            sharpen: f(e, "hsl_sharpen", cx).clamp(-100.0, 100.0) / 100.0,
        })
    }

    /// No Refine and no Correction ▸ Sharpen: key and correction are per pixel.
    pub fn per_pixel(&self) -> bool {
        self.denoise <= 0.0 && self.blur <= 0.0 && !(self.show_mask == 0 && self.sharpen.abs() > 1e-3)
    }

    /// The grading signal scaled into 0…1 (HDR: by its largest channel).
    #[inline]
    fn unit(&self, c: [f32; 3]) -> [f32; 3] {
        let v = self.gs.encode(c);
        if self.gs.is_hdr() {
            let m = v[0].max(v[1]).max(v[2]).max(1.0);
            v.map(|q| (q / m).max(0.0))
        } else {
            v.map(|q| q.clamp(0.0, 1.0))
        }
    }

    /// The key of a straight working colour (before Refine and Invert).
    #[inline]
    pub fn key_of(&self, c: [f32; 3]) -> f32 {
        self.key.key(self.unit(c))
    }

    /// One pixel (straight working colour) through the correction (or mask view) with key `m`.
    #[inline]
    pub fn px(&self, c: [f32; 3], m: f32) -> [f32; 3] {
        let gs = self.gs;
        let v = gs.encode(c);
        let u = self.unit(c);
        let scale = if gs.is_hdr() { v[0].max(v[1]).max(v[2]).max(1.0) } else { 1.0 };
        let out = match self.show_mask {
            1 => {
                let g = rgb_to_hsl(u[0], u[1], u[2])[2];
                [g + (u[0] - g) * m, g + (u[1] - g) * m, g + (u[2] - g) * m]
            }
            2 => u.map(|q| q * m),
            3 => [m, m, m],
            _ => {
                let mut hh = rgb_to_hsl(u[0], u[1], u[2]);
                hh[0] = (hh[0] + self.hshift).rem_euclid(1.0);
                hh[1] = (hh[1] * self.hsat).clamp(0.0, 1.0);
                let mut c2 = hsl_to_rgb(hh[0], hh[1], hh[2]);
                c2[0] *= 1.0 + 0.25 * self.htemp;
                c2[2] *= 1.0 - 0.25 * self.htemp;
                c2[1] *= 1.0 - 0.2 * self.htint;
                match self.hwheel3 {
                    None => {
                        for k in 0..3 {
                            c2[k] += (self.hwheel[k] + self.hlight) * 0.3;
                        }
                    }
                    Some([sh, hi]) => {
                        // tonal weights of the key's own lightness: shadows (1−l)², highlights l²
                        let l = 0.2126 * u[0] + 0.7152 * u[1] + 0.0722 * u[2];
                        let (ws, wh) = ((1.0 - l) * (1.0 - l), l * l);
                        let wm = (1.0 - ws - wh).max(0.0);
                        for k in 0..3 {
                            c2[k] += ((sh[k] + sh[3]) * ws + (self.hwheel[k] + self.hlight) * wm + (hi[k] + hi[3]) * wh) * 0.3;
                        }
                    }
                }
                if self.contrast.abs() > 1e-4 {
                    c2 = c2.map(|q| 0.5 + (q - 0.5) * (1.0 + self.contrast));
                }
                // float SDR: outside the key the picture keeps its super-whites
                let b = if gs == GradeSpace::SdrFloat { v } else { u };
                [b[0] + (c2[0] - u[0]) * m, b[1] + (c2[1] - u[1]) * m, b[2] + (c2[2] - u[2]) * m]
            }
        };
        // the mask views are display images (no HDR scaling)
        let out = if self.show_mask == 0 { out.map(|q| q * scale) } else { out };
        gs.decode(out)
    }

    /// The per-pixel pass ([`per_pixel`](Self::per_pixel)): key, Invert, correction.
    #[inline]
    pub fn px_direct(&self, c: [f32; 3]) -> [f32; 3] {
        let m = self.key_of(c);
        self.px(c, if self.invert { 1.0 - m } else { m })
    }
}

/// Colour grade ▸ HSL Secondary: key on hue / saturation / lightness, Refine (Denoise, Blur) the key,
/// then correct inside it (or show the mask).
///
/// - **Denoise** removes speckle from the key: a median filter (radius 1–3 px at full
///   resolution, scaled with the playback resolution) mixed in by the amount.
/// - **Blur** softens the key's edges: a Gaussian (σ up to 20 px at full resolution, three box
///   passes) on the key.
fn hsl_secondary(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let Some(hsl) = LumetriHsl::eval(e, cx) else { return };
    let refine = hsl.refine(cx.px_scale, img.w, img.h);
    hsl_refined(img, &hsl, &refine);
}

/// HSL Secondary with its key refined ([`HslRefine`]): the CPU reference of the GPU key-plane
/// passes.
pub(crate) fn hsl_refined(img: &mut Image, hsl: &LumetriHsl, refine: &HslRefine) {
    let (w, h) = (img.w, img.h);
    // the key
    let mut mask: Vec<f32> = img.px.par_chunks(4).map(|p| if p[3] <= 1e-6 { 0.0 } else { hsl.key_of(Image::unpremul([p[0], p[1], p[2], p[3]])) }).collect();
    if refine.median > 0 {
        let med = median_filter(&mask, w, h, refine.median as usize);
        mask.iter_mut().zip(med).for_each(|(m, d)| *m += (d - *m) * refine.denoise);
    }
    if !refine.blur.is_empty() {
        blur_plane(&mut mask, w, h, &refine.blur);
    }
    if hsl.invert {
        mask.iter_mut().for_each(|m| *m = 1.0 - *m);
    }
    let mask = &mask;
    img.map_rgb(|c, x, y| hsl.px(c, mask[y * w + x]));
    // Correction ▸ Sharpen: unsharp mask mixed in through the key
    if let Some((rx, ry, amount)) = &refine.sharpen {
        let mut sharp = img.clone();
        unsharp_boxes(&mut sharp, rx, ry, *amount, 0.0);
        img.px.par_chunks_mut(4).zip(sharp.px.par_chunks(4)).zip(mask.par_iter()).for_each(|((p, q), m)| {
            for k in 0..3 {
                p[k] += (q[k] - p[k]) * m;
            }
        });
    }
}

/// Median of the `(2r+1)²` neighbourhood of every sample of a single-channel plane (edges
/// clamped).
fn median_filter(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut out = vec![0f32; src.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let mut win: Vec<f32> = Vec::with_capacity((2 * r + 1) * (2 * r + 1));
        for (x, o) in row.iter_mut().enumerate() {
            win.clear();
            for yy in y.saturating_sub(r)..(y + r + 1).min(h) {
                let line = &src[yy * w..yy * w + w];
                win.extend_from_slice(&line[x.saturating_sub(r)..(x + r + 1).min(w)]);
            }
            let k = win.len() / 2;
            *o = *win.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1;
        }
    });
    out
}

/// Gaussian blur of a single-channel plane (box passes of `radii` per axis, edges clamped).
fn blur_plane(p: &mut [f32], w: usize, h: usize, radii: &[u32]) {
    let pass = |p: &mut [f32], w: usize, h: usize, r: usize| {
        if r == 0 {
            return;
        }
        p.par_chunks_mut(w).for_each(|row| {
            let src = row.to_vec();
            let n = (2 * r + 1) as f32;
            let at = |i: isize| src[i.clamp(0, w as isize - 1) as usize];
            let mut acc: f32 = (-(r as isize)..=r as isize).map(at).sum();
            for x in 0..w {
                row[x] = acc / n;
                acc += at(x as isize + r as isize + 1) - at(x as isize - r as isize);
            }
        });
        let _ = h;
    };
    let transpose = |p: &[f32], w: usize, h: usize| {
        let mut t = vec![0f32; p.len()];
        for y in 0..h {
            for x in 0..w {
                t[x * h + y] = p[y * w + x];
            }
        }
        t
    };
    for &r in radii {
        pass(p, w, h, r as usize);
    }
    let mut t = transpose(p, w, h);
    for &r in radii {
        pass(&mut t, h, w, r as usize);
    }
    p.copy_from_slice(&transpose(&t, h, w));
}

#[cfg(test)]
mod curve_tests {
    use super::*;

    #[test]
    fn identity_and_monotone() {
        let l = curve_lut(&[[0.0, 0.0], [1.0, 1.0]], 64);
        for (i, v) in l.iter().enumerate() {
            assert!((v - i as f32 / 63.0).abs() < 1e-4);
        }
        let s = curve_lut(&[[0.0, 0.0], [0.25, 0.15], [0.75, 0.85], [1.0, 1.0]], 256);
        assert!(s.windows(2).all(|w| w[1] >= w[0] - 1e-6), "monotone");
        let h = hue_lut(&[[0.0, 0.8], [0.5, 0.2]], 64).unwrap();
        assert!((h[0] - h[63]).abs() < 0.05, "periodic");
    }
}
