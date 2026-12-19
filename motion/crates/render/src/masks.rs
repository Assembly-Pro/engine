//! Layer masks: path coverage with expansion, feather, opacity, invert, combined by mode.

use assembly_motion_effects::Buf;
use assembly_motion_geom::{Mat3, vec2};
use assembly_motion_keyframe::Value;
use assembly_motion_path::{FillRule, StrokeStyle};
use assembly_motion_project::{FeatherFalloff, GroupKind, Layer, MaskMode, MaskMotionBlur};
use assembly_motion_raster::{Image, Mask, gaussian_blur};
use rayon::prelude::*;

use crate::eval::EvalCtx;

/// What mask motion blur may do in a render (from the renderer's motion blur gate).
#[derive(Clone, Copy, Debug, Default)]
pub struct MaskBlur {
    /// Motion blur is on in this render: the render options, the comp's switch and the Motion
    /// Blur switches of the precomp layers above (when switches affect nested comps).
    pub allowed: bool,
    /// The layer's own Motion Blur switch, as those precomp layers limit it (Same As Layer).
    pub layer: bool,
    /// Sub-frame samples (the comp's Samples Per Frame; fewer in Draft).
    pub samples: usize,
}

/// Coverage of one mask in buffer pixels (before mode/opacity/invert). With mask motion blur
/// (Layer ▸ Mask ▸ Motion Blur: On, or Same As Layer with the layer's switch on) an animated
/// path is averaged over the comp's shutter.
fn coverage(ctx: &EvalCtx, layer: &Layer, g: &assembly_motion_project::PropGroup, px: &Px, blur: MaskBlur) -> Option<Mask> {
    let mb = blur.allowed
        && match g.kind {
            GroupKind::Mask { motion_blur, .. } => match motion_blur {
                MaskMotionBlur::On => true,
                MaskMotionBlur::Off => false,
                MaskMotionBlur::SameAsLayer => blur.layer,
            },
            _ => false,
        };
    let animated = g.get("path").is_some_and(|p| p.keys.len() > 1 || p.has_expression());
    if mb && animated {
        let fd = ctx.comp.frame_duration().seconds();
        let (angle, phase) = (ctx.comp.shutter_angle / 360.0, ctx.comp.shutter_phase / 360.0);
        let mut acc: Option<Mask> = None;
        let n = blur.samples.max(2);
        let k = 1.0 / n as f32;
        for i in 0..n {
            let f = phase + angle * i as f64 / (n - 1) as f64;
            let sub = ctx.at(ctx.time + assembly_motion_time::Tick::from_seconds_f64(f * fd));
            let Some(c) = coverage_at(&sub, layer, g, px) else { continue };
            match &mut acc {
                None => {
                    let mut c = c;
                    c.data.iter_mut().for_each(|v| *v *= k);
                    acc = Some(c);
                }
                Some(a) => a.data.iter_mut().zip(&c.data).for_each(|(a, c)| *a += c * k),
            }
        }
        return acc;
    }
    coverage_at(ctx, layer, g, px)
}

/// Gaussian sigma (layer pixels) of the reference motion graphics app's Mask Feather `f`. Fitted to the reference motion graphics app 22.6 edge profiles for
/// feathers 1-32 px (each within 0.2 px of the best-fit sigma): about f / 2.66 plus a constant
/// that fades in over the first pixel.
fn feather_sigma(f: f64) -> f64 {
    if f > 0.0 { 0.376 * f + 0.57 * (1.0 - (-f).exp()) } else { 0.0 }
}

/// The pixel grid masks are rasterised on: its size and layer point → pixel matrix.
struct Px {
    w: u32,
    h: u32,
    m: Mat3,
}

fn coverage_at(ctx: &EvalCtx, layer: &Layer, g: &assembly_motion_project::PropGroup, px: &Px) -> Option<Mask> {
    let Value::Path(sp) = ctx.group_value(layer, g, "path")? else { return None };
    let path = assembly_motion_path::to_kurbo(&sp);
    let (w, h, m) = (px.w, px.h, px.m);
    let exp = ctx.f(layer, g, "expansion", 0.0);
    // Variable-width feather (Mask Feather tool points): expansion and the per-point feather
    // are applied together from the signed distance to the path.
    if !sp.feather.is_empty() {
        let linear = matches!(g.kind, GroupKind::Mask { feather_falloff: FeatherFalloff::Linear, .. });
        return Some(assembly_motion_path::feather::variable_feather_coverage(&sp, &m, w, h, exp, linear));
    }
    // Uniform feather: a Gaussian blur of the hard mask. The reference motion graphics app 22.6 renders Smooth and Linear
    // falloff identically here (checked pixel for pixel), and blurs the mask as it continues
    // past the layer's edges, so the coverage is rasterised with a margin and cropped.
    let feather = ctx.v2(layer, g, "feather", [0.0; 2]);
    // ponytail: feather scaled by the mean pixel scale and blurred along the pixel axes (exact for
    // layer buffers and uniform feathers; an uneven feather on a rotated layer stays screen-aligned).
    let k = m.mean_scale();
    let sigma = [feather_sigma(feather[0]) * k, feather_sigma(feather[1]) * k];
    // ponytail: margin capped at 1024 px (memory); larger feathers fade at the layer edge.
    let pad = (sigma[0].max(sigma[1]) * 3.0).ceil().clamp(0.0, 1024.0) as u32;
    let (pw, ph) = (w + 2 * pad, h + 2 * pad);
    let mp = Mat3::translate(vec2(pad as f64, pad as f64)) * m;
    let mut cov = assembly_motion_path::fill_coverage(std::slice::from_ref(&path), &mp, pw, ph, FillRule::NonZero);
    if exp.abs() > 0.01 {
        let ring = assembly_motion_path::stroke_coverage(
            std::slice::from_ref(&path),
            &StrokeStyle { width: exp.abs() * 2.0, join: assembly_motion_path::Join::Round, ..Default::default() },
            &mp,
            pw,
            ph,
        );
        cov.data.par_iter_mut().zip(ring.data.par_iter()).for_each(|(c, r)| {
            *c = if exp > 0.0 { (*c + r - *c * r).min(1.0) } else { (*c * (1.0 - r)).max(0.0) };
        });
    }
    if pad == 0 {
        return Some(cov);
    }
    let b = gaussian_blur(&cov.to_image(), sigma[0], sigma[1], false);
    let full = Mask::from_alpha(&b);
    let mut out = Mask::new(w, h, 0.0);
    for (y, row) in out.data.chunks_mut(w as usize).enumerate() {
        let start = (y + pad as usize) * pw as usize + pad as usize;
        if let Some(src) = full.data.get(start..start + w as usize) {
            row.copy_from_slice(src);
        }
    }
    Some(out)
}

