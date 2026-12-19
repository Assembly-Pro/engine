//! Blur & Sharpen, Stylize, Perspective, Channel, Noise and Transition effects.

use assembly_motion_color::luminance;
use assembly_motion_keyframe::Value;
use assembly_motion_project::ParamUi;
use assembly_motion_raster::{Image, gaussian_blur_sampled, hash_noise};
use rayon::prelude::*;

use crate::{Buf, EffectCtx, EffectSpec, col, num, p, popup, slider};

fn spec(id: &'static str, name: &'static str, category: &'static str, params: Vec<crate::ParamSpec>, render: crate::RenderFn) -> EffectSpec {
    EffectSpec { id, name, category, params, render, gpu: false, float: true }
}

/// Gaussian sigma for the reference motion graphics app's Blurriness: The reference motion graphics app 22.6 edge profiles fit a sampled Gaussian with
/// sigma = blurriness / 3.6 (Blurriness 2 to 40, within 2 levels; 1 leaves the image unchanged).
/// Gaussian Blur convolves with that sampled Gaussian (the 3-box approximation was coarse at
/// small sigmas: gaussian-4 mean 0.58 -> 0.23 against the reference motion graphics app).
pub fn blur_sigma(blurriness: f64) -> f64 {
    blurriness.max(0.0) / 3.6
}

/// Drop Shadow's Softness as a Gaussian sigma: The reference motion graphics app 22.6 shadow edges fit a sampled Gaussian with
/// sigma 1.39 at Softness 4 and 2.4 at Softness 10 (not proportional, unlike Gaussian Blur's
/// Blurriness); sigma = 0.6 x Softness^0.6 passes through both. Past the measured Softness 10 the
/// sigma grows by the previous Softness / 3.6 per unit, so large-Softness shadows keep the width
/// they had before the fit (no the reference motion graphics app frame there yet).
pub fn drop_shadow_sigma(softness: f64) -> f64 {
    let s = softness.max(0.0);
    if s <= 10.0 { 0.6 * s.powf(0.6) } else { 0.6 * 10f64.powf(0.6) + (s - 10.0) / 3.6 }
}

fn dims_xy(dim: u32) -> (f64, f64) {
    match dim {
        1 => (1.0, 0.0),
        2 => (0.0, 1.0),
        _ => (1.0, 1.0),
    }
}

fn gaussian(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let s = blur_sigma(ctx.params.f("blurriness")) * b.scale;
    if s <= 0.0 {
        return b;
    }
    let (kx, ky) = dims_xy(ctx.params.e("dimensions"));
    let repeat = ctx.params.b("repeatEdge");
    let pad = (s * 3.0).ceil() as u32;
    if !repeat && !ctx.adjustment {
        b.pad(pad);
    } else if repeat && !ctx.adjustment {
        b.pad_sides(crate::repeat_edge_pads(&ctx.env, b.offset, b.scale, (b.img.width, b.img.height), pad));
    }
    let gamma = blur_gamma(ctx);
    if gamma != 1.0 {
        b.img.map_straight(|c| c.map(|v| v.abs().powf(gamma).copysign(v)));
    }
    b.img = gaussian_blur_sampled(&b.img, s * kx, s * ky, repeat || ctx.adjustment);
    if gamma != 1.0 {
        b.img.map_straight(|c| c.map(|v| v.abs().powf(1.0 / gamma).copysign(v)));
    }
    b
}

/// Gaussian Blur mixes colours in light, not in encoded values: The reference motion graphics app 22.6 (Working Space None)
/// blurs red against green to 204 / 177 at the edge, so straight colour is raised to 2.4,
/// blurred and brought back (the two channels' 2.4 powers sum to 1 within a level). A linear
/// working space is already light. 1 = blur the values as they are. Blur Encoded Values (off by
/// default) blurs the encoded values instead, as web browsers do (CSS `blur()`, `backdrop-filter`):
/// replays of web pages turn it on so blurred stripes keep the browser's brightness.
pub fn blur_gamma(ctx: &EffectCtx) -> f32 {
    if ctx.env.working_linear || ctx.params.b("blurEncoded") { 1.0 } else { 2.4 }
}

fn box_blur(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let r = (ctx.params.f("radius") * b.scale).round().max(0.0) as usize;
    if r == 0 {
        return b;
    }
    let it = ctx.params.f("iterations").round().clamp(1.0, 50.0) as usize;
    let (kx, ky) = dims_xy(ctx.params.e("dimensions"));
    let repeat = ctx.params.b("repeatEdge");
    let pad = (r * it) as u32 + 1;
    if !repeat && !ctx.adjustment {
        b.pad(pad);
    } else if repeat && !ctx.adjustment {
        b.pad_sides(crate::repeat_edge_pads(&ctx.env, b.offset, b.scale, (b.img.width, b.img.height), pad));
    }
    b.img = assembly_motion_raster::box_blur(&b.img, r * kx as usize, r * ky as usize, it, repeat || ctx.adjustment);
    b
}

fn directional(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let len = ctx.params.f("length") * b.scale;
    if len < 0.5 {
        return b;
    }
    if !ctx.adjustment {
        b.pad((1.5 * (0.74 * len + 1.0)).ceil() as u32 + 1);
    }
    b.img = assembly_motion_raster::directional_blur(&b.img, ctx.params.f("direction"), len);
    b
}

/// Radial Blur Zoom: Amount 100 spreads samples over half the distance to the Center (scale
/// 0.75..1.25). The reference motion graphics app 22.6 (radial-zoom-20, fitted: the full distance doubles the streaks).
pub const RADIAL_ZOOM_DIV: f64 = 200.0;

fn radial(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let amt = ctx.params.f("amount");
    let zoom = ctx.params.e("type") == 1;
    let c = b.to_px(ctx.params.v2("center"));
    b.img = assembly_motion_raster::radial_blur(&b.img, c, if zoom { amt / RADIAL_ZOOM_DIV } else { amt }, zoom);
    b
}

/// Unsharp Mask: each channel plus Amount times its difference from a sampled Gaussian of sigma
/// Radius (the reference motion graphics app 22.6, unsharp-100-2: 14 / 0.78 with the 3-box Gaussian -> within 6 levels).
fn unsharp_core(img: &Image, amount: f32, sigma: f64, threshold: f32) -> Image {
    let blurred = gaussian_blur_sampled(img, sigma, sigma, true);
    let mut out = img.clone();
    out.data.par_iter_mut().zip(blurred.data.par_iter()).for_each(|(o, bl)| {
        for c in 0..3 {
            let d = o[c] - bl[c];
            if d.abs() * 255.0 >= threshold {
                o[c] = (o[c] + d * amount).max(0.0);
            }
        }
    });
    out
}

