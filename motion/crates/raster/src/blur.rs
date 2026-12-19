//! Blurs: separable box passes (exact running sums) approximating Gaussians, plus directional
//! and radial (spin/zoom) blurs.
//!
//! Box passes run straight on row-major pixels: horizontal passes per row, vertical passes over
//! blocks of rows with a per-column running sum (no transposes), ping-ponging between two
//! buffers so a Gaussian allocates two images regardless of the number of passes.

use rayon::prelude::*;

use crate::{Image, Px};

/// One horizontal box pass of radius `r` (window 2r+1) over each row of `src` (width `w`) into
/// `out`; `repeat` = edge pixels extend, otherwise transparent.
fn box_h_into(src: &[Px], out: &mut [Px], w: usize, r: usize, repeat: bool) {
    if r == 0 {
        out.copy_from_slice(src);
        return;
    }
    let norm = 1.0 / (2 * r + 1) as f32;
    out.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, row)| {
        let get = |i: isize| -> Px {
            if i < 0 {
                if repeat { row[0] } else { [0.0; 4] }
            } else if i as usize >= w {
                if repeat { row[w - 1] } else { [0.0; 4] }
            } else {
                row[i as usize]
            }
        };
        let mut acc = [0.0f32; 4];
        for i in -(r as isize)..=(r as isize) {
            let p = get(i);
            for c in 0..4 {
                acc[c] += p[c];
            }
        }
        for x in 0..w {
            o[x] = acc.map(|v| v * norm);
            let add = get(x as isize + r as isize + 1);
            let sub = get(x as isize - r as isize);
            for c in 0..4 {
                acc[c] += add[c] - sub[c];
            }
        }
    });
}

/// One vertical box pass (same semantics as [`box_h_into`] along columns).
fn box_v_into(src: &[Px], out: &mut [Px], w: usize, h: usize, r: usize, repeat: bool) {
    if r == 0 {
        out.copy_from_slice(src);
        return;
    }
    let norm = 1.0 / (2 * r + 1) as f32;
    let block = (4 * r).clamp(32, 256);
    let row = |i: isize| -> Option<&[Px]> {
        if i < 0 {
            repeat.then(|| &src[0..w])
        } else if i as usize >= h {
            repeat.then(|| &src[(h - 1) * w..h * w])
        } else {
            Some(&src[i as usize * w..(i as usize + 1) * w])
        }
    };
    out.par_chunks_mut(w * block).enumerate().for_each(|(bi, chunk)| {
        let ya = (bi * block) as isize;
        let mut acc = vec![[0.0f32; 4]; w];
        for i in ya - r as isize..=ya + r as isize {
            if let Some(rw) = row(i) {
                for (a, p) in acc.iter_mut().zip(rw) {
                    for c in 0..4 {
                        a[c] += p[c];
                    }
                }
            }
        }
        for (yy, o) in chunk.chunks_mut(w).enumerate() {
            let y = ya + yy as isize;
            for (o, a) in o.iter_mut().zip(&acc) {
                *o = a.map(|v| v * norm);
            }
            match (row(y + r as isize + 1), row(y - r as isize)) {
                (Some(add), Some(sub)) => {
                    for ((a, p), q) in acc.iter_mut().zip(add).zip(sub) {
                        for c in 0..4 {
                            a[c] += p[c] - q[c];
                        }
                    }
                }
                (Some(add), None) => {
                    for (a, p) in acc.iter_mut().zip(add) {
                        for c in 0..4 {
                            a[c] += p[c];
                        }
                    }
                }
                (None, Some(sub)) => {
                    for (a, q) in acc.iter_mut().zip(sub) {
                        for c in 0..4 {
                            a[c] -= q[c];
                        }
                    }
                }
                (None, None) => {}
            }
        }
    });
}

