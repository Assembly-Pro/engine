//! Colour, keying and matte effects.

use assembly_color::{Matrix, hsl_to_rgb, rgb_to_hsl, rgb_to_ycbcr};
use assembly_project::EffectInstance;
use assembly_project::effect::LIGHT_IDS;
use rayon::prelude::*;

use super::*;

/// Lighting Effects: up to five directional / omni / spot lights, ambience, gloss and a bump map
/// from the layer's own luminance.
pub fn lighting(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    struct L {
        kind: u32,
        color: [f32; 3],
        c: Vec2,
        major: f64,
        minor: f64,
        rot: (f64, f64),
        intensity: f32,
        focus: f32,
    }
    let diag = (img.w as f64).hypot(img.h as f64);
    let lights: Vec<L> = LIGHT_IDS
        .iter()
        .map(|ids| L {
            kind: chv(e, ids[0]),
            color: lin(cv(e, ids[1], cx)),
            c: pv(e, ids[2], cx, img),
            major: (fv(e, ids[3], cx) as f64 / 100.0 * diag).max(1.0),
            minor: (fv(e, ids[4], cx) as f64 / 100.0 * diag).max(1.0),
            rot: (fv(e, ids[5], cx) as f64).to_radians().sin_cos(),
            intensity: fv(e, ids[6], cx) / 20.0,
            focus: fv(e, ids[7], cx) / 100.0,
        })
        .filter(|l| l.kind != 0)
        .collect();
    let amb = lin(cv(e, "ambient_color", cx)).map(|v| v * fv(e, "ambient", cx) / 100.0);
    let gloss = fv(e, "gloss", cx) / 100.0;
    let material = (fv(e, "material", cx) / 100.0 + 1.0) / 2.0;
    let exposure = 2f32.powf(fv(e, "exposure", cx) / 100.0 * 2.0);
    let bump = fv(e, "bump_height", cx) / 100.0 * 4.0;
    let white_high = bv(e, "white_high");
    let src = img.clone();
    let lum = |x: isize, y: isize| {
        let p = src.get_clamped(x, y);
        let l = luma(Image::unpremul(p));
        if white_high { l } else { 1.0 - l }
    };
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let p = &mut row[x * 4..x * 4 + 4];
            if p[3] <= 1e-6 {
                continue;
            }
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let (gx, gy) = if bump != 0.0 {
                (
                    (lum(x as isize + 1, y as isize) - lum(x as isize - 1, y as isize)) * bump,
                    (lum(x as isize, y as isize + 1) - lum(x as isize, y as isize - 1)) * bump,
                )
            } else {
                (0.0, 0.0)
            };
            let mut light = amb;
            let mut spec = [0.0f32; 3];
            for l in &lights {
                let (dx, dy) = (px - l.c.x, py - l.c.y);
                let (s, c) = l.rot;
                let (u, v) = (dx * c + dy * s, -dx * s + dy * c);
                let fall = match l.kind {
                    1 => 1.0,
                    2 => {
                        let d = ((dx * dx + dy * dy).sqrt() / l.major) as f32;
                        (1.0 - d).max(0.0).powi(2)
                    }
                    _ => {
                        let d = ((u / l.major).powi(2) + (v / l.minor).powi(2)).sqrt() as f32;
                        1.0 - smoothstep(l.focus * 0.95, 1.0, d)
                    }
                };
                // bump shading: light direction in the image plane (towards the light), tilted 45°
                let (lx, ly) = if l.kind == 1 { (l.rot.1 as f32, l.rot.0 as f32) } else { (-dx as f32, -dy as f32) };
                let ln = (lx * lx + ly * ly).sqrt().max(1e-6);
                let shade = (1.0 - (gx * lx + gy * ly) / ln).max(0.0);
                for k in 0..3 {
                    light[k] += l.color[k] * l.intensity * fall * shade;
                    spec[k] += l.color[k] * gloss.max(0.0) * fall.powi(8) * l.intensity.max(0.0);
                }
            }
            let c = Image::unpremul([p[0], p[1], p[2], p[3]]);
            for k in 0..3 {
                let s = spec[k] * (1.0 - material) + spec[k] * c[k] * material;
                let v = ((c[k] * light[k] + s) * exposure).max(0.0);
                p[k] = v * p[3];
            }
        }
    });
}

/// ASC CDL (v1.2): clamp(in × slope + offset)^power per channel, then saturation (Rec. 709 luma),
/// on display-encoded values (`gpufx::FxOp::AscCdl`).
pub(crate) fn cdl(c: [f32; 3], s: [f32; 3], o: [f32; 3], p: [f32; 3], sat: f32) -> [f32; 3] {
    let mut v = [0.0; 3];
    for k in 0..3 {
        v[k] = (c[k] * s[k] + o[k]).clamp(0.0, 1.0).powf(p[k].max(0.0));
    }
    let l = luma(v);
    v.map(|q| (l + sat * (q - l)).clamp(0.0, 1.0))
}

