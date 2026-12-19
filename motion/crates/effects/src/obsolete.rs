//! Obsolete-category effects: Basic 3D (tilt/swivel the layer in a simple perspective space
//! with an optional specular highlight), Gaussian Blur (Legacy), Fast Blur (Legacy) and Box Blur
//! (Legacy).

use assembly_motion_keyframe::Value;
use assembly_motion_project::ParamUi;
use assembly_motion_raster::gaussian_blur_sampled;
use rayon::prelude::*;

use crate::util::layer_rect;
use crate::{Buf, EffectCtx, EffectSpec, num, p, popup, slider};

fn spec(id: &'static str, name: &'static str, params: Vec<crate::ParamSpec>, render: crate::RenderFn) -> EffectSpec {
    EffectSpec { id, name, category: "Obsolete", params, render, gpu: false, float: true }
}

// ---------------------------------------------------------------- Basic 3D

fn basic_3d(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let swivel = ctx.params.f("swivel").to_radians();
    let tilt = ctx.params.f("tilt").to_radians();
    let dist = ctx.params.f("distanceToImage") * b.scale;
    let spec_on = ctx.params.b("specularHighlight");
    let wire = ctx.params.b("preview/drawPreviewWireframe");
    if swivel == 0.0 && tilt == 0.0 && dist == 0.0 && !spec_on && !wire {
        return b;
    }
    let (lx, ly, lw, lh) = layer_rect(ctx, &b);
    let (cx, cy) = (lx + lw * 0.5, ly + lh * 0.5);
    // Eye on the -z axis at a focal distance comparable to a 50 mm lens.
    let f = lw.max(lh).max(1.0) * 1.4;
    // Plane basis after Y (swivel) then X (tilt) rotations.
    let (cs, ss) = (swivel.cos(), swivel.sin());
    let (ct, st) = (tilt.cos(), tilt.sin());
    let ux = [cs, 0.0, -ss];
    let uy = [ss * st, ct, cs * st];
    let n = [ss * ct, -st, cs * ct];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let src = b.img.clone();
    let light = {
        let l = [-0.5f64, -0.6, -1.0];
        let k = 1.0 / dot(l, l).sqrt();
        l.map(|v| v * k)
    };
    b.img.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            // Ray from the eye (0, 0, -f) through the pixel on the z = 0 plane (centre-relative).
            let d = [x as f64 + 0.5 - cx, y as f64 + 0.5 - cy, f];
            let o = [0.0, 0.0, -f];
            let denom = dot(d, n);
            if denom.abs() < 1e-9 {
                *px = [0.0; 4];
                continue;
            }
            let pc = [0.0, 0.0, dist];
            let t = dot([pc[0] - o[0], pc[1] - o[1], pc[2] - o[2]], n) / denom;
            if t <= 0.0 {
                *px = [0.0; 4];
                continue;
            }
            let hit = [o[0] + d[0] * t - pc[0], o[1] + d[1] * t - pc[1], o[2] + d[2] * t - pc[2]];
            let (u, v) = (dot(hit, ux), dot(hit, uy));
            let mut c = src.sample_bilinear(cx + u, cy + v);
            if spec_on && c[3] > 0.0 {
                // Reflect the view direction about the normal and compare with the light.
                let dl = dot(d, d).sqrt();
                let dv = d.map(|v| v / dl);
                let k = 2.0 * dot(dv, n);
                let r = [dv[0] - k * n[0], dv[1] - k * n[1], dv[2] - k * n[2]];
                let s = (-dot(r, light)).max(0.0).powi(40) as f32;
                let a = c[3];
                for ch in c.iter_mut().take(3) {
                    *ch += s * a * (1.0 - *ch / a.max(1e-6)).max(0.0);
                }
            }
            if wire {
                let e = (u.abs() - lw * 0.5).abs().min((v.abs() - lh * 0.5).abs());
                if e < 0.75 && u.abs() <= lw * 0.5 + 0.75 && v.abs() <= lh * 0.5 + 0.75 {
                    c = [1.0, 1.0, 1.0, 1.0];
                }
            }
            *px = c;
        }
    });
    b
}

// ---------------------------------------------------------------- Gaussian Blur (Legacy), Fast Blur (Legacy)

/// Gaussian Blur (Legacy)'s sigma: The reference motion graphics app 22.6 (gaussianlegacy-4) fits a sampled Gaussian of
/// sigma = Blurriness / 1.86. Fast Blur (Legacy) uses it too (the reference motion graphics app documents the two as giving
/// nearly the same result; no Fast Blur frame yet).
pub fn legacy_blur_sigma(blurriness: f64) -> f64 {
    blurriness.max(0.0) / 1.86
}