/// Run horizontal passes with radii `rx` then vertical passes with radii `ry`.
fn box_passes(img: &Image, rx: &[usize], ry: &[usize], repeat: bool) -> Image {
    let (w, h) = (img.width as usize, img.height as usize);
    let passes: Vec<(bool, usize)> = rx.iter().map(|&r| (false, r)).chain(ry.iter().map(|&r| (true, r))).filter(|p| p.1 > 0).collect();
    if passes.is_empty() || w == 0 || h == 0 {
        return img.clone();
    }
    let mut a = Image::new(img.width, img.height);
    let mut b = Image::new(img.width, img.height);
    for (i, &(vertical, r)) in passes.iter().enumerate() {
        let src: &[Px] = if i == 0 { &img.data } else { &a.data };
        if vertical {
            box_v_into(src, &mut b.data, w, h, r, repeat);
        } else {
            box_h_into(src, &mut b.data, w, r, repeat);
        }
        std::mem::swap(&mut a, &mut b);
    }
    a
}

/// Box radii for `n` passes approximating a Gaussian of `sigma` (Kovesi / "boxes for Gauss").
fn box_radii(sigma: f64, n: usize) -> Vec<usize> {
    if sigma <= 0.0 {
        return vec![0; n];
    }
    let w_ideal = (12.0 * sigma * sigma / n as f64 + 1.0).sqrt();
    let mut wl = w_ideal.floor() as i64;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let m_ideal = (12.0 * sigma * sigma - (n as i64 * wl * wl) as f64 - 4.0 * n as f64 * wl as f64 - 3.0 * n as f64) / (-4.0 * wl as f64 - 4.0);
    let m = m_ideal.round() as i64;
    (0..n as i64).map(|i| (((if i < m { wl } else { wu }) - 1) / 2).max(0) as usize).collect()
}

/// Separable box blur with given radii, `iterations` passes.
pub fn box_blur(img: &Image, rx: usize, ry: usize, iterations: usize, repeat: bool) -> Image {
    let n = iterations.max(1);
    box_passes(img, &vec![rx; n], &vec![ry; n], repeat)
}

/// Gaussian blur with standard deviations in pixels (3 box passes per axis).
pub fn gaussian_blur(img: &Image, sigma_x: f64, sigma_y: f64, repeat: bool) -> Image {
    let rx = if sigma_x > 0.05 { box_radii(sigma_x, 3) } else { vec![] };
    let ry = if sigma_y > 0.05 { box_radii(sigma_y, 3) } else { vec![] };
    box_passes(img, &rx, &ry, repeat)
}

/// Normalised taps of a sampled Gaussian of `sigma` (radius ceil(3 sigma)), centre first.
pub fn gauss_taps(sigma: f64) -> Vec<f32> {
    let r = (sigma * 3.0).ceil().max(1.0) as usize;
    let w: Vec<f64> = (0..=r).map(|i| (-((i * i) as f64) / (2.0 * sigma * sigma)).exp()).collect();
    let sum = w[0] + 2.0 * w[1..].iter().sum::<f64>();
    w.iter().map(|v| (v / sum) as f32).collect()
}

/// Above this sigma the sampled Gaussians switch to [`SAMPLED_BOX_PASSES`] box passes per axis, which
/// cost O(1) per pixel instead of O(sigma) and differ from the sampled kernel by under 2 levels
/// at such widths (the sampled kernel only matters at small sigmas). The GPU mirrors the switch.
pub const SAMPLED_MAX_SIGMA: f64 = 24.0;

/// Box passes per axis replacing a sampled Gaussian wider than [`SAMPLED_MAX_SIGMA`].
pub const SAMPLED_BOX_PASSES: usize = 5;

/// Gaussian blur by direct convolution with a sampled Gaussian per axis (exact at small sigmas,
/// where [`gaussian_blur`]'s whole-pixel boxes are coarse); `repeat` = edge pixels extend,
/// otherwise transparent. Axes wider than [`SAMPLED_MAX_SIGMA`] use box passes.
pub fn gaussian_blur_sampled(img: &Image, sigma_x: f64, sigma_y: f64, repeat: bool) -> Image {
    let pass = |src: &Image, sigma: f64, vertical: bool| -> Image {
        if sigma <= 0.05 {
            return src.clone();
        }
        if sigma > SAMPLED_MAX_SIGMA {
            let r = box_radii(sigma, SAMPLED_BOX_PASSES);
            return if vertical { box_passes(src, &[], &r, repeat) } else { box_passes(src, &r, &[], repeat) };
        }
        taps_pass(src, &gauss_taps(sigma), vertical, repeat)
    };
    pass(&pass(img, sigma_x, false), sigma_y, true)
}