/// Video Limiter: keeps Y′CbCr (Rec. 709, display-encoded) within 0…Clip Level with an
/// exponential soft knee that starts `compression` below the limit.
pub fn video_limiter(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let max = 1.0 + chv(e, "clip_level") as f32 / 100.0;
    let comp = [0.0, 0.03, 0.05, 0.10, 0.20][chv(e, "compression").min(4) as usize];
    let axis = chv(e, "axis");
    let warn = bv(e, "gamut_warning");
    let wc = lin(cv(e, "warning_color", cx));
    img.map_rgb(|c, _, _| {
        let v = [linear_to_enc(c[0]), linear_to_enc(c[1]), linear_to_enc(c[2])];
        let out = limit(v, max, comp, axis);
        if warn && v.iter().zip(&out).any(|(a, b)| (a - b).abs() > 1e-4) {
            return wc;
        }
        dec_unclamped(out)
    });
    let _ = cx;
}

/// FX-091 Broadcast Colors: the composite signal's peak (luma plus chroma amplitude, display-
/// encoded; NTSC black sits at 7.5 IRE setup) is kept under Maximum Signal Amplitude by darkening
/// or desaturating the pixel, or the unsafe (or safe) pixels are keyed out.
pub fn broadcast_colors(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let setup = if chv(e, "locale") == 0 { 0.075 } else { 0.0 };
    // the peak in 0…1 luma units that maps to the IRE limit
    let lim = (fv(e, "max_signal", cx).clamp(90.0, 120.0) / 100.0 - setup) / (1.0 - setup);
    let method = chv(e, "method");
    let w = img.w;
    img.px.par_chunks_mut(w * 4).for_each(|row| {
        for p in row.chunks_exact_mut(4) {
            let a = p[3];
            if a <= 1e-6 {
                continue;
            }
            let v = [linear_to_enc(p[0] / a), linear_to_enc(p[1] / a), linear_to_enc(p[2] / a)];
            let y = luma(v);
            let (u, vv) = (0.492 * (v[2] - y), 0.877 * (v[0] - y));
            let c = (u * u + vv * vv).sqrt();
            let unsafe_px = y + c > lim + 1e-4;
            let out = match method {
                2 | 3 => {
                    if unsafe_px == (method == 2) {
                        p.fill(0.0);
                    }
                    continue;
                }
                _ if !unsafe_px => continue,
                1 => {
                    let yl = y.min(lim);
                    let s = if c > 1e-6 { ((lim - yl) / c).clamp(0.0, 1.0) } else { 0.0 };
                    v.map(|q| yl + s * (q - y))
                }
                _ => {
                    let k = lim / (y + c).max(1e-6);
                    v.map(|q| q * k)
                }
            };
            let lin = dec_unclamped(out);
            p[0] = lin[0] * a;
            p[1] = lin[1] * a;
            p[2] = lin[2] * a;
        }
    });
}

// ------------------------------------------------------------------ FX-089 automatic corrections

const BINS: usize = 1024;

/// Alpha-weighted histograms of display-encoded R, G, B and luma.
fn histograms(img: &Image) -> [Vec<f64>; 4] {
    let bin = |v: f32| ((v.clamp(0.0, 1.0) * (BINS - 1) as f32).round() as usize).min(BINS - 1);
    let mut h: [Vec<f64>; 4] = std::array::from_fn(|_| vec![0.0; BINS]);
    for p in img.px.chunks_exact(4) {
        let a = p[3];
        if a <= 1e-4 {
            continue;
        }
        let v = [0, 1, 2].map(|k| linear_to_enc(p[k] / a));
        for k in 0..3 {
            h[k][bin(v[k])] += a as f64;
        }
        h[3][bin(luma(v))] += a as f64;
    }
    h
}

fn hist_mean(h: &[f64]) -> f32 {
    let w: f64 = h.iter().sum();
    if w <= 0.0 {
        return 0.5;
    }
    (h.iter().enumerate().map(|(i, v)| v * i as f64).sum::<f64>() / w / (BINS - 1) as f64) as f32
}

/// The (low, high) values that clip `black` / `white` fractions of the histogram.
fn clip_points(h: &[f64], black: f64, white: f64) -> (f32, f32) {
    let total: f64 = h.iter().sum();
    if total <= 0.0 {
        return (0.0, 1.0);
    }
    fn first<'a>(it: impl Iterator<Item = (usize, &'a f64)>, stop: f64) -> Option<f32> {
        let mut acc = 0.0;
        for (i, v) in it {
            acc += v;
            if acc > stop {
                return Some(i as f32 / (BINS - 1) as f32);
            }
        }
        None
    }
    let lo = first(h.iter().enumerate(), total * black).unwrap_or(0.0);
    let hi = first(h.iter().enumerate().rev(), total * white).unwrap_or(1.0);
    if hi - lo < 1e-3 { (0.0, 1.0) } else { (lo, hi) }
}