/// Gaussian Blur (Legacy) / Fast Blur (Legacy): (sigma x, sigma y, repeat edge pixels).
pub fn legacy_blur(ctx: &EffectCtx, scale: f64) -> (f64, f64, bool) {
    let s = legacy_blur_sigma(ctx.params.f("blurriness")) * scale;
    let (kx, ky) = match ctx.params.e("blurDimensions") {
        1 => (1.0, 0.0),
        2 => (0.0, 1.0),
        _ => (1.0, 1.0),
    };
    (s * kx, s * ky, ctx.adjustment || ctx.params.b("repeatEdge"))
}

/// Box Blur (Legacy) (the reference motion graphics app's obsolete `ADBE Box Blur`): Iterations box passes, each Blur Radius / 2
/// wide either side. The reference motion graphics app 22.6, measured (boxblur-legacy-4): Radius 4 with the default 3 Iterations
/// matches radius-2 passes within 5 levels (radius-4 passes, as Fast Box Blur, were 60 levels off).
fn box_legacy(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let r = (ctx.params.f("radius") * b.scale / 2.0).round().max(0.0) as usize;
    if r == 0 {
        return b;
    }
    let it = ctx.params.f("iterations").round().clamp(1.0, 50.0) as usize;
    let (kx, ky) = match ctx.params.e("blurDimensions") {
        1 => (1, 0),
        2 => (0, 1),
        _ => (1, 1),
    };
    let repeat = ctx.params.b("repeatEdge") || ctx.adjustment;
    if !repeat {
        b.pad((r * it) as u32 + 1);
    }
    b.img = assembly_motion_raster::box_blur(&b.img, r * kx, r * ky, it, repeat);
    b
}

fn gaussian_legacy(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let (sx, sy, repeat) = legacy_blur(ctx, b.scale);
    if sx <= 0.0 && sy <= 0.0 {
        return b;
    }
    if !repeat {
        b.pad((sx.max(sy) * 3.0).ceil() as u32);
    }
    b.img = gaussian_blur_sampled(&b.img, sx, sy, repeat);
    b
}