/// Sharpen (the reference motion graphics app 22.6): each channel plus Amount / 64 times its difference from its four
/// neighbours (a cross-shaped Laplacian; a grey dot at Amount 10 dims its neighbours by
/// 0.16 of the step, exactly; outside the layer counts as transparent); alpha stays.
pub const SHARPEN_DIV: f32 = 64.0;

fn sharpen(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let k = ctx.params.f("amount") as f32 / SHARPEN_DIV;
    let src = b.img.clone();
    b.img.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            let (x, y) = (x as i64, y as i64);
            let c = src.get(x, y);
            let n = [src.get(x - 1, y), src.get(x + 1, y), src.get(x, y - 1), src.get(x, y + 1)];
            for ch in 0..3 {
                px[ch] = (c[ch] + k * (4.0 * c[ch] - n.iter().map(|q| q[ch]).sum::<f32>())).clamp(0.0, c[3]);
            }
        }
    });
    b
}

fn unsharp(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let a = ctx.params.f("amount") as f32 / 100.0;
    b.img = unsharp_core(&b.img, a, (ctx.params.f("radius") * b.scale).max(0.1), ctx.params.f("threshold") as f32);
    b
}

/// Position (0 = Color A, 1 = Color B) in Glow's A & B gradient for glow strength `u` (the
/// blurred glow's alpha), as the reference motion graphics app 22.6 renders it: `loops` cycles start at `phase` (revolutions),
/// shaped by Color Looping (0 Sawtooth A>B: A at full strength; 1 Sawtooth B>A; 2 Triangle
/// A>B>A: B at both ends, A half-way; 3 Triangle B>A>B), then the A & B Midpoint `mid` sends
/// position `mid` to the middle of the gradient (piecewise linear).
pub fn glow_ab_t(u: f32, looping: u32, loops: f32, phase: f32, mid: f32) -> f32 {
    let p = u.clamp(0.0, 1.0) * loops.max(0.0) + phase;
    let mut t = p - p.floor();
    if p > 0.0 && t <= 0.0 {
        t = 1.0;
    }
    let tri = (2.0 * t - 1.0).abs();
    let t = match looping {
        0 => 1.0 - t,
        1 => t,
        3 => 1.0 - tri,
        _ => tri,
    };
    let m = mid.clamp(0.01, 0.99);
    if t < m { 0.5 * t / m } else { 0.5 + 0.5 * (t - m) / (1.0 - m) }
}

/// Glow's soft threshold (the reference motion graphics app 22.6): the bright pass ramps from Threshold - 1/16 (not below 0)
/// to Threshold + 1/16 (not above 1), times Glow Intensity, capped at full.
pub fn glow_pass(v: f32, thr: f32, intensity: f32) -> f32 {
    let (lo, hi) = ((thr - 0.0625).max(0.0), (thr + 0.0625).min(1.0));
    (intensity * ((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0)).min(1.0)
}

/// Glow's blur: The reference motion graphics app's Gaussian Blur at Blurriness = Glow Radius x sqrt 2 (sigma = radius / 2.546,
/// fitted on line and edge profiles for radii 2-20).
pub fn glow_sigma(radius: f64) -> f64 {
    (radius * std::f64::consts::SQRT_2 / 3.6).max(0.3)
}

/// Glow's composite of the original `o` and the glow `g` (both premultiplied), as the reference motion graphics app 22.6
/// renders it: the Glow Operation makes `n` (Add: colours add, alpha screens); Composite
/// Original 0 On Top lays the original over `n`, 1 Behind lays `n` over the original, 2 None
/// keeps `n`; colour is capped at the alpha last (the sums underneath stay uncapped).
pub fn glow_composite(o: [f32; 4], g: [f32; 4], op: assembly_motion_color::BlendMode, composite: u32) -> [f32; 4] {
    let n = if op == assembly_motion_color::BlendMode::Add {
        [o[0] + g[0], o[1] + g[1], o[2] + g[2], o[3] + g[3] - o[3] * g[3]]
    } else {
        assembly_motion_color::blend_pixel(op, o, g, 0.0)
    };
    let r = match composite {
        0 => [0, 1, 2, 3].map(|c| o[c] + n[c] * (1.0 - o[3])),
        1 => [0, 1, 2, 3].map(|c| n[c] + o[c] * (1.0 - n[3])),
        _ => n,
    };
    let a = r[3].clamp(0.0, 1.0);
    [r[0].min(a), r[1].min(a), r[2].min(a), a]
}

/// Glow Operation options (blend modes the glow is applied with).
pub const GLOW_OPERATIONS: [&str; 17] = [
    "Normal",
    "Add",
    "Multiply",
    "Screen",
    "Overlay",
    "Soft Light",
    "Hard Light",
    "Color Dodge",
    "Color Burn",
    "Darken",
    "Lighten",
    "Difference",
    "Exclusion",
    "Hue",
    "Saturation",
    "Color",
    "Luminosity",
];

/// Glow's Glow Operation as a blend mode (Add for projects saved before it existed).
pub fn glow_operation(ctx: &EffectCtx) -> assembly_motion_color::BlendMode {
    let name = GLOW_OPERATIONS.get(ctx.params.get("glowOperation").map(|v| v.as_enum()).unwrap_or(1) as usize).copied().unwrap_or("Add");
    assembly_motion_color::BlendMode::ALL.iter().copied().find(|m| m.label() == name).unwrap_or(assembly_motion_color::BlendMode::Add)
}

/// Glow's Arbitrary Map: red, green and blue curves of the glow brightness, as Curves point
/// lists `x,y …` separated by `|` (an empty or missing curve is the identity).
fn glow_map(s: &str) -> Vec<Option<crate::Curve>> {
    let mut parts = s.split('|');
    (0..3).map(|_| parts.next().and_then(crate::Curve::parse)).collect()
}

fn glow(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let thr = ctx.params.f("threshold") as f32 / 100.0;
    let radius = ctx.params.f("radius") * b.scale;
    let intensity = ctx.params.f("intensity") as f32;
    let alpha_based = ctx.params.e("based") == 0;
    let colors = ctx.params.e("colors");
    let arbitrary = (colors == 2).then(|| glow_map(ctx.params.s("arbitraryMap")));
    let glow_op = glow_operation(ctx);
    let looping = ctx.params.e("colorLooping");
    let loops = ctx.params.f("colorLoops") as f32;
    let phase = (ctx.params.f("colorPhase") / 360.0) as f32;
    let mid = ctx.params.f("abMidpoint") as f32 / 100.0;
    // Based on alpha with Original Colors glows white to black (the reference motion graphics app 22.6).
    let (ca, cb) = if colors == 1 { (ctx.params.color("colorA"), ctx.params.color("colorB")) } else { ([1.0; 4], [0.0; 4]) };
    // Original Colors from the colour channels glow each channel; every other mode glows one
    // strength `u` that the A & B gradient (or the map) colours after the blur.
    let per_channel = colors == 0 && !alpha_based;
    let (kx, ky) = dims_xy(ctx.params.e("glowDimensions"));
    let sigma = glow_sigma(radius);
    if !ctx.adjustment {
        b.pad((sigma * 3.0).ceil() as u32 + 2);
    }
    // Bright pass. Per channel (Intensity applied here, capped) the glow's alpha is the
    // layer's own (blurred), so dark areas glow black around their edges, as in the reference motion graphics app.
    let mut bright = b.img.clone();
    bright.data.par_iter_mut().for_each(|px| {
        let a = px[3];
        if a <= 0.0 {
            *px = [0.0; 4];
        } else if per_channel {
            *px = [glow_pass(px[0] / a, thr, intensity) * a, glow_pass(px[1] / a, thr, intensity) * a, glow_pass(px[2] / a, thr, intensity) * a, a];
        } else {
            // The strength comes from the alpha, or from the premultiplied colour's luminance
            // (a half-transparent layer glows less); Intensity applies after the blur.
            let m = glow_pass(if alpha_based { a } else { luminance(px[0], px[1], px[2]) }, thr, 1.0);
            *px = [m; 4];
        }
    });
    let blurred = gaussian_blur_sampled(&bright, sigma * kx, sigma * ky, false);
    let composite = ctx.params.e("operation");
    b.img.data.par_iter_mut().zip(blurred.data.par_iter()).for_each(|(o, g)| {
        let mut g = *g;
        if !per_channel {
            let t = glow_ab_t(g[3], looping, loops, phase, mid);
            let u = (g[3] * intensity).min(1.0);
            let c = match &arbitrary {
                Some(map) => [0, 1, 2].map(|i| map[i].as_ref().map_or(1.0 - t, |cv| cv.eval(1.0 - t))),
                None => [0, 1, 2].map(|i| ca[i] + (cb[i] - ca[i]) * t),
            };
            g = [c[0] * u, c[1] * u, c[2] * u, u];
        }
        *o = glow_composite(*o, g, glow_op, composite);
    });
    b
}

fn drop_shadow(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let color = ctx.params.color("color");
    let opacity = ctx.params.f("opacity") as f32 / 100.0;
    let dir = ctx.params.f("direction").to_radians();
    let dist = ctx.params.f("distance") * b.scale;
    let soft = ctx.params.f("softness") * b.scale;
    let only = ctx.params.b("shadowOnly");
    let pad = (dist + soft * 1.5).ceil() as u32 + 2;
    if !ctx.adjustment {
        b.pad(pad);
    }
    // The reference motion graphics app 22.6 moves the shadow by whole pixels (Distance 5 at 135 degrees: 3 px each way) and
    // softens it with a sampled Gaussian of [`drop_shadow_sigma`].
    let (dx, dy) = ((dir.sin() * dist).trunc(), (-dir.cos() * dist).trunc());
    let mut sh = Image::new(b.img.width, b.img.height);
    let src = &b.img;
    sh.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            let a = src.sample_bilinear(x as f64 + 0.5 - dx, y as f64 + 0.5 - dy)[3] * opacity * color[3];
            *px = [color[0] * a, color[1] * a, color[2] * a, a];
        }
    });
    if soft > 0.0 {
        let s = drop_shadow_sigma(ctx.params.f("softness")) * b.scale;
        sh = gaussian_blur_sampled(&sh, s, s, false);
    }
    if !only {
        sh.data.par_iter_mut().zip(b.img.data.par_iter()).for_each(|(s, o)| {
            let k = 1.0 - o[3];
            for c in 0..4 {
                s[c] = o[c] + s[c] * k;
            }
        });
    }
    b.img = sh;
    b
}