/// The histograms an automatic correction analyses: this frame's, or with Temporal Smoothing the
/// sum over neighbouring frames within that many seconds (Scene Detect stops at a cut — a frame
/// whose mean brightness jumps).
fn analysed(img: &Image, e: &EffectInstance, cx: &FxCtx) -> [Vec<f64>; 4] {
    let mut h = histograms(img);
    let secs = fv(e, "smoothing", cx).clamp(0.0, 4.0) as f64;
    let Some(env) = cx.env.filter(|_| secs > 0.0) else { return h };
    let fps = env.frame_rate().max(1.0);
    let n = (secs * fps).round() as i64;
    // ponytail: at most 8 sampled frames per side, not every frame (each is a full layer render)
    let step = (n / 8).max(1);
    let (m0, scene) = (hist_mean(&h[3]), bv(e, "scene_detect"));
    for dir in [-1.0, 1.0] {
        let mut k = step;
        while k <= n {
            let dt = dir * k as f64 / fps;
            let at = env.clip_offset() + dt;
            if !(0.0..env.clip_seconds()).contains(&at) {
                break;
            }
            let Some(f) = env.frame(dt, e) else { break };
            let hn = histograms(&f);
            if scene && (hist_mean(&hn[3]) - m0).abs() > 0.15 {
                break;
            }
            for (a, b) in h.iter_mut().zip(&hn) {
                a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
            }
            k += step;
        }
    }
    h
}