pub fn specs() -> Vec<EffectSpec> {
    vec![
        spec(
            "ec.obsolete.basic3d",
            "Basic 3D",
            vec![
                p("swivel", "Swivel", num(0.0), ParamUi::Angle),
                p("tilt", "Tilt", num(0.0), ParamUi::Angle),
                p("distanceToImage", "Distance to Image", num(0.0), slider(-1000.0, 30000.0, -100.0, 100.0, 1)),
                p("specularHighlight", "Specular Highlight", Value::Bool(false), ParamUi::Checkbox),
                p("preview/drawPreviewWireframe", "Draw Preview Wireframe", Value::Bool(false), ParamUi::Checkbox),
            ],
            basic_3d,
        ),
        spec(
            "ec.obsolete.gaussianlegacy",
            "Gaussian Blur (Legacy)",
            vec![
                p("blurriness", "Blurriness", num(0.0), slider(0.0, 1000.0, 0.0, 50.0, 1)),
                p("blurDimensions", "Blur Dimensions", Value::Enum(0), popup(&["Horizontal and Vertical", "Horizontal", "Vertical"])),
            ],
            gaussian_legacy,
        ),
        spec(
            "ec.obsolete.fastblur",
            "Fast Blur (Legacy)",
            vec![
                p("blurriness", "Blurriness", num(0.0), slider(0.0, 1000.0, 0.0, 50.0, 1)),
                p("blurDimensions", "Blur Dimensions", Value::Enum(0), popup(&["Horizontal and Vertical", "Horizontal", "Vertical"])),
                p("repeatEdge", "Repeat Edge Pixels", Value::Bool(false), ParamUi::Checkbox),
            ],
            gaussian_legacy,
        ),
        spec(
            "ec.obsolete.boxblur",
            "Box Blur (Legacy)",
            vec![
                p("radius", "Blur Radius", num(0.0), slider(0.0, 1000.0, 0.0, 50.0, 1)),
                p("iterations", "Iterations", num(3.0), slider(1.0, 50.0, 1.0, 5.0, 0)),
                p("blurDimensions", "Blur Dimensions", Value::Enum(0), popup(&["Horizontal and Vertical", "Horizontal", "Vertical"])),
                p("repeatEdge", "Repeat Edge Pixels", Value::Bool(false), ParamUi::Checkbox),
            ],
            box_legacy,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EffectEnv, run_fx};
    use assembly_motion_raster::Image;

    fn ramp() -> Image {
        let mut img = Image::new(20, 12);
        for y in 0..12 {
            for x in 0..20 {
                img.set(x, y, [x as f32 / 20.0, y as f32 / 12.0, 0.5, 1.0]);
            }
        }
        img
    }

    #[test]
    fn basic_3d_zero_identity_swivel_narrows_and_is_deterministic() {
        let img = ramp();
        let id = run_fx("ec.obsolete.basic3d", &[], img.clone(), 0.0, EffectEnv::default());
        assert_eq!(id.img.data, img.data);
        let flat =
            run_fx("ec.obsolete.basic3d", &[("distanceToImage", num(0.0)), ("specularHighlight", Value::Bool(false))], img.clone(), 0.0, EffectEnv::default());
        assert_eq!(flat.img.data, img.data);
        let sw = run_fx("ec.obsolete.basic3d", &[("swivel", num(60.0))], img.clone(), 0.0, EffectEnv::default());
        assert_eq!(sw.img.get(0, 6)[3], 0.0, "edges uncovered after swivel");
        assert!(sw.img.get(10, 6)[3] > 0.99);
        let again = run_fx("ec.obsolete.basic3d", &[("swivel", num(60.0))], img.clone(), 0.0, EffectEnv::default());
        assert_eq!(sw.img.data, again.img.data);
        let far = run_fx("ec.obsolete.basic3d", &[("distanceToImage", num(20.0))], img, 0.0, EffectEnv::default());
        assert_eq!(far.img.get(0, 0)[3], 0.0, "farther image is smaller");
    }

    #[test]
    fn gaussian_legacy_zero_identity_and_blurs() {
        let mut img = Image::new(15, 15);
        img.set(7, 7, [1.0, 1.0, 1.0, 1.0]);
        let id = run_fx("ec.obsolete.gaussianlegacy", &[], img.clone(), 0.0, EffectEnv::default());
        assert_eq!(id.img.data, img.data);
        let out = run_fx("ec.obsolete.gaussianlegacy", &[("blurriness", num(4.0))], img.clone(), 0.0, EffectEnv::default());
        let total: f32 = out.img.data.iter().map(|p| p[3]).sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
        let c = out.img.width / 2;
        assert!(out.img.get(c as i64, c as i64)[3] < 0.5);
    }

    #[test]
    fn legacy_blur_sigma_like_ae_and_fast_blur_repeats_edges() {
        // The reference motion graphics app 22.6 gaussianlegacy-4: a hard edge blurred by Blurriness 4 reads 151 / 255 half a
        // pixel inside and 62 / 255 2.5 px outside (sampled Gaussian, sigma 2.15).
        let mut img = Image::new(40, 9);
        for y in 0..9 {
            for x in 20..40 {
                img.set(x, y, [1.0; 4]);
            }
        }
        let out = run_fx("ec.obsolete.gaussianlegacy", &[("blurriness", num(4.0)), ("blurDimensions", Value::Enum(1))], img.clone(), 0.0, EffectEnv::default());
        let a = |x: i64| out.img.get(x + out.offset[0] as i64, 4 + out.offset[1] as i64)[3] * 255.0;
        assert!((a(20) - 151.0).abs() < 2.0 && (a(18) - 62.0).abs() < 2.0, "{} {}", a(20), a(18));
        // Fast Blur (Legacy) blurs the same; Repeat Edge Pixels keeps the edge opaque.
        let fast = run_fx("ec.obsolete.fastblur", &[("blurriness", num(4.0)), ("blurDimensions", Value::Enum(1))], img.clone(), 0.0, EffectEnv::default());
        assert_eq!(fast.img.data, out.img.data);
        let rep = run_fx("ec.obsolete.fastblur", &[("blurriness", num(4.0)), ("repeatEdge", Value::Bool(true))], img, 0.0, EffectEnv::default());
        assert_eq!(rep.offset, [0.0, 0.0]);
        assert!(rep.img.get(39, 4)[3] > 0.999);
    }

    #[test]
    fn box_blur_legacy_is_three_half_radius_passes() {
        let mut img = Image::new(24, 9);
        for y in 0..9 {
            for x in 8..16 {
                img.set(x, y, [1.0, 0.5, 0.25, 1.0]);
            }
        }
        let out = run_fx("ec.obsolete.boxblur", &[("radius", num(4.0)), ("repeatEdge", Value::Bool(true))], img.clone(), 0.0, EffectEnv::default());
        let want = assembly_motion_raster::box_blur(&img, 2, 2, 3, true);
        assert_eq!(out.img.data, want.data);
        assert_eq!(run_fx("ec.obsolete.boxblur", &[], img.clone(), 0.0, EffectEnv::default()).img.data, img.data);
    }

    #[test]
    fn moved_effects_are_obsolete() {
        for id in ["ec.key.luma", "ec.key.spill", "ec.blur.reduceflicker"] {
            assert_eq!(crate::find(id).unwrap().category, "Obsolete", "{id}");
        }
    }
}