/// Invert's Channel options (the reference motion graphics app order): RGB / HLS / YIQ groups, each followed by its
/// single channels, then Alpha.
pub const INVERT_CHANNELS: [&str; 13] =
    ["RGB", "Red", "Green", "Blue", "HLS", "Hue", "Lightness", "Saturation", "YIQ", "Luminance", "In Phase Chrominance", "Quadrature Chrominance", "Alpha"];
/// Index of "Alpha" in [`INVERT_CHANNELS`].
pub const INVERT_ALPHA: u32 = 12;

fn rgb_to_yiq(c: [f32; 3]) -> [f32; 3] {
    [0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2], 0.596 * c[0] - 0.274 * c[1] - 0.322 * c[2], 0.211 * c[0] - 0.523 * c[1] + 0.312 * c[2]]
}

fn yiq_to_rgb(c: [f32; 3]) -> [f32; 3] {
    [c[0] + 0.956 * c[1] + 0.621 * c[2], c[0] - 0.272 * c[1] - 0.647 * c[2], c[0] - 1.106 * c[1] + 1.703 * c[2]]
}

/// Invert straight colour `s` in the colour space / channel `ch` (an [`INVERT_CHANNELS`] index
/// other than Alpha).
fn invert_color(ch: u32, s: [f32; 3]) -> [f32; 3] {
    match ch {
        1 => [1.0 - s[0], s[1], s[2]],
        2 => [s[0], 1.0 - s[1], s[2]],
        3 => [s[0], s[1], 1.0 - s[2]],
        4..=7 => {
            let (mut h, mut sat, mut l) = assembly_motion_color::rgb_to_hsl(s[0], s[1], s[2]);
            if matches!(ch, 4 | 5) {
                h = 1.0 - h;
            }
            if matches!(ch, 4 | 6) {
                l = 1.0 - l;
            }
            if matches!(ch, 4 | 7) {
                sat = 1.0 - sat;
            }
            let (r, g, b) = assembly_motion_color::hsl_to_rgb(h, sat, l);
            [r, g, b]
        }
        8..=11 => {
            // Y inverts around 1, the (signed) chrominance axes around 0.
            let mut q = rgb_to_yiq(s);
            if matches!(ch, 8 | 9) {
                q[0] = 1.0 - q[0];
            }
            if matches!(ch, 8 | 10) {
                q[1] = -q[1];
            }
            if matches!(ch, 8 | 11) {
                q[2] = -q[2];
            }
            yiq_to_rgb(q).map(|v| v.max(0.0))
        }
        _ => [1.0 - s[0], 1.0 - s[1], 1.0 - s[2]],
    }
}