fn stretch(v: f32, (lo, hi): (f32, f32)) -> f32 {
    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// FX-089 Auto Levels (`kind` 0: each channel stretched on its own), Auto Contrast (1: one range
/// for all three, so hues stay) and Auto Color (2: per channel, then Snap Neutral Midtones moves
/// each channel's mean to the common mean with a gamma). Black / White Clip ignore those fractions
/// of the darkest / brightest pixels; display-encoded values.
pub fn auto_correct(img: &mut Image, e: &EffectInstance, cx: &FxCtx, kind: u32) {
    let black = (fv(e, "black_clip", cx).clamp(0.0, 49.0) / 100.0) as f64;
    let white = (fv(e, "white_clip", cx).clamp(0.0, 49.0) / 100.0) as f64;
    let blend = (fv(e, "blend", cx) / 100.0).clamp(0.0, 1.0);
    let h = analysed(img, e, cx);
    let ranges = if kind == 1 {
        let all: Vec<f64> = (0..BINS).map(|i| h[0][i] + h[1][i] + h[2][i]).collect();
        [clip_points(&all, black, white); 3]
    } else {
        [0, 1, 2].map(|k| clip_points(&h[k], black, white))
    };
    let mut gam = [1.0f32; 3];
    if kind == 2 && bv(e, "snap_neutral") {
        // each channel's mean after the stretch, straight from its histogram
        let means = [0, 1, 2].map(|k| {
            let w: f64 = h[k].iter().sum::<f64>().max(1e-12);
            (h[k].iter().enumerate().map(|(i, v)| v * stretch(i as f32 / (BINS - 1) as f32, ranges[k]) as f64).sum::<f64>() / w) as f32
        });
        let target = (means[0] + means[1] + means[2]) / 3.0;
        for k in 0..3 {
            if (1e-3..0.999).contains(&means[k]) && (1e-3..0.999).contains(&target) {
                gam[k] = (target.ln() / means[k].ln()).clamp(0.2, 5.0);
            }
        }
    }
    img.map_rgb(|c, _, _| {
        let v = c.map(linear_to_enc);
        let o = [0, 1, 2].map(|k| stretch(v[k], ranges[k]).powf(gam[k]));
        dec_unclamped(lerp3(o, v, blend))
    });
}

/// FX-089 Shadow/Highlight: brightens shadows and darkens highlights by a gain read from the
/// blurred luma (Radius) inside each Tonal Width; Auto Amounts picks the amounts from the frame's
/// mean brightness. Color Correction scales saturation with the gain, Midtone Contrast steepens
/// the middle, Black / White Clip map the result's extremes back onto the original's.
pub fn shadow_highlight(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let (mut s_amt, mut h_amt) = (fv(e, "shadow_amount", cx) / 100.0, fv(e, "highlight_amount", cx) / 100.0);
    if bv(e, "auto_amounts") {
        let mean = hist_mean(&analysed(img, e, cx)[3]);
        s_amt = ((0.6 - mean) * 1.5).clamp(0.0, 1.0) * 0.8 + 0.1;
        h_amt = ((mean - 0.6) * 1.5).clamp(0.0, 1.0) * 0.8;
    }
    let s_tw = (fv(e, "shadow_width", cx) / 100.0).max(0.01);
    let h_tw = (fv(e, "highlight_width", cx) / 100.0).max(0.01);
    let s_r = fv(e, "shadow_radius", cx).max(0.0) * cx.px_scale / 2.0;
    let h_r = fv(e, "highlight_radius", cx).max(0.0) * cx.px_scale / 2.0;
    let cc = fv(e, "color_correction", cx) / 100.0;
    let mc = fv(e, "midtone_contrast", cx) / 100.0;
    let blend = (fv(e, "blend", cx) / 100.0).clamp(0.0, 1.0);
    let bc = (fv(e, "black_clip", cx).clamp(0.0, 49.0) / 100.0) as f64;
    let wc = (fv(e, "white_clip", cx).clamp(0.0, 49.0) / 100.0) as f64;
    let clip0 = (bc > 0.0 || wc > 0.0).then(|| clip_points(&histograms(img)[3], bc, wc));
    let (w, hgt) = (img.w, img.h);
    let lum: Vec<f32> = img.px.chunks_exact(4).map(|p| if p[3] > 1e-6 { luma([0, 1, 2].map(|k| linear_to_enc(p[k] / p[3]))) } else { 0.0 }).collect();
    let base_s = blur_plane(&lum, w, hgt, s_r);
    let base_h = if (h_r - s_r).abs() < 1e-6 { base_s.clone() } else { blur_plane(&lum, w, hgt, h_r) };
    img.map_rgb(|c, x, y| {
        let i = y * w + x;
        let ws = (1.0 - base_s[i] / s_tw).clamp(0.0, 1.0).powi(2);
        let wh = ((base_h[i] - (1.0 - h_tw)) / h_tw).clamp(0.0, 1.0).powi(2);
        let gain = (1.0 + s_amt * ws * 2.0) * (1.0 - h_amt * wh * 0.5);
        let v = c.map(linear_to_enc);
        let l = luma(v);
        let nl = l * gain;
        let sat = gain.max(1e-3).powf(cc);
        let shift = (0.5 + (nl - 0.5) * (1.0 + mc)) - nl;
        let o = v.map(|q| (nl + (q - l) * sat + shift).max(0.0));
        dec_unclamped(lerp3(o, v, blend))
    });
    if let Some(lo_hi0) = clip0 {
        let lo_hi1 = clip_points(&histograms(img)[3], bc, wc);
        if lo_hi0 != lo_hi1 {
            let k = (lo_hi0.1 - lo_hi0.0) / (lo_hi1.1 - lo_hi1.0);
            img.map_rgb(|c, _, _| dec_unclamped(c.map(|q| (lo_hi0.0 + (linear_to_enc(q) - lo_hi1.0) * k).max(0.0))));
        }
    }
}

/// sRGB encoding that keeps values above 1 (super-whites) instead of clamping them.
#[inline]
fn linear_to_enc(v: f32) -> f32 {
    if v <= 1.0 { assembly_color::linear_to_srgb(v.max(0.0)) } else { 1.0 + (v - 1.0) / 2.4 }
}
#[inline]
fn enc_to_linear(v: f32) -> f32 {
    if v <= 1.0 { assembly_color::srgb_to_linear(v.max(0.0)) } else { 1.0 + (v - 1.0) * 2.4 }
}
fn dec_unclamped(c: [f32; 3]) -> [f32; 3] {
    c.map(enc_to_linear)
}

#[inline]
fn knee(v: f32, max: f32, comp: f32) -> f32 {
    let k = max * (1.0 - comp);
    if comp <= 0.0 || v <= k {
        return v.min(max);
    }
    let r = max - k;
    k + r * (1.0 - (-(v - k) / r).exp())
}

pub(crate) fn limit(v: [f32; 3], max: f32, comp: f32, axis: u32) -> [f32; 3] {
    let m = Matrix::Bt709;
    let ycc = rgb_to_ycbcr(v[0], v[1], v[2], m);
    let (kr, kb) = (0.2126f32, 0.0722f32);
    let to_rgb = |y: f32, cb: f32, cr: f32| {
        let r = y + 2.0 * (1.0 - kr) * cr;
        let b = y + 2.0 * (1.0 - kb) * cb;
        let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
        [r, g, b]
    };
    let (mut y, mut cb, mut cr) = (ycc[0], ycc[1], ycc[2]);
    if axis != 1 {
        y = knee(y.max(0.0), max, comp);
    }
    if axis != 0 {
        // scale chroma so every channel fits 0…max (the gamut of legal R′G′B′)
        let rgb = to_rgb(y, cb, cr);
        let mut s = 1.0f32;
        for &ch in &rgb {
            let d = ch - y;
            if ch > max && d > 1e-6 {
                s = s.min(((max - y) / d).max(0.0));
            }
            if ch < 0.0 && d < -1e-6 {
                s = s.min((y / -d).max(0.0));
            }
        }
        if axis == 3 && s < 1.0 {
            // smart limit: soft chroma compression rather than a hard cut
            s = knee(s, 1.0, comp.max(0.03)).min(1.0);
        }
        cb *= s;
        cr *= s;
    }
    to_rgb(y, cb, cr).map(|q| q.clamp(0.0, max))
}

/// Vignette: darkens (negative Amount, towards Color) or lightens the frame edges.
pub fn vignette(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let amt = fv(e, "amount", cx) / 100.0;
    if amt.abs() < 1e-5 {
        return;
    }
    let mid = fv(e, "midpoint", cx) / 100.0;
    let round = fv(e, "roundness", cx) / 100.0;
    let feather = (fv(e, "feather", cx) / 100.0).max(0.01);
    let col = cv(e, "color", cx);
    let target = if amt < 0.0 { [col[0], col[1], col[2]] } else { [1.0; 3] };
    let hi = cx.unclamped;
    let (w, h) = (img.w as f32, img.h as f32);
    let aspect = w / h;
    img.map_rgb(|c, x, y| {
        let mut nx = (x as f32 + 0.5) / w * 2.0 - 1.0;
        let ny = (y as f32 + 0.5) / h * 2.0 - 1.0;
        // roundness 100 = circle; 0 = an ellipse following the frame; −100 = squarer
        if round > 0.0 {
            nx *= 1.0 + (aspect - 1.0) * round;
        }
        let p = if round < 0.0 { 2.0 + (-round) * 6.0 } else { 2.0 };
        // 0 at the centre, 1 at the corners
        let d = (nx.abs().powf(p) + ny.abs().powf(p)).powf(1.0 / p) / 2f32.powf(1.0 / p);
        let edge = smoothstep(mid - feather * 0.5, mid + feather * 0.5, d);
        crate::effects::dec_u(lerp3(enc(c), target, edge * amt.abs()), hi)
    });
}

/// Logo Cutout: removes a flat white/black/custom background by un-multiplying it — the alpha of
/// a pixel is how far it is from the background towards the gamut edge, and the colour is
/// recovered as if it had been composited over that background.
pub fn logo_cutout(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let bg = match chv(e, "background") {
        0 => [1.0; 3],
        1 => [0.0; 3],
        _ => {
            let c = cv(e, "color", cx);
            [c[0], c[1], c[2]]
        }
    };
    let th = fv(e, "threshold", cx) / 100.0;
    let soft = (fv(e, "softness", cx) / 100.0).max(1e-3);
    let unmult = bv(e, "unmultiply");
    let invert = bv(e, "invert");
    img.px.par_chunks_mut(4).for_each(|p| {
        if p[3] <= 1e-6 {
            return;
        }
        let v = enc(Image::unpremul([p[0], p[1], p[2], p[3]]));
        let mut a0 = 0.0f32;
        for k in 0..3 {
            let d = v[k] - bg[k];
            let room = if d >= 0.0 { 1.0 - bg[k] } else { bg[k] };
            if room > 1e-6 {
                a0 = a0.max(d.abs() / room);
            }
        }
        let a0 = a0.clamp(0.0, 1.0);
        let mut a = ((a0 - th) / ((1.0 - th).max(1e-3) * soft)).clamp(0.0, 1.0);
        if invert {
            a = 1.0 - a;
        }
        let col = if unmult && a0 > 1e-4 && !invert { [0, 1, 2].map(|k| (bg[k] + (v[k] - bg[k]) / a0).clamp(0.0, 1.0)) } else { v };
        let l = dec(col);
        let na = a * p[3];
        p.copy_from_slice(&[l[0] * na, l[1] * na, l[2] * na, na]);
    });
}

/// Chroma Key: a colour-difference keyer working in Y′CbCr against the key colour's chroma, with
/// The reference editor's matte generation, cleanup, spill suppression and colour correction stages.
pub fn ultra_key(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    UltraKey::eval(e, cx).apply(img);
}

/// Chroma Key's parameters evaluated at a time (`crate::gpufx::FxOp::UltraKey`; the GPU stage
/// runs the same numbers in `fx.wgsl`).
#[derive(Clone, Debug, PartialEq)]
pub struct UltraKey {
    /// The key colour in Y′CbCr (BT.709) and its chroma magnitude², floored at 1e-6.
    pub k: [f32; 3],
    pub kmag2: f32,
    /// The key colour's dominant channel (0 R, 1 G, 2 B): the one spill suppression limits.
    pub dom: u32,
    /// 0 Composite, 1 Alpha Channel, 2 Color Channel.
    pub output: u32,
    pub gain: f32,
    pub highlight: f32,
    pub shadow: f32,
    pub tol: f32,
    pub pedestal: f32,
    /// Choke / Soften radii in working pixels (0: off), as [`ultra_matte_filter`] clamps them.
    pub choke: f32,
    pub soften: f32,
    /// Contrast (0..1; applied when above 0) about Mid Point.
    pub contrast: f32,
    pub mid: f32,
    pub spill: f32,
    pub desat: f32,
    pub range: f32,
    pub sluma: f32,
    /// Colour correction (saturation and luminance scales, hue turn) and whether it changes anything.
    pub cc: bool,
    pub cc_s: f32,
    pub cc_h: f32,
    pub cc_l: f32,
}

/// A matte-filter radius as [`ultra_matte_filter`] uses it (0: the filter is off).
fn matte_radius(on: bool, radius: f32) -> f32 {
    if on && radius.is_finite() { radius.clamp(0.0, 64.0) } else { 0.0 }
}

impl UltraKey {
    pub fn eval(e: &EffectInstance, cx: &FxCtx) -> Self {
        let kc = cv(e, "key_color", cx);
        let k = rgb_to_ycbcr(kc[0], kc[1], kc[2], Matrix::Bt709);
        let kmag2 = (k[1] * k[1] + k[2] * k[2]).max(1e-6);
        let setting = chv(e, "setting");
        let (g_mul, ped_mul) = match setting {
            1 => (0.85, 0.7),
            2 => (1.2, 1.5),
            _ => (1.0, 1.0),
        };
        let transparency = fv(e, "transparency", cx) / 100.0;
        let dom = if kc[1] >= kc[0] && kc[1] >= kc[2] {
            1
        } else if kc[2] >= kc[0] {
            2
        } else {
            0
        };
        let choke = fv(e, "choke", cx) / 100.0;
        let soften = fv(e, "soften", cx) / 100.0;
        let (cc_s, cc_h, cc_l) = (fv(e, "cc_saturation", cx) / 100.0, fv(e, "cc_hue", cx) / 360.0, fv(e, "cc_luminance", cx) / 100.0);
        Self {
            k,
            kmag2,
            dom,
            output: chv(e, "output"),
            gain: (1.0 + 2.0 * transparency) * g_mul,
            highlight: fv(e, "highlight", cx) / 100.0,
            shadow: fv(e, "shadow", cx) / 100.0,
            tol: 0.08 + fv(e, "tolerance", cx) / 100.0 * 0.5,
            pedestal: (fv(e, "pedestal", cx) / 100.0 * 0.3 * ped_mul).min(0.9),
            choke: matte_radius(choke > 0.0, choke * 4.0 * cx.px_scale),
            soften: matte_radius(soften > 0.0, soften * 4.0 * cx.px_scale),
            contrast: fv(e, "contrast", cx) / 100.0,
            mid: fv(e, "mid_point", cx) / 100.0,
            spill: fv(e, "spill", cx) / 100.0,
            desat: fv(e, "desaturate", cx) / 100.0,
            range: fv(e, "range", cx) / 100.0,
            sluma: fv(e, "spill_luma", cx) / 100.0,
            cc: (cc_s - 1.0).abs() > 1e-4 || cc_h.abs() > 1e-6 || (cc_l - 1.0).abs() > 1e-4,
            cc_s,
            cc_h,
            cc_l,
        }
    }

    /// The CPU reference.
    pub fn apply(&self, img: &mut Image) {
        let UltraKey { k, kmag2, dom, output, gain, highlight, shadow, tol, pedestal, .. } = *self;
        let dom = dom.min(2) as usize;
        // matte
        let n = img.w * img.h;
        let mut alpha = vec![1.0f32; n];
        alpha.par_iter_mut().zip(img.px.par_chunks(4)).for_each(|(a, p)| {
            if p[3] <= 1e-6 {
                *a = 0.0;
                return;
            }
            let v = enc(Image::unpremul([p[0], p[1], p[2], p[3]]));
            let y = rgb_to_ycbcr(v[0], v[1], v[2], Matrix::Bt709);
            let proj = (y[1] * k[1] + y[2] * k[2]) / kmag2;
            let perp = ((y[1] - proj * k[1]).powi(2) + (y[2] - proj * k[2]).powi(2)).sqrt() / kmag2.sqrt();
            let keyness = proj.clamp(0.0, 1.5) * (1.0 - smoothstep(0.0, tol, perp));
            let mut m = (1.0 - keyness * gain).clamp(0.0, 1.0);
            m += (y[0] - k[0]).max(0.0) * highlight * 2.0 * keyness.min(1.0);
            m += (k[0] - y[0]).max(0.0) * shadow * 2.0 * keyness.min(1.0);
            *a = ((m.clamp(0.0, 1.0) - pedestal) / (1.0 - pedestal)).clamp(0.0, 1.0);
        });
        // cleanup
        if self.choke > 0.0 {
            alpha = ultra_matte_filter(&alpha, img.w, img.h, self.choke, true);
        }
        if self.soften > 0.0 {
            alpha = ultra_matte_filter(&alpha, img.w, img.h, self.soften, false);
        }
        let (contrast, mid) = (self.contrast, self.mid);
        if contrast > 0.0 {
            let g = 1.0 + contrast * 4.0;
            alpha.par_iter_mut().for_each(|a| *a = ((*a - mid) * g + mid).clamp(0.0, 1.0));
        }
        // spill suppression + colour correction on the foreground
        let UltraKey { spill, desat, range, sluma, cc, cc_s, cc_h, cc_l, .. } = *self;
        img.px.par_chunks_mut(4).zip(alpha.par_iter()).for_each(|(p, &a)| {
            let src_a = p[3];
            let mut v = enc(Image::unpremul([p[0], p[1], p[2], p[3]]));
            let (o1, o2) = (v[(dom + 1) % 3], v[(dom + 2) % 3]);
            let limit = o1.max(o2) * (1.0 - range) + (o1 + o2) * 0.5 * range;
            let excess = (v[dom] - limit).max(0.0);
            if excess > 0.0 && spill > 0.0 {
                let l0 = luma(v);
                v[dom] -= excess * spill;
                let l1 = luma(v);
                let comp = (l0 - l1) * sluma;
                v = v.map(|q| q + comp);
            }
            // Desaturate targets the nearly transparent screen/edge, not opaque foreground.
            // It remains independent of the Spill compensation slider.
            let lm = luma(v);
            let amount = desat * (1.0 - a) * (excess * 4.0).min(1.0);
            v = v.map(|q| lm + (q - lm) * (1.0 - amount));
            if cc {
                let mut h = rgb_to_hsl(v[0].clamp(0.0, 1.0), v[1].clamp(0.0, 1.0), v[2].clamp(0.0, 1.0));
                h[0] = (h[0] + cc_h).rem_euclid(1.0);
                h[1] = (h[1] * cc_s).clamp(0.0, 1.0);
                h[2] = (h[2] * cc_l).clamp(0.0, 1.0);
                v = hsl_to_rgb(h[0], h[1], h[2]);
            }
            let l = dec(v);
            match output {
                1 => {
                    let g = assembly_color::srgb_to_linear(a);
                    p.copy_from_slice(&[g * src_a, g * src_a, g * src_a, src_a]);
                }
                2 => p.copy_from_slice(&[l[0] * src_a, l[1] * src_a, l[2] * src_a, src_a]),
                _ => {
                    let na = a * src_a;
                    p.copy_from_slice(&[l[0] * na, l[1] * na, l[2] * na, na]);
                }
            }
        });
    }
}

/// Fractional square erosion / box blur. At full resolution 100% is a 9×9 kernel.
/// Separable passes keep the work linear in pixels and kernel width.
fn ultra_matte_filter(src: &[f32], w: usize, h: usize, radius: f32, erode: bool) -> Vec<f32> {
    let radius = if radius.is_finite() { radius.clamp(0.0, 64.0) } else { 0.0 };
    let lo = radius.floor() as usize;
    let fraction = radius - lo as f32;
    let integer = |r: usize| {
        let mut horizontal = vec![0.0; src.len()];
        horizontal.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let mut value = if erode { 1.0f32 } else { 0.0 };
                for offset in 0..=2 * r {
                    let xx = x.saturating_add(offset).saturating_sub(r).min(w - 1);
                    let sample = src[y * w + xx];
                    if erode {
                        value = value.min(sample);
                    } else {
                        value += sample;
                    }
                }
                *out = if erode { value } else { value / (2 * r + 1) as f32 };
            }
        });
        let mut result = vec![0.0; src.len()];
        result.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let mut value = if erode { 1.0f32 } else { 0.0 };
                for offset in 0..=2 * r {
                    let yy = y.saturating_add(offset).saturating_sub(r).min(h - 1);
                    let sample = horizontal[yy * w + x];
                    if erode {
                        value = value.min(sample);
                    } else {
                        value += sample;
                    }
                }
                *out = if erode { value } else { value / (2 * r + 1) as f32 };
            }
        });
        result
    };
    let mut result = integer(lo);
    if fraction > 0.0 {
        let upper = integer(lo + 1);
        result.par_iter_mut().zip(upper).for_each(|(a, b)| *a += (b - *a) * fraction);
    }
    result
}

