//! GPU effects, shapes and bevels (kernels in `shaders/fx_extra.wgsl`, every entry point
//! prefixed `fxe_`): Circle, Ellipse, Iris Wipe, Bevel Alpha, Bevel Edges and Gaussian Blur
//! (Legacy), with the CPU effects' exact steps. Radii, feathers, light directions and Iris
//! Wipe's polygon are computed on the CPU in f64 as the CPU effect does; the kernels work
//! relative to the shape's centre.

use assembly_motion_effects::EffectCtx;
use assembly_motion_raster::Image;

use crate::context::{Enc, Params};
use crate::effects::GBuf;

/// Compute entry points in `fx_extra.wgsl`.
pub(crate) const KERNELS: &[&str] = &["fxe_circle", "fxe_ellipse", "fxe_iris", "fxe_alpha", "fxe_bevel_alpha", "fxe_bevel_edges"];

/// Effect ids implemented here.
pub(crate) const IDS: &[&str] = &[
    "ec.generate.circle",
    "ec.generate.ellipse",
    "ec.transition.iriswipe",
    "ec.perspective.bevelalpha",
    "ec.perspective.beveledges",
    "ec.obsolete.gaussianlegacy",
    "ec.obsolete.fastblur",
];

/// Run effect `id` (one of [`IDS`]); `None` = this parameter combination runs on the CPU.
pub(crate) fn apply(e: &mut Enc, id: &str, ctx: &EffectCtx, b: GBuf) -> Option<GBuf> {
    match id {
        "ec.generate.circle" => circle(e, ctx, b),
        "ec.generate.ellipse" => ellipse(e, ctx, b),
        "ec.transition.iriswipe" => iris_wipe(e, ctx, b),
        "ec.perspective.bevelalpha" => bevel_alpha(e, ctx, b),
        "ec.perspective.beveledges" => bevel_edges(e, ctx, b),
        "ec.obsolete.gaussianlegacy" | "ec.obsolete.fastblur" => gaussian_legacy(e, ctx, b),
        _ => None,
    }
}

/// A same-size per-pixel kernel over the buffer.
fn run(e: &mut Enc, entry: &str, p: &Params, mut b: GBuf, aux: Option<&crate::context::GpuImage>, data: Option<&wgpu::Buffer>) -> Option<GBuf> {
    let out = e.scratch(b.img.width, b.img.height);
    e.pixels(entry, p, &b.img, aux, &out, data);
    b.img = out;
    Some(b)
}

fn f4(v: [f64; 4]) -> [f32; 4] {
    v.map(|x| x as f32)
}

// ---------------------------------------------------------------- Circle (generate::circle)

fn circle(e: &mut Enc, ctx: &EffectCtx, b: GBuf) -> Option<GBuf> {
    let pr = ctx.params;
    let c = b.to_px(pr.v2("center"));
    let (ro, ri, f_out, f_in) = assembly_motion_effects::circle_edges(ctx, b.scale);
    let color = pr.color("color");
    let mut p = Params::default();
    p.u[0] = [crate::fx_generate::gen_mode(pr.e("blendingMode")), ri.is_some() as u32, pr.b("invert") as u32, 0];
    p.f[0] = f4([c.0, c.1, ro, ri.unwrap_or(0.0)]);
    p.f[1] = [f_out as f32, f_in as f32, pr.f("opacity") as f32 / 100.0, 0.0];
    p.f[2] = [color[0], color[1], color[2], 0.0];
    run(e, "fxe_circle", &p, b, None, None)
}

// ---------------------------------------------------------------- Ellipse (generate2::ellipse)

fn ellipse(e: &mut Enc, ctx: &EffectCtx, b: GBuf) -> Option<GBuf> {
    let pr = ctx.params;
    let c = b.to_px(pr.v2("center"));
    let c = (c.0 + 0.5 * b.scale, c.1 + 0.5 * b.scale);
    let rx = (pr.f("width") * b.scale * 0.5).max(0.5);
    let ry = (pr.f("height") * b.scale * 0.5).max(0.5);
    let half = (pr.f("thickness") * b.scale * 0.5).max(0.25);
    let soft = (pr.f("softness") / 100.0).clamp(0.0, 1.0);
    let (inside, outside) = (pr.color("insideColor"), pr.color("outsideColor"));
    let mut p = Params::default();
    p.u[0][1] = pr.b("compositeOnOriginal") as u32;
    p.f[0] = f4([c.0, c.1, rx, ry]);
    p.f[1] = [half as f32, soft as f32, 0.0, 0.0];
    p.f[2] = [inside[0], inside[1], inside[2], 0.0];
    p.f[3] = [outside[0], outside[1], outside[2], 0.0];
    run(e, "fxe_ellipse", &p, b, None, None)
}

// ---------------------------------------------------------------- Iris Wipe (transition::iris_wipe)