fn invert(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let ch = ctx.params.e("channel");
    let blend = 1.0 - ctx.params.f("blend") as f32 / 100.0;
    b.img.data.par_iter_mut().for_each(|px| {
        let a = px[3];
        if ch == INVERT_ALPHA {
            let na = 1.0 - a;
            let k = if a > 0.0 { na / a } else { 0.0 };
            let inv = [px[0] * k, px[1] * k, px[2] * k, na];
            for c in 0..4 {
                px[c] += (inv[c] - px[c]) * blend;
            }
            return;
        }
        if a <= 0.0 {
            return;
        }
        let s = [px[0] / a, px[1] / a, px[2] / a];
        let o = invert_color(ch, s);
        for c in 0..3 {
            px[c] = (s[c] + (o[c] - s[c]) * blend) * a;
        }
    });
    b
}

/// Mosaic Sharp Colors along one axis of `n` pixels with blocks of `c` px (the reference motion graphics app 22.6,
/// mosaic-5x7-sharp): each block takes the colour of its last pixel (the one holding its far
/// edge), and a pixel a block border crosses mixes the two blocks by area. Per pixel: (this
/// block's sample, the next block's sample, the next block's weight).
pub fn mosaic_sharp_axis(n: usize, c: f64) -> Vec<(i64, i64, f32)> {
    let sample = |k: f64| (((k + 1.0) * c).ceil() as i64 - 1).clamp(0, n as i64 - 1);
    (0..n)
        .map(|x| {
            let k = (x as f64 / c).floor();
            let edge = (k + 1.0) * c;
            let w = if edge < n as f64 { (x as f64 + 1.0 - edge).clamp(0.0, 1.0) } else { 0.0 };
            (sample(k), sample(k + 1.0), w as f32)
        })
        .collect()
}

fn mosaic(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let hb = ctx.params.f("horizontal").round().max(1.0) as usize;
    let vb = ctx.params.f("vertical").round().max(1.0) as usize;
    let (w, h) = (b.img.width as usize, b.img.height as usize);
    let cw = (w as f64 / hb as f64).max(1.0);
    let ch = (h as f64 / vb as f64).max(1.0);
    let src = b.img.clone();
    if ctx.params.b("sharpColors") {
        let (ax, ay) = (mosaic_sharp_axis(w, cw), mosaic_sharp_axis(h, ch));
        b.img.rows_mut().for_each(|(y, row)| {
            let (y0, y1, ky) = ay[y];
            for (x, px) in row.iter_mut().enumerate() {
                let (x0, x1, kx) = ax[x];
                let g = |sx: i64, sy: i64| src.get_clamped(sx, sy);
                let (p00, p10, p01, p11) = (g(x0, y0), g(x1, y0), g(x0, y1), g(x1, y1));
                *px = [0, 1, 2, 3].map(|c| {
                    let top = p00[c] + (p10[c] - p00[c]) * kx;
                    let bot = p01[c] + (p11[c] - p01[c]) * kx;
                    top + (bot - top) * ky
                });
            }
        });
        return b;
    }
    // Each tile takes the average colour of its region.
    let (nx, ny) = ((w as f64 / cw).ceil() as usize, (h as f64 / ch).ceil() as usize);
    let mut sums = vec![[0.0f64; 5]; nx * ny];
    for y in 0..h {
        let ty = ((y as f64 / ch) as usize).min(ny - 1);
        for x in 0..w {
            let tx = ((x as f64 / cw) as usize).min(nx - 1);
            let p = src.get(x as i64, y as i64);
            let s = &mut sums[ty * nx + tx];
            for c in 0..4 {
                s[c] += p[c] as f64;
            }
            s[4] += 1.0;
        }
    }
    b.img.rows_mut().for_each(|(y, row)| {
        let ty = ((y as f64 / ch) as usize).min(ny - 1);
        for (x, px) in row.iter_mut().enumerate() {
            let tx = ((x as f64 / cw) as usize).min(nx - 1);
            let s = sums[ty * nx + tx];
            *px = [0, 1, 2, 3].map(|c| (s[c] / s[4].max(1.0)) as f32);
        }
    });
    b
}

fn posterize(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let lv = ctx.params.f("level").round().clamp(2.0, 255.0) as f32 - 1.0;
    // The reference motion graphics app 22.6 bins the 8-bit value: floor(v255 * levels / 256) (Level 4: 58 -> 0, 66 -> 85,
    // 189 -> 170, 197 -> 255), not the nearest level.
    b.img.map_straight(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0 * (lv + 1.0) / 256.0 + 1e-4).floor().min(lv) / lv));
    b
}

fn threshold(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let t = ctx.params.f("level") as f32 / 255.0;
    b.img.map_straight(|c| {
        // The reference motion graphics app 22.6 thresholds the 0.3 / 0.59 / 0.11 luma (magenta at Level 100 is white).
        let v = if assembly_motion_color::blend_luma(c[0], c[1], c[2]) >= t { 1.0 } else { 0.0 };
        [v, v, v]
    });
    b
}

fn find_edges(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let inv = ctx.params.b("invert");
    let blend = ctx.params.f("blend") as f32 / 100.0;
    let src = b.img.clone();
    b.img.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            // The reference motion graphics app 22.6 finds edges per straight colour channel (Sobel magnitude, unscaled;
            // transparent pixels count as black).
            let l = |dx: i64, dy: i64| {
                let p = src.get_clamped(x as i64 + dx, y as i64 + dy);
                if p[3] > 0.0 { [p[0] / p[3], p[1] / p[3], p[2] / p[3], 1.0] } else { [0.0; 4] }
            };
            let (a, mut fx) = (px[3], [0.0f32; 4]);
            for c in 0..3 {
                let gx = l(1, -1)[c] + 2.0 * l(1, 0)[c] + l(1, 1)[c] - l(-1, -1)[c] - 2.0 * l(-1, 0)[c] - l(-1, 1)[c];
                let gy = l(-1, 1)[c] + 2.0 * l(0, 1)[c] + l(1, 1)[c] - l(-1, -1)[c] - 2.0 * l(0, -1)[c] - l(1, -1)[c];
                let e = (gx * gx + gy * gy).sqrt().min(1.0);
                fx[c] = if inv { e } else { 1.0 - e } * a;
            }
            fx[3] = a;
            *px = blend_with(*px, fx, blend);
        }
    });
    b
}

/// Blend With Original: `orig` over the effect result `fx` by `k` (0 = effect only).
fn blend_with(orig: [f32; 4], fx: [f32; 4], k: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|c| fx[c] + (orig[c] - fx[c]) * k)
}