/// The layer's enabled masks at the context time, flattened to polylines in layer space (for
/// effects that use masks as paths: Stroke, Scribble, Inner/Outer Key, Reshape…).
pub fn shapes(ctx: &EvalCtx, layer: &Layer) -> Vec<assembly_motion_effects::MaskShape> {
    let Some(masks) = layer.masks() else { return Vec::new() };
    let mut out = Vec::new();
    for g in masks.groups().filter(|g| g.enabled) {
        let GroupKind::Mask { inverted, .. } = g.kind else { continue };
        let Some(Value::Path(sp)) = ctx.group_value(layer, g, "path") else { continue };
        let path = assembly_motion_path::to_kurbo(&sp);
        let mut pts: Vec<[f64; 2]> = Vec::new();
        let mut closed = false;
        // 0.05 px: chords of a coarser flattening pull strokes visibly inside curves (the reference motion graphics app frames).
        kurbo::flatten(path.iter(), 0.05, |el| match el {
            assembly_motion_path::PathEl::MoveTo(p) | assembly_motion_path::PathEl::LineTo(p) if pts.last() != Some(&[p.x, p.y]) => pts.push([p.x, p.y]),
            assembly_motion_path::PathEl::ClosePath => closed = true,
            _ => {}
        });
        if closed && pts.len() > 1 && pts.first() == pts.last() {
            pts.pop();
        }
        out.push(assembly_motion_effects::MaskShape { name: g.name.clone(), points: pts, closed: closed || sp.closed, inverted });
    }
    out
}

/// Apply the layer's masks to its buffer.
/// Returns whether any mask was applied.
pub fn apply(ctx: &EvalCtx, layer: &Layer, buf: &mut Buf, blur: MaskBlur) -> bool {
    let m = Mat3::translate(vec2(buf.offset[0], buf.offset[1])) * Mat3::scale(vec2(buf.scale, buf.scale));
    apply_px(ctx, layer, &mut buf.img, &m, blur)
}

/// Apply the layer's masks to `img`, whose pixels sit at layer point → pixel matrix `m` (any
/// affine: a layer buffer, or a layer drawn straight at its output transform).
pub fn apply_px(ctx: &EvalCtx, layer: &Layer, img: &mut Image, m: &Mat3, blur: MaskBlur) -> bool {
    let Some(masks) = layer.masks() else { return false };
    let list: Vec<_> = masks.groups().filter(|g| g.enabled && matches!(g.kind, GroupKind::Mask { mode, .. } if mode != MaskMode::None)).collect();
    if list.is_empty() {
        return false;
    }
    // Open paths never change alpha in the reference motion graphics app (they only feed effects): treated like mode None.
    let list: Vec<_> = list.into_iter().filter(|g| matches!(ctx.group_value(layer, g, "path"), Some(Value::Path(sp)) if sp.closed)).collect();
    if list.is_empty() {
        return false;
    }
    let px = Px { w: img.width, h: img.height, m: *m };
    let n = (img.width * img.height) as usize;
    // The reference motion graphics app starts from an opaque layer when the first mask removes (Subtract, Intersect, Darken);
    // Add / Lighten / Difference start from a transparent one (same result for a lone mask).
    let first_full = matches!(list[0].kind, GroupKind::Mask { mode: MaskMode::Subtract | MaskMode::Intersect | MaskMode::Darken, .. });
    let mut acc = vec![if first_full { 1.0f32 } else { 0.0 }; n];
    for g in list {
        let GroupKind::Mask { mode, inverted, .. } = g.kind else { continue };
        let Some(mut cov) = coverage(ctx, layer, g, &px, blur) else { continue };
        let op = (ctx.f(layer, g, "opacity", 100.0) / 100.0) as f32;
        cov.data.par_iter_mut().for_each(|c| {
            if inverted {
                *c = 1.0 - *c;
            }
            *c *= op;
        });
        acc.par_iter_mut().zip(cov.data.par_iter()).for_each(|(a, &c)| {
            *a = match mode {
                MaskMode::Add => *a + c - *a * c,
                MaskMode::Subtract => *a * (1.0 - c),
                MaskMode::Intersect => *a * c,
                MaskMode::Lighten => a.max(c),
                MaskMode::Darken => a.min(c),
                MaskMode::Difference => (*a - c).abs(),
                MaskMode::None => *a,
            };
        });
    }
    img.mul_mask(&acc);
    true
}