fn iris_wipe(e: &mut Enc, ctx: &EffectCtx, b: GBuf) -> Option<GBuf> {
    let pr = ctx.params;
    let outer = pr.f("outerRadius").max(0.0) * b.scale;
    if outer <= 0.0 {
        return Some(b);
    }
    let n = (pr.f("points").round().clamp(6.0, 64.0) as usize) / 2;
    let star = pr.b("useInnerRadius");
    let inner = if star { pr.f("innerRadius").max(0.0) * b.scale } else { outer };
    let rot = pr.f("rotation").to_radians();
    let c = b.to_px(pr.v2("center"));
    let m = if star { n * 2 } else { n };
    let step = std::f64::consts::TAU / m as f64;
    let verts: Vec<f32> = (0..m)
        .flat_map(|i| {
            let r = if star && i % 2 == 1 { inner } else { outer };
            let a = rot + i as f64 * step;
            [(r * a.sin()) as f32, (-r * a.cos()) as f32]
        })
        .collect();
    let buf = e.data(&verts);
    let mut p = Params::default();
    p.u[0][1] = m as u32;
    p.f[0] = f4([c.0, c.1, rot, step]);
    p.f[1] = f4([pr.f("feather") * b.scale, outer.min(inner), outer, 0.0]);
    if pr.f("feather") * b.scale <= 0.0 {
        // Unfeathered: transition::iris_coverage (sub-row scan of the grown polygon), built on
        // the CPU and applied from aux.x.
        let abs: Vec<(f64, f64)> = verts.chunks_exact(2).map(|v| (c.0 + v[0] as f64, c.1 + v[1] as f64)).collect();
        let cov = assembly_motion_effects::iris_coverage(&abs, b.img.width as usize, b.img.height as usize);
        let mut mask = Image::new(b.img.width, b.img.height);
        for (px, &v) in mask.data.iter_mut().zip(&cov.data) {
            *px = [v, 0.0, 0.0, 0.0];
        }
        let aux = e.g.upload_image(&mask)?;
        p.u[0][2] = 1;
        return run(e, "fxe_iris", &p, b, Some(&aux), Some(&buf));
    }
    run(e, "fxe_iris", &p, b, None, Some(&buf))
}

// ---------------------------------------------------------------- Bevels (perspective.rs)

fn bevel_alpha(e: &mut Enc, ctx: &EffectCtx, b: GBuf) -> Option<GBuf> {
    let pr = ctx.params;
    let t = pr.f("edgeThickness") * b.scale;
    let inten = pr.f("lightIntensity") as f32;
    if t <= 0.0 || inten == 0.0 {
        return Some(b);
    }
    let light = pr.color("lightColor");
    let ang = pr.f("lightAngle").to_radians();
    // The blurred alpha and the shaded band (perspective::bevel_alpha_planes, a distance
    // transform) are built on the CPU from the read-back alpha; aux = (blurred alpha, band).
    let img = e.download(&b.img)?;
    let (h, band) = assembly_motion_effects::bevel_alpha_planes(&assembly_motion_effects::util::Plane::alpha(&img), t);
    let mut planes = Image::new(img.width, img.height);
    for ((px, &hv), &bv) in planes.data.iter_mut().zip(&h.data).zip(&band.data) {
        *px = [hv, bv, 0.0, 0.0];
    }
    let aux = e.g.upload_image(&planes)?;
    let mut p = Params::default();
    p.f[0] = f4([ang.sin(), -ang.cos(), 0.0, assembly_motion_effects::bevel_alpha_gain(t)]);
    p.f[1] = [light[0], light[1], light[2], inten];
    run(e, "fxe_bevel_alpha", &p, b, Some(&aux), None)
}

fn bevel_edges(e: &mut Enc, ctx: &EffectCtx, b: GBuf) -> Option<GBuf> {
    let pr = ctx.params;
    let t = pr.f("edgeThickness").clamp(0.0, 0.5) * ctx.layer_size[0].min(ctx.layer_size[1]) * b.scale;
    let inten = pr.f("lightIntensity") as f32;
    if t <= 0.0 || inten == 0.0 {
        return Some(b);
    }
    // The bevelled box is the visible content's bounds (perspective::bevel_edges_rect), found
    // on the read-back image.
    let img = e.download(&b.img)?;
    let Some((x0, y0, w, h)) = assembly_motion_effects::bevel_edges_rect(&img) else { return Some(b) };
    let light = pr.color("lightColor");
    let l = assembly_motion_effects::bevel_edges_dir(pr.f("lightAngle"));
    let mut p = Params::default();
    p.f[0] = f4([l[0], l[1], 0.0, t]);
    p.f[1] = [light[0], light[1], light[2], inten];
    p.f[2] = f4([x0, y0, w, h]);
    run(e, "fxe_bevel_edges", &p, b, None, None)
}

// ---------------------------------------------------------------- Gaussian Blur (Legacy) (obsolete.rs)

fn gaussian_legacy(e: &mut Enc, ctx: &EffectCtx, mut b: GBuf) -> Option<GBuf> {
    let (sx, sy, repeat) = assembly_motion_effects::legacy_blur(ctx, b.scale);
    if sx <= 0.0 && sy <= 0.0 {
        return Some(b);
    }
    if !repeat {
        b.pad(e, (sx.max(sy) * 3.0).ceil() as u32)?;
    }
    b.img = crate::fx_stylize::gaussian_sampled(e, b.img, sx, sy, repeat);
    Some(b)
}