/// Track Matte Key: multiplies the layer by another video track's alpha or luma (sampled where
/// the layer lands in the frame).
pub fn track_matte(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let idx = chv(e, "matte") as usize;
    if idx == 0 {
        return;
    }
    let Some(env) = cx.env else { return };
    let Some(matte) = env.track(idx - 1) else { return };
    apply_matte(img, &matte, &env.layer_to_output(), chv(e, "composite") == 1, bv(e, "reverse"));
}

/// Multiply `img` (layer pixels) by `matte` (output pixels) mapped through `m`.
pub(crate) fn apply_matte(img: &mut Image, matte: &Image, m: &Affine, use_luma: bool, reverse: bool) {
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let o = m.apply(Vec2::new(x as f64 + 0.5, y as f64 + 0.5));
            let s = matte.sample_bilinear(o.x as f32, o.y as f32);
            let mut v = if use_luma { assembly_color::linear_to_srgb(luma([s[0], s[1], s[2]]).clamp(0.0, 1.0)) } else { s[3] };
            if reverse {
                v = 1.0 - v;
            }
            for c in &mut row[x * 4..x * 4 + 4] {
                *c *= v.clamp(0.0, 1.0);
            }
        }
    });
}

/// Cineon Converter (Kodak Cineon printing-density model, film gamma 0.6, 0.002 density / code).
pub fn cineon(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let mode = chv(e, "conversion");
    let black = fv(e, "black10", cx);
    let white = fv(e, "white10", cx).max(black + 1.0);
    let ib = fv(e, "black_internal", cx) / 255.0;
    let iw = fv(e, "white_internal", cx) / 255.0;
    let gamma = fv(e, "gamma", cx).max(0.1);
    let roll = fv(e, "rolloff", cx) / 255.0;
    img.map_rgb(|c, _, _| dec(enc(c).map(|v| cineon_value(v, mode, black, white, ib, iw, gamma, roll))));
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cineon_value(v: f32, mode: u32, black: f32, white: f32, ib: f32, iw: f32, gamma: f32, roll: f32) -> f32 {
    let k = 0.002 / 0.6;
    let offset = 10f32.powf((black - white) * k);
    match mode {
        0 => {
            let code = v * 1023.0;
            let linv = ((10f32.powf((code - white) * k) - offset) / (1.0 - offset)).max(0.0);
            // A collapsed output range is constant before rolloff, even when extreme gamma
            // overflows the intermediate intensity (infinity times zero would be NaN).
            let mut o = if iw == ib { ib } else { ib + linv.powf(1.0 / gamma) * (iw - ib) };
            let r0 = 1.0 - roll;
            if roll > 1e-4 && o > r0 {
                o = r0 + roll * (1.0 - (-(o - r0) / roll).exp());
            }
            o.clamp(0.0, 1.0)
        }
        1 => {
            let d = ((v - ib) / (iw - ib).max(1e-4)).clamp(0.0, 1.0);
            let linv = d.powf(gamma);
            let code = white + (linv * (1.0 - offset) + offset).max(1e-6).log10() / k;
            (code / 1023.0).clamp(0.0, 1.0)
        }
        _ => {
            let code = v * 1023.0;
            (((code - black) / (white - black)) * (685.0 - 95.0) + 95.0) / 1023.0
        }
    }
}

/// Noise (and Noise (Legacy)): per-frame random noise added in display space, with grain size.
pub fn noise(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let amt = fv(e, "amount", cx) / 100.0;
    if amt <= 0.0 {
        return;
    }
    let colored = bv(e, "color");
    let clip = bv(e, "clip");
    let grain = (fv(e, "grain_size", cx).max(1.0) * cx.px_scale).max(1.0);
    let frame = (cx.seconds * 30.0) as u64;
    let w = img.w;
    img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let p = &mut row[x * 4..x * 4 + 4];
            let a = p[3];
            if a <= 0.0 {
                continue;
            }
            let (gx, gy) = ((x as f32 / grain) as usize, (y as f32 / grain) as usize);
            let h = |z: u64| crate::effects::hash3(gx, gy, z) - 0.5;
            let n0 = h(frame);
            let ns = if colored { [n0, h(frame + 7777), h(frame + 99_991)] } else { [n0; 3] };
            let c = enc([p[0] / a, p[1] / a, p[2] / a]);
            let mut o = [c[0] + ns[0] * amt, c[1] + ns[1] * amt, c[2] + ns[2] * amt];
            if clip {
                o = o.map(|v| v.clamp(0.0, 1.0));
            }
            // The clipping switch applies in encoded space; preserve over-range signal otherwise.
            let o = o.map(assembly_color::srgb_to_linear);
            p[0] = o[0] * a;
            p[1] = o[1] * a;
            p[2] = o[2] * a;
        }
    });
}