fn emboss(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let ang = ctx.params.f("direction").to_radians();
    let relief = ctx.params.f("relief") * b.scale;
    let contrast = ctx.params.f("contrast") as f32 / 100.0;
    let blend = ctx.params.f("blend") as f32 / 100.0;
    let (dx, dy) = (ang.cos() * relief, -ang.sin() * relief);
    let src = b.img.clone();
    b.img.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            let a = src.sample_bilinear_clamped(x as f64 + 0.5 + dx, y as f64 + 0.5 + dy);
            let c = src.sample_bilinear_clamped(x as f64 + 0.5 - dx, y as f64 + 0.5 - dy);
            // Per channel around mid grey (the reference motion graphics app 22.6 emboss-default: a yellow-to-white edge
            // embosses blue only).
            let v = [0, 1, 2].map(|i| (0.5 + (a[i] - c[i]) * contrast).clamp(0.0, 1.0));
            let al = px[3];
            *px = blend_with(*px, [v[0] * al, v[1] * al, v[2] * al, al], blend);
        }
    });
    b
}

fn noise(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let amt = ctx.params.f("amount") as f32 / 100.0;
    let color = ctx.params.b("color");
    // Old saves lack the switch: clipping was always on.
    let clip = ctx.params.get("clip").is_none_or(|v| v.as_bool());
    let frame_seed = (ctx.time * 1000.0) as u32 ^ ctx.seed;
    let w = b.img.width;
    b.img.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            let a = px[3];
            if a <= 0.0 {
                continue;
            }
            let n = |k: u32| (hash_noise(x as u32 + k * w, y as u32, frame_seed) - 0.5) * amt;
            let (r, g, bl) = if color {
                (n(0), n(1), n(2))
            } else {
                let v = n(0);
                (v, v, v)
            };
            if clip {
                px[0] = (px[0] + r * a).clamp(0.0, a);
                px[1] = (px[1] + g * a).clamp(0.0, a);
                px[2] = (px[2] + bl * a).clamp(0.0, a);
            } else {
                // Unclipped: values past black / white wrap around (integer overflow look).
                for (c, n) in [r, g, bl].into_iter().enumerate() {
                    px[c] = ((px[c] / a + n).rem_euclid(1.0)) * a;
                }
            }
        }
    });
    b
}

/// Gaussian edge of a feathered wipe at signed distance `d` (px, positive = kept) for sigma `s`
/// (0 = unfeathered: pixel coverage of a hard edge). erf after Abramowitz & Stegun 7.1.26
/// (error below 2e-7); the GPU kernel mirrors it.
pub fn wipe_edge(d: f64, s: f64) -> f64 {
    if s <= 0.0 {
        return (d + 0.5).clamp(0.0, 1.0);
    }
    let z = d / (s * std::f64::consts::SQRT_2);
    let t = 1.0 / (1.0 + 0.327_591_1 * z.abs());
    let y = 1.0 - (((((1.061_405_429 * t - 1.453_152_027) * t) + 1.421_413_741) * t - 0.284_496_736) * t + 0.254_829_592) * t * (-z * z).exp();
    0.5 * (1.0 + y.copysign(z))
}

/// Linear Wipe's edge sigma: The reference motion graphics app 22.6 feathers with a Gaussian whose full width at half maximum
/// is Feather (Feather 10 and 20 fit sigma 4.25 and 8.5), blurring the hard matte with the
/// layer's edge pixels repeated (see `linear_wipe`).
pub fn wipe_sigma(feather: f64) -> f64 {
    feather.max(0.0) / 2.3548
}

/// Linear Wipe's feather split into the drawn edge's sigma and the edge-repeating blur's sigma
/// (their Gaussians compose to `sigma`).
pub fn wipe_split_sigma(sigma: f64) -> (f64, f64) {
    let s0 = sigma.min(0.8);
    (s0, (sigma * sigma - s0 * s0).max(0.0).sqrt())
}

fn linear_wipe(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let done = ctx.params.f("completion") / 100.0;
    // The reference motion graphics app leaves the layer untouched at 0 % and empty at 100 % (whatever the feather).
    if done <= 0.0 {
        return b;
    }
    if done >= 1.0 {
        b.img.data.iter_mut().for_each(|p| *p = [0.0; 4]);
        return b;
    }
    let ang = ctx.params.f("angle").to_radians();
    let sigma = wipe_sigma(ctx.params.f("feather")) * b.scale;
    let (w, h) = (b.img.width as f64, b.img.height as f64);
    // Direction the wipe travels: angle 90° wipes left→right.
    let (dx, dy) = (ang.sin(), -ang.cos());
    let corners = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)];
    let proj: Vec<f64> = corners.iter().map(|(x, y)| x * dx + y * dy).collect();
    let (lo, hi) = (proj.iter().cloned().fold(f64::INFINITY, f64::min), proj.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    // The edge crosses the layer's extent (no feather margin: The reference motion graphics app's 50 % edge sits mid-layer).
    let edge = lo + (hi - lo) * done;
    // The reference motion graphics app 22.6 feathers by blurring the hard wipe matte inside the layer with its edge pixels
    // repeated: mid-layer that is the Gaussian edge (`wipe_edge`), near the layer's sides the
    // feather is narrower and leans towards the kept side.
    // The matte is drawn with a narrow Gaussian edge (`s0`, so pixel sampling stays exact) and
    // blurred by the rest of the sigma.
    let (s0, s1) = wipe_split_sigma(sigma);
    let (iw, ih) = (b.img.width as usize, b.img.height as usize);
    let mut m = crate::util::Plane::new(iw, ih);
    m.data.par_chunks_mut(iw.max(1)).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = wipe_edge((x as f64 + 0.5) * dx + (y as f64 + 0.5) * dy - edge, s0) as f32;
        }
    });
    let m = crate::util::gauss_plane_sampled(&m, s1);
    b.img.data.par_iter_mut().zip(m.data.par_iter()).for_each(|(px, &k)| {
        for c in px.iter_mut() {
            *c *= k;
        }
    });
    b
}

/// Radial Wipe's removed fraction at a pixel: the wedge between two edge rays, each edge a
/// half-plane with Linear Wipe's profile (`wipe_edge`) on the perpendicular distance to the ray
/// (the distance to the centre behind it). `d0` / `d1` are the signed distances into the
/// wedge from its first / second edge; wedges wider than 180 degrees are the union.
pub fn radial_wipe_removed(d0: f64, d1: f64, sigma: f64, wide: bool) -> f64 {
    let (e0, e1) = (wipe_edge(d0, sigma), wipe_edge(d1, sigma));
    if wide { 1.0 - (1.0 - e0) * (1.0 - e1) } else { e0 * e1 }
}