/// Normalised taps (centre first) of two passes of a box `width` pixels wide (fractional widths
/// weigh the end pixels by the part they cover): a tent of half-width `width`.
pub fn tent_taps(width: f64) -> Vec<f32> {
    let width = width.max(1.0);
    let n = (width / 2.0).ceil() as i64 + 1;
    let bx: Vec<f64> = (-n..=n).map(|x| ((x as f64 + 0.5).min(width / 2.0) - (x as f64 - 0.5).max(-width / 2.0)).clamp(0.0, 1.0)).collect();
    let len = bx.len() * 2 - 1;
    let mut t = vec![0.0f64; len];
    for (i, a) in bx.iter().enumerate() {
        for (j, b) in bx.iter().enumerate() {
            t[i + j] += a * b;
        }
    }
    let sum: f64 = t.iter().sum::<f64>().max(1e-12);
    let c = len / 2;
    let mut taps: Vec<f32> = t[c..].iter().map(|v| (v / sum) as f32).collect();
    while taps.len() > 1 && taps.last().is_some_and(|v| *v <= 0.0) {
        taps.pop();
    }
    taps
}

/// Above this width [`tent_blur`] uses two whole-pixel box passes (O(1) per pixel) instead of the
/// fractional tent taps (under a level apart at such widths). The GPU mirrors the switch.
pub const TENT_MAX_WIDTH: f64 = 48.0;

/// One axis (`vertical` or not) blurred by two passes of a box `width` pixels wide
/// ([`tent_taps`]; whole-pixel boxes above [`TENT_MAX_WIDTH`]).
pub fn tent_blur(img: &Image, width: f64, vertical: bool, repeat: bool) -> Image {
    if width > TENT_MAX_WIDTH {
        let r = [tent_box_radius(width); 2];
        return if vertical { box_passes(img, &[], &r, repeat) } else { box_passes(img, &r, &[], repeat) };
    }
    taps_pass(img, &tent_taps(width), vertical, repeat)
}

/// The whole-pixel box radius standing in for a box `width` pixels wide.
pub fn tent_box_radius(width: f64) -> usize {
    ((width - 1.0) / 2.0).round().max(0.0) as usize
}

/// One separable pass of the symmetric `taps` (centre first) along x or y (`vertical`); `repeat`
/// = edge pixels extend, otherwise transparent.
pub fn taps_pass(src: &Image, taps: &[f32], vertical: bool, repeat: bool) -> Image {
    let (w, h) = (src.width as i64, src.height as i64);
    let Some(&t0) = taps.first() else { return src.clone() };
    let mut out = Image::new(src.width, src.height);
    out.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            let get = |d: i64| -> Px {
                let (mut sx, mut sy) = if vertical { (x as i64, y as i64 + d) } else { (x as i64 + d, y as i64) };
                if repeat {
                    sx = sx.clamp(0, w - 1);
                    sy = sy.clamp(0, h - 1);
                }
                src.get(sx, sy)
            };
            let mut acc = get(0).map(|v| v * t0);
            for (i, &t) in taps.iter().enumerate().skip(1) {
                let (a, b) = (get(i as i64), get(-(i as i64)));
                for c in 0..4 {
                    acc[c] += (a[c] + b[c]) * t;
                }
            }
            *px = acc;
        }
    });
    out
}

/// Motion blur along `angle_deg` (0 = vertical in the reference motion graphics app's Directional Blur, measured clockwise from
/// up) over `length` pixels.
pub fn directional_blur(img: &Image, angle_deg: f64, length: f64) -> Image {
    if length < 0.5 {
        return img.clone();
    }
    let a = angle_deg.to_radians();
    let (dx, dy) = (a.sin(), -a.cos());
    let taps = directional_taps(length);
    let mut cur = img.clone();
    for _ in 0..3 {
        let mut out = Image::new(img.width, img.height);
        out.rows_mut().for_each(|(y, row)| {
            for (x, px) in row.iter_mut().enumerate() {
                let mut acc = [0.0f32; 4];
                for &(t, wt) in &taps {
                    let p = cur.sample_bilinear(x as f64 + 0.5 + dx * t, y as f64 + 0.5 + dy * t);
                    for c in 0..4 {
                        acc[c] += p[c] * wt;
                    }
                }
                *px = acc;
            }
        });
        cur = out;
    }
    cur
}

