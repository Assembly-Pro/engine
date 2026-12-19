//! Plug-in clip effects ([`assembly_project::effect::is_plugin_effect`]): the working image goes to
//! the plug-in as premultiplied, gamma-encoded RGBA (the plug-in API contract, the same pixels a
//! motion graphic layer hands it) and comes back decoded. A plug-in that fails (an error, a trap,
//! running out of fuel) or one that is not installed leaves the image unchanged.

use assembly_color::{linear_to_srgb, srgb_to_linear};
use assembly_project::{EffectInstance, ParamKind};

use crate::effects::FxCtx;
use crate::image::Image;

/// Run `e` when it is a plug-in effect; false for every other effect.
pub(crate) fn apply(img: &mut Image, e: &EffectInstance, cx: &FxCtx) -> bool {
    let Some(def) = assembly_project::effect::find_plugin_effect(&e.effect) else { return false };
    let Some(run) = assembly_project::effect::plugin_renderer() else { return true };
    let (w, h) = (img.w, img.h);
    let mut flat = Vec::with_capacity(def.params.len() * 2);
    for p in &def.params {
        match &p.kind {
            ParamKind::Point => {
                let v = e.vec2_at(p.id, cx.t);
                let (fx, fy) = assembly_project::effect::plugin_point_default(def.id, p.id).unwrap_or((0.5, 0.5));
                flat.push(if v.x.is_finite() { v.x * cx.px_scale as f64 } else { fx * w as f64 });
                flat.push(if v.y.is_finite() { v.y * cx.px_scale as f64 } else { fy * h as f64 });
            }
            ParamKind::Color => {
                let c = e.param(p.id).and_then(|q| q.value_at(cx.t).as_color()).or_else(|| p.default.as_color()).unwrap_or([1.0; 4]);
                flat.extend(c.iter().map(|v| *v as f64));
            }
            _ => flat.push(e.f64_at(p.id, cx.t)),
        }
    }
    let mut px: Vec<[f32; 4]> = img
        .px
        .chunks_exact(4)
        .map(|c| {
            let a = c[3];
            if a <= 0.0 {
                return [0.0; 4];
            }
            let enc = |v: f32| linear_to_srgb((v / a).max(0.0)) * a;
            [enc(c[0]), enc(c[1]), enc(c[2]), a]
        })
        .collect();
    if run(def.id, &mut px, w as u32, h as u32, &flat, cx.seconds, cx.px_scale as f64).is_err() {
        return true;
    }
    for (c, p) in img.px.chunks_exact_mut(4).zip(&px) {
        let a = p[3];
        if !a.is_finite() || a <= 0.0 {
            c.copy_from_slice(&[0.0; 4]);
            continue;
        }
        let dec = |v: f32| if v.is_finite() { srgb_to_linear((v / a).max(0.0)) * a } else { 0.0 };
        c.copy_from_slice(&[dec(p[0]), dec(p[1]), dec(p[2]), a.min(1.0)]);
    }
    true
}