/// Signed distance from a ray (unit direction `dir`, from the wipe centre) of the pixel vector
/// `u`, positive on the ray's clockwise side.
pub fn ray_distance(u: (f64, f64), dir: (f64, f64)) -> f64 {
    let along = u.0 * dir.0 + u.1 * dir.1;
    let side = dir.0 * u.1 - dir.1 * u.0;
    if along >= 0.0 { side } else { u.0.hypot(u.1).copysign(side) }
}

fn radial_wipe(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let done = ctx.params.f("completion") / 100.0;
    // The reference motion graphics app leaves the layer untouched at 0 % and empty at 100 %.
    if done <= 0.0 {
        return b;
    }
    if done >= 1.0 {
        b.img.data.iter_mut().for_each(|p| *p = [0.0; 4]);
        return b;
    }
    let start = ctx.params.f("startAngle");
    let c = b.to_px(ctx.params.v2("center"));
    // The removed wedge, clockwise from the start angle: [lo, hi] degrees. The reference motion graphics app 22.6 feathers
    // both edges (the start edge too) like Linear Wipe, and antialiases them at Feather 0
    // (radialwipe-ccw-feather mean 8.7 -> 0.37, radialwipe-30 max 130 -> 9).
    let w = done * 360.0;
    let (lo, hi) = match ctx.params.e("wipe") {
        1 => (start - w, start),
        2 => (start - w * 0.5, start + w * 0.5),
        _ => (start, start + w),
    };
    // Screen direction of a ray at `deg` clockwise from up.
    let ray = |deg: f64| {
        let r = deg.to_radians();
        (r.sin(), -r.cos())
    };
    let (r0, r1) = (ray(lo), ray(hi));
    let sigma = wipe_sigma(ctx.params.f("feather") * b.scale);
    // Feathered like Linear Wipe: the wedge drawn with narrow edges, then blurred with the
    // layer's edge pixels repeated (the two feathered edges blend at the centre as in the reference motion graphics app).
    let (s0, s1) = wipe_split_sigma(sigma);
    let (iw, ih) = (b.img.width as usize, b.img.height as usize);
    let mut m = crate::util::Plane::new(iw, ih);
    m.data.par_chunks_mut(iw.max(1)).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let u = (x as f64 + 0.5 - c.0, y as f64 + 0.5 - c.1);
            *v = (1.0 - radial_wipe_removed(ray_distance(u, r0), -ray_distance(u, r1), s0, w > 180.0)).clamp(0.0, 1.0) as f32;
        }
    });
    let m = crate::util::gauss_plane_sampled(&m, s1);
    b.img.data.par_iter_mut().zip(m.data.par_iter()).for_each(|(px, &k)| {
        for ch in px.iter_mut() {
            *ch *= k;
        }
    });
    b
}

/// Venetian Blinds' band centre: VENETIAN_SHIFT px past the layer centre along the
/// direction (the reference motion graphics app 22.6: 2.56 px both at Direction 0 / Width 10 and at 30 degrees / Width 12).
/// ponytail: measured on 64 px layers only; if it scales with the layer, make it a fraction.
pub const VENETIAN_SHIFT: f64 = 2.56;

/// Venetian Blinds' feather sigma: the band's edges are Gaussian, sigma = Feather / 1.76
/// (one the reference motion graphics app 22.6 frame: Feather 3 fits sigma 1.7, mean 3 levels).
pub fn venetian_sigma(feather: f64) -> f64 {
    feather.max(0.0) / 1.76
}

/// Venetian Blinds' kept fraction at signed distance `u` from a band centre (bands every `w`),
/// band half-width `h`: one-pixel antialiased edge, or Gaussian edges when `sigma` > 0.
pub fn venetian_keep(u: f64, w: f64, h: f64, sigma: f64) -> f64 {
    if sigma <= 0.0 {
        return (u.abs() - h + 0.5).clamp(0.0, 1.0);
    }
    let gone: f64 = [-w, 0.0, w].iter().map(|o| wipe_edge(u + o + h, sigma) - wipe_edge(u + o - h, sigma)).sum();
    (1.0 - gone).clamp(0.0, 1.0)
}

fn venetian(ctx: &EffectCtx, mut b: Buf) -> Buf {
    let done = ctx.params.f("completion") / 100.0;
    let ang = ctx.params.f("direction").to_radians();
    let width = (ctx.params.f("width") * b.scale).max(1.0);
    // The reference motion graphics app 22.6 removes a band of completion x width in each strip (Width 10 at 40 %: pixels 3-5
    // gone, 2 at 56 %, 6 at 44 %), one-pixel antialiased at Feather 0, Gaussian otherwise.
    let sigma = venetian_sigma(ctx.params.f("feather") * b.scale);
    // Direction turns clockwise (the reference motion graphics app 22.6 at 30 degrees: the strips lean left going down).
    let (dx, dy) = (ang.cos(), ang.sin());
    let c = b.to_px([ctx.layer_size[0] * 0.5, ctx.layer_size[1] * 0.5]);
    let off = width * 0.5 - VENETIAN_SHIFT * b.scale - c.0 * dx - c.1 * dy;
    // Feathered strips: drawn with narrow edges and blurred with the layer's edge pixels
    // repeated (as Linear Wipe; the reference motion graphics app keeps the strips whole along the layer's sides).
    let (s0, s1) = wipe_split_sigma(sigma);
    let (iw, ih) = (b.img.width as usize, b.img.height as usize);
    let mut m = crate::util::Plane::new(iw, ih);
    m.data.par_chunks_mut(iw.max(1)).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let u = ((x as f64 + 0.5) * dx + (y as f64 + 0.5) * dy + off).rem_euclid(width) - width * 0.5;
            *v = venetian_keep(u, width, done * width * 0.5, s0) as f32;
        }
    });
    let m = crate::util::gauss_plane_sampled(&m, s1);
    b.img.data.par_iter_mut().zip(m.data.par_iter()).for_each(|(px, &k)| {
        for c in px.iter_mut() {
            *c *= k;
        }
    });
    b
}