/// Directional Blur's kernel: The reference motion graphics app 22.6's dot profiles fit three box passes of width
/// 0.74 x Blur Length + 1 px (Blur Length 1 to 30, within a level) along the direction. One
/// pass as (offset in px, weight) taps; the end taps carry the fractional width.
pub fn directional_taps(length: f64) -> Vec<(f64, f32)> {
    let w = 0.74 * length.max(0.0) + 1.0;
    let r = (w * 0.5 + 0.5).floor().min(512.0) as i32;
    let taps: Vec<(f64, f32)> = (-r..=r).map(|i| (i as f64, (w * 0.5 + 0.5 - i.abs() as f64).clamp(0.0, 1.0) as f32)).collect();
    let sum: f32 = taps.iter().map(|t| t.1).sum();
    taps.into_iter().map(|(t, wt)| (t, wt / sum.max(1e-6))).collect()
}

/// Radial blur around `center`: `spin` (degrees) or zoom (`amount` as a fraction of distance).
pub fn radial_blur(img: &Image, center: (f64, f64), amount: f64, zoom: bool) -> Image {
    if amount.abs() < 1e-6 {
        return img.clone();
    }
    let n = 32usize;
    let mut out = Image::new(img.width, img.height);
    out.rows_mut().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            let (vx, vy) = (x as f64 + 0.5 - center.0, y as f64 + 0.5 - center.1);
            let mut acc = [0.0f32; 4];
            for i in 0..n {
                let t = i as f64 / (n - 1) as f64 - 0.5;
                let (sx, sy) = if zoom {
                    let k = 1.0 + t * amount;
                    (center.0 + vx * k, center.1 + vy * k)
                } else {
                    let (s, c) = (t * amount).to_radians().sin_cos();
                    (center.0 + vx * c - vy * s, center.1 + vx * s + vy * c)
                };
                let p = img.sample_bilinear(sx, sy);
                for ch in 0..4 {
                    acc[ch] += p[ch];
                }
            }
            *px = acc.map(|v| v / n as f32);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tent_taps_are_two_box_passes() {
        assert_eq!(tent_taps(1.0), vec![1.0]);
        // Box 1/3 1/3 1/3 twice: 3/9, 2/9, 1/9 (centre first).
        let t = tent_taps(3.0);
        assert_eq!(t.len(), 3);
        for (a, b) in t.iter().zip([3.0 / 9.0, 2.0 / 9.0, 1.0 / 9.0]) {
            assert!((a - b).abs() < 1e-6, "{t:?}");
        }
        // A fractional width weighs the end pixels by their cover; mass stays 1.
        let t = tent_taps(6.625);
        assert!((t[0] + 2.0 * t[1..].iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(t[t.len() - 1] > 0.0 && t[t.len() - 1] < t[t.len() - 2]);
        // Wide kernels fall back to whole-pixel boxes (same mass).
        let mut img = Image::new(200, 1);
        img.set(100, 0, [1.0; 4]);
        let wide = tent_blur(&img, 60.0, false, false);
        let mass: f32 = wide.data.iter().map(|p| p[3]).sum();
        assert!((mass - 1.0).abs() < 1e-4, "{mass}");
    }

    #[test]
    fn gaussian_preserves_mass() {
        let mut img = Image::new(64, 64);
        img.set(32, 32, [1.0; 4]);
        let b = gaussian_blur(&img, 4.0, 4.0, false);
        let sum: f32 = b.data.iter().map(|p| p[3]).sum();
        assert!((sum - 1.0).abs() < 1e-3, "{sum}");
        assert!(b.get(32, 32)[3] < 0.05);
    }

    #[test]
    fn sampled_gaussian_is_exact_at_small_sigma() {
        let mut img = Image::new(16, 16);
        img.set(8, 8, [1.0; 4]);
        let b = gaussian_blur_sampled(&img, 0.8, 0.8, false);
        let sum: f32 = b.data.iter().map(|p| p[3]).sum();
        assert!((sum - 1.0).abs() < 1e-5, "{sum}");
        // One pixel over: the normalised sampled Gaussian's ratio exp(-1 / (2 sigma^2)).
        let r = b.get(9, 8)[3] / b.get(8, 8)[3];
        assert!((r - (-1.0f32 / (2.0 * 0.64)).exp()).abs() < 1e-5, "{r}");
        assert_eq!(b.get(7, 8), b.get(9, 8));
    }

    #[test]
    fn wide_sampled_gaussian_switches_to_boxes_within_2_levels() {
        // Above SAMPLED_MAX_SIGMA the sampled blur is box passes (O(1) per pixel); on a hard
        // edge it stays within 2 levels of the true sampled kernel.
        for sigma in [SAMPLED_MAX_SIGMA + 0.5, 60.0] {
            let n = 600u32;
            let mut img = Image::new(n, 1);
            for x in 0..n / 2 {
                img.set(x, 0, [1.0; 4]);
            }
            let b = gaussian_blur_sampled(&img, sigma, 0.0, true);
            let taps = gauss_taps(sigma);
            let mut worst = 0.0f32;
            for x in 0..n as i64 {
                let at = |d: i64| img.get_clamped(x + d, 0)[3];
                let mut r = at(0) * taps[0];
                for (i, &t) in taps.iter().enumerate().skip(1) {
                    r += (at(i as i64) + at(-(i as i64))) * t;
                }
                worst = worst.max((b.get(x, 0)[3] - r).abs());
            }
            assert!(worst * 255.0 < 2.0, "sigma {sigma}: {}", worst * 255.0);
        }
    }

    #[test]
    fn flat_image_stays_flat_with_repeat() {
        let img = Image::filled(20, 10, [0.5, 0.5, 0.5, 1.0]);
        let b = gaussian_blur(&img, 3.0, 3.0, true);
        assert!(b.data.iter().all(|p| (p[0] - 0.5).abs() < 1e-5));
    }

    /// Direct (windowed sum) box filter along x or y: the definition the passes must match.
    fn box_ref(img: &Image, r: usize, vertical: bool, repeat: bool) -> Image {
        let mut out = Image::new(img.width, img.height);
        let (w, h) = (img.width as i64, img.height as i64);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f64; 4];
                for k in -(r as i64)..=(r as i64) {
                    let (sx, sy) = if vertical { (x, y + k) } else { (x + k, y) };
                    let p = if repeat { img.get_clamped(sx, sy) } else { img.get(sx, sy) };
                    for c in 0..4 {
                        acc[c] += p[c] as f64;
                    }
                }
                out.set(x as u32, y as u32, acc.map(|v| (v / (2 * r + 1) as f64) as f32));
            }
        }
        out
    }

    #[test]
    fn passes_match_direct_box_filter() {
        let mut img = Image::new(53, 301);
        for y in 0..301 {
            for x in 0..53 {
                let v = crate::hash_noise(x, y, 3);
                img.set(x, y, [v * 0.5, v * 0.25, v, v]);
            }
        }
        for repeat in [false, true] {
            for (rx, ry) in [(0, 3), (2, 0), (5, 9), (40, 70), (1, 200)] {
                let fast = box_passes(&img, &[rx, rx + 1], &[ry, ry / 2], repeat);
                let mut slow = img.clone();
                for r in [rx, rx + 1] {
                    slow = box_ref(&slow, r, false, repeat);
                }
                for r in [ry, ry / 2] {
                    slow = box_ref(&slow, r, true, repeat);
                }
                for (i, (p, q)) in fast.data.iter().zip(&slow.data).enumerate() {
                    for c in 0..4 {
                        assert!((p[c] - q[c]).abs() < 1e-4, "r {rx},{ry} repeat {repeat} px {i}: {p:?} vs {q:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn radii_sane() {
        let r = box_radii(10.0, 3);
        assert_eq!(r.len(), 3);
        assert!(r.iter().all(|&v| (7..=10).contains(&v)), "{r:?}");
    }
}
