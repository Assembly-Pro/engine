//! Dissolves (the classic Cross Dissolve / Dip / Film / Additive family stays in `legacy.rs`,
//! whose output the golden images pin).

use super::{Tx, add_light, bell, blurred, fbm, hash, luma, mid_mix, mix, paint, scale4, smoothstep};
use crate::image::Image;

/// Perceptual (≈ gamma 2.2) luma of a premultiplied linear pixel, 0..1.
pub(crate) fn perceptual_luma(c: [f32; 4]) -> f32 {
    luma(c).clamp(0.0, 1.0).powf(1.0 / 2.2)
}

/// Mosaic's numbers (also the GPU mix's): block size, the A→B mix and per-block dissolve.
pub(crate) fn mosaic_params(t: &Tx) -> (f32, f32, bool) {
    let max = t.px("block_size").max(1.0);
    (1.0 + (max - 1.0) * bell(t.p), mid_mix(t.p), t.flag("dissolve"))
}

/// Blur Dissolve's numbers (also the GPU mix's): A's and B's blur sigma and the A→B mix.
pub(crate) fn blur_params(t: &Tx) -> (f32, f32, f32) {
    let (p, sigma) = (t.p, t.px("blur") * 0.5);
    (sigma * smoothstep(0.0, 0.6, p), sigma * (1.0 - smoothstep(0.4, 1.0, p)), smoothstep(0.25, 0.75, p))
}

/// Burn Alpha's numbers (also the GPU mix's).
pub(crate) struct Burn {
    pub col: [f32; 4],
    pub soft: f32,
    pub seed: u32,
    pub scale: f32,
    pub thr: f32,
    pub fade: f32,
}

pub(crate) fn burn_params(t: &Tx) -> Burn {
    let p = t.p;
    let soft = t.frac("softness").clamp(0.01, 1.0) * 0.3;
    Burn {
        col: t.color("burn_color"),
        soft,
        seed: t.seed(),
        scale: (220.0 * t.unit()).max(1.0),
        thr: -soft + p * (1.0 + 2.0 * soft),
        fade: (p * 10.0).min((1.0 - p) * 10.0).min(1.0),
    }
}

pub(super) fn apply(id: &str, t: &Tx) -> Option<Image> {
    let p = t.p;
    Some(match id {
        "blur_dissolve" => {
            let (sa, sb, k) = blur_params(t);
            let ba = if k < 1.0 { blurred(t.a, sa) } else { t.a.clone() };
            let bb = if k > 0.0 { blurred(t.b, sb) } else { t.b.clone() };
            ba.lerp(&bb, k)
        }
        "burn_alpha" => {
            let Burn { col, soft, seed, scale, thr, fade } = burn_params(t);
            paint(t.w, t.h, |x, y| {
                let a = t.pa(x, y);
                // burn order: dark areas of A and the noise go first
                let g = 0.55 * fbm(x / scale, y / scale, seed) + 0.45 * (1.0 - perceptual_luma(a));
                let d = g - thr; // < 0 burnt through
                let k = 1.0 - smoothstep(-soft * 0.3, soft * 0.3, d);
                let base = mix(a, t.pb(x, y), k);
                let edge = (-(d / (soft * 0.6)).powi(2)).exp() * fade;
                let charred = if d > 0.0 { 1.0 - 0.6 * (-(d / soft).powi(2)).exp() * fade } else { 1.0 };
                add_light([base[0] * charred, base[1] * charred, base[2] * charred, base[3]], col, edge * 2.0)
            })
        }
        "dip_to_color" => {
            let col = t.color("color");
            let hold = t.frac("hold").clamp(0.0, 0.9);
            let half = (1.0 - hold) / 2.0;
            paint(t.w, t.h, |x, y| {
                if p < half {
                    mix(t.pa(x, y), col, p / half)
                } else if p > 1.0 - half {
                    mix(col, t.pb(x, y), (p - (1.0 - half)) / half)
                } else {
                    col
                }
            })
        }
        "luma_fade" => {
            let soft = t.frac("softness").clamp(0.005, 1.0) * 0.5;
            let from_b = t.choice("source") == 1;
            let inv = t.flag("invert");
            let thr = -soft + p * (1.0 + 2.0 * soft);
            paint(t.w, t.h, |x, y| {
                let (a, b) = (t.pa(x, y), t.pb(x, y));
                let l = perceptual_luma(if from_b { b } else { a });
                let g = if inv { l } else { 1.0 - l };
                mix(a, b, smoothstep(-soft, soft, thr - g))
            })
        }
        "mosaic_transition" => {
            let (bs, k, per_block) = mosaic_params(t);
            paint(t.w, t.h, |x, y| {
                if bs < 1.5 {
                    return mix(t.pa(x, y), t.pb(x, y), k);
                }
                let (bx, by) = ((x / bs).floor(), (y / bs).floor());
                let (sx, sy) = ((bx + 0.5) * bs, (by + 0.5) * bs);
                let kk = if per_block {
                    let r = hash(bx as i32, by as i32, 7);
                    smoothstep(r - 0.15, r + 0.15, k * 1.3 - 0.15)
                } else {
                    k
                };
                mix(t.sac(sx, sy), t.sbc(sx, sy), kk)
            })
        }
        "non_additive_dissolve" => {
            let (ka, kb) = ((2.0 * (1.0 - p)).min(1.0), (2.0 * p).min(1.0));
            paint(t.w, t.h, |x, y| {
                let a = scale4(t.pa(x, y), ka);
                let b = scale4(t.pb(x, y), kb);
                if luma(a) >= luma(b) { a } else { b }
            })
        }
        _ => return None,
    })
}