pub fn specs() -> Vec<EffectSpec> {
    let dims = || popup(&["Horizontal and Vertical", "Horizontal", "Vertical"]);
    vec![
        spec(
            "ec.blur.gaussian",
            "Gaussian Blur",
            "Blur & Sharpen",
            vec![
                p("blurriness", "Blurriness", num(0.0), slider(0.0, 3000.0, 0.0, 50.0, 1)),
                p("dimensions", "Blur Dimensions", Value::Enum(0), dims()),
                p("repeatEdge", "Repeat Edge Pixels", Value::Bool(true), ParamUi::Checkbox),
                p("blurEncoded", "Blur Encoded Values", Value::Bool(false), ParamUi::Checkbox),
            ],
            gaussian,
        ),
        spec(
            "ec.blur.fastbox",
            "Fast Box Blur",
            "Blur & Sharpen",
            vec![
                p("radius", "Blur Radius", num(0.0), slider(0.0, 3000.0, 0.0, 50.0, 1)),
                p("iterations", "Iterations", num(3.0), slider(1.0, 50.0, 1.0, 5.0, 0)),
                p("dimensions", "Blur Dimensions", Value::Enum(0), dims()),
                p("repeatEdge", "Repeat Edge Pixels", Value::Bool(true), ParamUi::Checkbox),
            ],
            box_blur,
        ),
        spec(
            "ec.blur.directional",
            "Directional Blur",
            "Blur & Sharpen",
            vec![p("direction", "Direction", num(0.0), ParamUi::Angle), p("length", "Blur Length", num(0.0), slider(0.0, 1000.0, 0.0, 100.0, 1))],
            directional,
        ),
        spec(
            "ec.blur.radial",
            "Radial Blur",
            "Blur & Sharpen",
            vec![
                p("amount", "Amount", num(10.0), slider(0.0, 100.0, 0.0, 100.0, 1)),
                p("center", "Center", Value::Vec2([0.5, 0.5]), ParamUi::Point),
                p("type", "Type", Value::Enum(0), popup(&["Spin", "Zoom"])),
                // Our blur is always fully anti-aliased; the choice is kept for compatibility.
                p("antialiasing", "Antialiasing (Best Quality)", Value::Enum(0), popup(&["Low", "High"])),
            ],
            radial,
        ),
        spec("ec.blur.sharpen", "Sharpen", "Blur & Sharpen", vec![p("amount", "Sharpen Amount", num(0.0), slider(0.0, 500.0, 0.0, 100.0, 0))], sharpen),
        spec(
            "ec.blur.unsharp",
            "Unsharp Mask",
            "Blur & Sharpen",
            vec![
                p("amount", "Amount", num(50.0), slider(0.0, 500.0, 0.0, 500.0, 0)),
                p("radius", "Radius", num(1.0), slider(0.1, 500.0, 0.1, 50.0, 1)),
                p("threshold", "Threshold", num(0.0), slider(0.0, 255.0, 0.0, 255.0, 0)),
            ],
            unsharp,
        ),
        spec(
            "ec.stylize.glow",
            "Glow",
            "Stylize",
            vec![
                p("based", "Glow Based On", Value::Enum(1), popup(&["Alpha Channel", "Color Channels"])),
                p("threshold", "Glow Threshold", num(60.0), slider(0.0, 100.0, 0.0, 100.0, 1)),
                p("radius", "Glow Radius", num(10.0), slider(0.0, 1000.0, 0.0, 100.0, 1)),
                p("intensity", "Glow Intensity", num(1.0), slider(0.0, 255.0, 0.0, 4.0, 1)),
                p("operation", "Composite Original", Value::Enum(1), popup(&["On Top", "Behind", "None"])),
                p("glowOperation", "Glow Operation", Value::Enum(1), popup(&GLOW_OPERATIONS)),
                p("colors", "Glow Colors", Value::Enum(0), popup(&["Original Colors", "A & B Colors", "Arbitrary Map"])),
                // Arbitrary Map: "red points | green points | blue points" (Curves format).
                p("arbitraryMap", "Arbitrary Map", Value::Str(String::new()), ParamUi::Hidden),
                p("colorLooping", "Color Looping", Value::Enum(2), popup(&["Sawtooth A>B", "Sawtooth B>A", "Triangle A>B>A", "Triangle B>A>B"])),
                p("colorLoops", "Color Loops", num(1.0), slider(1.0, 127.0, 1.0, 10.0, 1)),
                p("colorPhase", "Color Phase", num(0.0), ParamUi::Angle),
                p("abMidpoint", "A & B Midpoint", num(50.0), slider(0.0, 100.0, 0.0, 100.0, 1)),
                p("colorA", "Color A", col(1.0, 1.0, 1.0), ParamUi::Color),
                p("colorB", "Color B", col(0.0, 0.0, 0.0), ParamUi::Color),
                p("glowDimensions", "Glow Dimensions", Value::Enum(0), dims()),
            ],
            glow,
        ),
        spec(
            "ec.stylize.mosaic",
            "Mosaic",
            "Stylize",
            vec![
                p("horizontal", "Horizontal Blocks", num(10.0), slider(1.0, 4000.0, 1.0, 200.0, 0)),
                p("vertical", "Vertical Blocks", num(10.0), slider(1.0, 4000.0, 1.0, 200.0, 0)),
                p("sharpColors", "Sharp Colors", Value::Bool(false), ParamUi::Checkbox),
            ],
            mosaic,
        ),
        spec("ec.stylize.posterize", "Posterize", "Stylize", vec![p("level", "Level", num(7.0), slider(2.0, 255.0, 2.0, 32.0, 0))], posterize),
        spec("ec.stylize.threshold", "Threshold", "Stylize", vec![p("level", "Level", num(128.0), slider(0.0, 255.0, 0.0, 255.0, 0))], threshold),
        spec(
            "ec.stylize.findedges",
            "Find Edges",
            "Stylize",
            vec![p("invert", "Invert", Value::Bool(false), ParamUi::Checkbox), p("blend", "Blend With Original", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 0))],
            find_edges,
        ),
        spec(
            "ec.stylize.emboss",
            "Emboss",
            "Stylize",
            vec![
                p("direction", "Direction", num(45.0), ParamUi::Angle),
                p("relief", "Relief", num(1.0), slider(0.0, 10.0, 0.0, 10.0, 2)),
                p("contrast", "Contrast", num(100.0), slider(0.0, 500.0, 0.0, 500.0, 0)),
                p("blend", "Blend With Original", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 0)),
            ],
            emboss,
        ),
        spec(
            "ec.perspective.dropshadow",
            "Drop Shadow",
            "Perspective",
            vec![
                p("color", "Shadow Color", col(0.0, 0.0, 0.0), ParamUi::Color),
                p("opacity", "Opacity", num(50.0), slider(0.0, 100.0, 0.0, 100.0, 0)),
                p("direction", "Direction", num(135.0), ParamUi::Angle),
                p("distance", "Distance", num(5.0), slider(0.0, 32000.0, 0.0, 120.0, 1)),
                p("softness", "Softness", num(0.0), slider(0.0, 1000.0, 0.0, 250.0, 1)),
                p("shadowOnly", "Shadow Only", Value::Bool(false), ParamUi::Checkbox),
            ],
            drop_shadow,
        ),
        spec(
            "ec.channel.invert",
            "Invert",
            "Channel",
            vec![
                p("channel", "Channel", Value::Enum(0), popup(&INVERT_CHANNELS)),
                p("blend", "Blend With Original", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 0)),
            ],
            invert,
        ),
        spec(
            "ec.noise.noise",
            "Noise",
            "Noise & Grain",
            vec![
                p("amount", "Amount of Noise", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 1)),
                p("color", "Use Color Noise", Value::Bool(true), ParamUi::Checkbox),
                p("clip", "Clip Result Values", Value::Bool(true), ParamUi::Checkbox),
            ],
            noise,
        ),
        spec(
            "ec.transition.linearwipe",
            "Linear Wipe",
            "Transition",
            vec![
                p("completion", "Transition Completion", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 0)),
                p("angle", "Wipe Angle", num(90.0), ParamUi::Angle),
                p("feather", "Feather", num(0.0), slider(0.0, 32000.0, 0.0, 500.0, 1)),
            ],
            linear_wipe,
        ),
        spec(
            "ec.transition.radialwipe",
            "Radial Wipe",
            "Transition",
            vec![
                p("completion", "Transition Completion", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 0)),
                p("startAngle", "Start Angle", num(0.0), ParamUi::Angle),
                p("center", "Wipe Center", Value::Vec2([0.5, 0.5]), ParamUi::Point),
                p("wipe", "Wipe", Value::Enum(0), popup(&["Clockwise", "Counterclockwise", "Both"])),
                p("feather", "Feather", num(0.0), slider(0.0, 360.0, 0.0, 50.0, 1)),
            ],
            radial_wipe,
        ),
        spec(
            "ec.transition.venetian",
            "Venetian Blinds",
            "Transition",
            vec![
                p("completion", "Transition Completion", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 0)),
                p("direction", "Direction", num(0.0), ParamUi::Angle),
                p("width", "Width", num(20.0), slider(2.0, 1000.0, 2.0, 200.0, 0)),
                p("feather", "Feather", num(0.0), slider(0.0, 100.0, 0.0, 100.0, 1)),
            ],
            venetian,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EffectEnv, run_fx};

    /// A bright square on mid grey.
    fn scene() -> assembly_motion_raster::Image {
        let mut img = assembly_motion_raster::Image::filled(24, 24, [0.3, 0.3, 0.3, 1.0]);
        for y in 8..16 {
            for x in 8..16 {
                img.set(x, y, [1.0, 1.0, 1.0, 1.0]);
            }
        }
        img
    }

    #[test]
    fn drop_shadow_sigma_fit_then_old_slope() {
        // The reference motion graphics app 22.6 fit at the measured Softness 4 and 10; beyond, the pre-fit width per unit
        // (Softness / 3.6), continuous at 10, so Softness 200 stays ~55 (the fit alone gave 13.5).
        assert!((drop_shadow_sigma(4.0) - 1.379).abs() < 0.01);
        assert!((drop_shadow_sigma(10.0) - 2.389).abs() < 0.01);
        assert!((drop_shadow_sigma(10.0 + 1e-9) - drop_shadow_sigma(10.0)).abs() < 1e-6);
        assert!((drop_shadow_sigma(200.0) - (2.389 + 190.0 / 3.6)).abs() < 0.01);
        assert!((drop_shadow_sigma(200.0) - 200.0 / 3.6).abs() < 1.0);
    }

    #[test]
    fn glow_operation_and_arbitrary_map() {
        // Pixels addressed in layer space (Glow pads its buffer).
        struct Out(Buf);
        impl Out {
            fn get(&self, x: i64, y: i64) -> [f32; 4] {
                self.0.img.get(x + self.0.offset[0] as i64, y + self.0.offset[1] as i64)
            }
        }
        let run = |vals: &[(&str, Value)]| Out(run_fx("ec.stylize.glow", vals, scene(), 0.0, EffectEnv::default()));
        // Composite Original None shows the Glow Operation over this opaque grey (On Top and
        // Behind keep the opaque original in front).
        let add = run(&[("operation", Value::Enum(2))]);
        assert_eq!(GLOW_OPERATIONS[1], "Add");
        // Multiply darkens around the square where Add brightens.
        let mul = run(&[("glowOperation", Value::Enum(2)), ("operation", Value::Enum(2))]);
        assert!(add.get(6, 12)[0] > 0.31 && mul.get(6, 12)[0] <= 0.3 + 1e-4, "{:?} {:?}", add.get(6, 12), mul.get(6, 12));
        let on_top = run(&[("operation", Value::Enum(0))]);
        assert!((on_top.get(6, 12)[0] - 0.3).abs() < 1e-5, "{:?}", on_top.get(6, 12));
        assert_eq!(
            glow_operation(&EffectCtx {
                params: &crate::Params::default(),
                time: 0.0,
                layer_size: [1.0; 2],
                seed: 0,
                adjustment: false,
                env: Default::default()
            }),
            assembly_motion_color::BlendMode::Add
        );
        // Arbitrary Map: the glow takes the mapped colour (here pure red for every brightness).
        let red = run(&[("colors", Value::Enum(2)), ("arbitraryMap", Value::Str("0,1 1,1|0,0 1,0|0,0 1,0".into())), ("operation", Value::Enum(2))]);
        let p = red.get(6, 12);
        assert!(p[0] > p[1] + 0.05 && (p[1] - p[2]).abs() < 1e-5, "{p:?}");
    }

    #[test]
    fn gaussian_blur_encoded_values_is_opt_in() {
        // Black and white stripes blurred flat: in light (the default) the mix comes out brighter
        // than the mean of the encoded values; Blur Encoded Values gives that mean (web browsers).
        let mut img = assembly_motion_raster::Image::filled(32, 8, [0.0, 0.0, 0.0, 1.0]);
        for y in 0..8 {
            for x in (0..32).step_by(2) {
                img.set(x, y, [1.0, 1.0, 1.0, 1.0]);
            }
        }
        let mid = |vals: &[(&str, Value)]| {
            let b = run_fx("ec.blur.gaussian", vals, img.clone(), 0.0, EffectEnv::default());
            b.img.get(16 + b.offset[0] as i64, 4 + b.offset[1] as i64)[0]
        };
        let light = mid(&[("blurriness", Value::Scalar(20.0))]);
        let encoded = mid(&[("blurriness", Value::Scalar(20.0)), ("blurEncoded", Value::Bool(true))]);
        assert!((encoded - 0.5).abs() < 0.02, "{encoded}");
        assert!(light > 0.7, "default unchanged (in light): {light}");
    }
}
