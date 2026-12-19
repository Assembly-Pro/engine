//! Video frames and audio buffers.
//!
//! - [`VideoFrame`]: decoded or rendered pictures. Planar Y'CbCr (8 or 16-bit containers) straight
//!   from decoders, sRGB-encoded RGBA8 from stills/generators, or linear premultiplied RGBA f32 in the
//!   compositor. Pixel data is `Arc`-shared so caches, monitors and export share frames for free.
//! - [`AudioBuffer`]: planar f32 samples.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod native;
pub mod pool;

use std::sync::Arc;

pub use native::{NativePixels, NativeSurface};

use assembly_color::{ColorInfo, DecodeTable, Matrix, Range, linear_to_srgb_u8, normalize_c, normalize_y, srgb_u8_to_linear_table, to_linear, ycbcr_to_rgb};
use assembly_time::Tick;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Chroma subsampling of planar Y'CbCr.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Chroma {
    C420,
    C422,
    C444,
}

impl Chroma {
    /// (horizontal shift, vertical shift)
    pub fn shifts(self) -> (u32, u32) {
        match self {
            Chroma::C420 => (1, 1),
            Chroma::C422 => (1, 0),
            Chroma::C444 => (0, 0),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Chroma::C420 => "4:2:0",
            Chroma::C422 => "4:2:2",
            Chroma::C444 => "4:4:4",
        }
    }
}

#[derive(Clone, Debug)]
pub enum PixelData {
    /// Straight-alpha, sRGB/709-encoded RGBA, 8 bits per channel.
    Rgba8(Arc<Vec<u8>>),
    /// Premultiplied, linear-light RGBA f32 (compositor working format).
    RgbaF32(Arc<Vec<f32>>),
    /// 8-bit planar Y'CbCr (optionally with an alpha plane).
    Yuv8 { planes: [Arc<Vec<u8>>; 3], chroma: Chroma, alpha: Option<Arc<Vec<u8>>> },
    /// 9–16-bit planar Y'CbCr stored in u16 (`bits` significant bits).
    Yuv16 { planes: [Arc<Vec<u16>>; 3], chroma: Chroma, bits: u32, alpha: Option<Arc<Vec<u16>>> },
    /// Y'CbCr held by the OS decoder in GPU-visible memory (zero-copy hardware decoding, see
    /// [`native`]). The GPU compositor samples it in place; every CPU use goes through
    /// [`NativePixels::cpu`] (planar `Yuv8` / `Yuv16`, read back once and cached).
    Native(NativePixels),
}

#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: PixelData,
    pub color: ColorInfo,
    /// Pixel aspect ratio (num, den).
    pub par: (u32, u32),
    /// Presentation time in media time (informational).
    pub pts: Tick,
}

/// Rebuild the lines of one field from the other: `rows` rows of `row_len` values; the rows of
/// the kept field (even rows when `keep_even`) stay, the others become the average of the kept
/// rows above and below (line interpolation, §"basic deinterlace": no motion detection).
fn interpolate_field<T: Copy>(data: &mut [T], row_len: usize, rows: usize, keep_even: bool, avg: impl Fn(T, T) -> T) {
    if row_len == 0 || rows < 2 || data.len() < row_len * rows {
        return;
    }
    let first = if keep_even { 1 } else { 0 };
    for y in (first..rows).step_by(2) {
        let up = if y > 0 { y - 1 } else { y + 1 };
        let down = if y + 1 < rows { y + 1 } else { up };
        for x in 0..row_len {
            data[y * row_len + x] = avg(data[up * row_len + x], data[down * row_len + x]);
        }
    }
}

impl VideoFrame {
    /// The frame with CPU pixels: a [`PixelData::Native`] picture's planar read-back (cached),
    /// anything else as it is (a cheap clone: pixels are shared).
    pub fn to_cpu(&self) -> VideoFrame {
        self.native_cpu().unwrap_or_else(|| self.clone())
    }

    /// `Some(frame with CPU pixels)` for a native frame.
    fn native_cpu(&self) -> Option<VideoFrame> {
        match &self.data {
            PixelData::Native(n) => Some(VideoFrame { data: n.cpu().clone(), ..self.clone() }),
            _ => None,
        }
    }

    /// The frame with the field shown first in time kept and the other field interpolated from it
    /// (an interlaced frame shown in a progressive sequence, without combing on motion).
    pub fn deinterlaced(&self, upper_first: bool) -> VideoFrame {
        let (w, h) = (self.width as usize, self.height as usize);
        let avg8 = |a: u8, b: u8| (a as u16 + b as u16).div_ceil(2) as u8;
        let avg16 = |a: u16, b: u16| (a as u32 + b as u32).div_ceil(2) as u16;
        let avgf = |a: f32, b: f32| (a + b) * 0.5;
        let k = upper_first;
        let data = match &self.data {
            PixelData::Native(_) => return self.to_cpu().deinterlaced(upper_first),
            PixelData::Rgba8(d) => {
                let mut v = (**d).clone();
                interpolate_field(&mut v, w * 4, h, k, avg8);
                PixelData::Rgba8(Arc::new(v))
            }
            PixelData::RgbaF32(d) => {
                let mut v = (**d).clone();
                interpolate_field(&mut v, w * 4, h, k, avgf);
                PixelData::RgbaF32(Arc::new(v))
            }
            PixelData::Yuv8 { planes, chroma, alpha } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
                let plane = |p: &Arc<Vec<u8>>, pw: usize, ph: usize| {
                    let mut v = (**p).clone();
                    interpolate_field(&mut v, pw, ph, k, avg8);
                    Arc::new(v)
                };
                PixelData::Yuv8 {
                    planes: [plane(&planes[0], w, h), plane(&planes[1], cw, ch), plane(&planes[2], cw, ch)],
                    chroma: *chroma,
                    alpha: alpha.as_ref().map(|a| plane(a, w, h)),
                }
            }
            PixelData::Yuv16 { planes, chroma, bits, alpha } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
                let plane = |p: &Arc<Vec<u16>>, pw: usize, ph: usize| {
                    let mut v = (**p).clone();
                    interpolate_field(&mut v, pw, ph, k, avg16);
                    Arc::new(v)
                };
                PixelData::Yuv16 {
                    planes: [plane(&planes[0], w, h), plane(&planes[1], cw, ch), plane(&planes[2], cw, ch)],
                    chroma: *chroma,
                    bits: *bits,
                    alpha: alpha.as_ref().map(|a| plane(a, w, h)),
                }
            }
        };
        VideoFrame { data, ..self.clone() }
    }

    pub fn rgba8(width: u32, height: u32, data: Vec<u8>) -> Self {
        debug_assert_eq!(data.len(), width as usize * height as usize * 4);
        Self { width, height, data: PixelData::Rgba8(Arc::new(data)), color: ColorInfo::SRGB_FULL, par: (1, 1), pts: Tick::ZERO }
    }
    pub fn rgba_f32(width: u32, height: u32, data: Vec<f32>) -> Self {
        debug_assert_eq!(data.len(), (width * height * 4) as usize);
        Self { width, height, data: PixelData::RgbaF32(Arc::new(data)), color: ColorInfo::SRGB_FULL, par: (1, 1), pts: Tick::ZERO }
    }
    pub fn transparent_f32(width: u32, height: u32) -> Self {
        Self::rgba_f32(width, height, vec![0.0; (width * height * 4) as usize])
    }
    pub fn with_pts(mut self, pts: Tick) -> Self {
        self.pts = pts;
        self
    }

    pub fn format_label(&self) -> String {
        match &self.data {
            PixelData::Rgba8(_) => "RGBA 8-bit".into(),
            PixelData::RgbaF32(_) => "RGBA 32-bit float".into(),
            PixelData::Yuv8 { chroma, .. } => format!("YUV {} 8-bit", chroma.label()),
            PixelData::Yuv16 { chroma, bits, .. } => format!("YUV {} {bits}-bit", chroma.label()),
            PixelData::Native(n) => format!("YUV {} {}-bit (GPU)", n.chroma().label(), n.bits()),
        }
    }

    /// Approximate memory footprint in bytes (for caches).
    pub fn byte_size(&self) -> usize {
        match &self.data {
            PixelData::Rgba8(d) => d.len(),
            PixelData::RgbaF32(d) => d.len() * 4,
            PixelData::Yuv8 { planes, alpha, .. } => planes.iter().map(|p| p.len()).sum::<usize>() + alpha.as_ref().map_or(0, |a| a.len()),
            PixelData::Yuv16 { planes, alpha, .. } => (planes.iter().map(|p| p.len()).sum::<usize>() + alpha.as_ref().map_or(0, |a| a.len())) * 2,
            // the surface, plus its CPU copy once something read it back
            PixelData::Native(n) => n.byte_size() * if n.is_read_back() { 2 } else { 1 },
        }
    }

    /// A planar Y'CbCr frame reduced by `n` (2, 4, 8…) in each direction: every sample (luma,
    /// chroma at its own resolution, alpha) is the rounded mean of an `n`×`n` block, chroma format
    /// and bit depth unchanged. Reduced-resolution playback hands the GPU this instead of the full
    /// picture (a quarter / sixteenth of the upload). None for RGBA frames or `n` < 2.
    pub fn box_decimated(&self, n: usize) -> Option<VideoFrame> {
        if n < 2 {
            return None;
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let (ow, oh) = ((w / n).max(1), (h / n).max(1));
        let data = match &self.data {
            PixelData::Yuv8 { planes, chroma, alpha } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
                let (ocw, och) = (ow.div_ceil(1 << sx), oh.div_ceil(1 << sy));
                PixelData::Yuv8 {
                    planes: [
                        Arc::new(box_plane(&planes[0], w, h, ow, oh, n)),
                        Arc::new(box_plane(&planes[1], cw, ch, ocw, och, n)),
                        Arc::new(box_plane(&planes[2], cw, ch, ocw, och, n)),
                    ],
                    chroma: *chroma,
                    alpha: alpha.as_ref().map(|a| Arc::new(box_plane(a, w, h, ow, oh, n))),
                }
            }
            PixelData::Yuv16 { planes, chroma, bits, alpha } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
                let (ocw, och) = (ow.div_ceil(1 << sx), oh.div_ceil(1 << sy));
                PixelData::Yuv16 {
                    planes: [
                        Arc::new(box_plane(&planes[0], w, h, ow, oh, n)),
                        Arc::new(box_plane(&planes[1], cw, ch, ocw, och, n)),
                        Arc::new(box_plane(&planes[2], cw, ch, ocw, och, n)),
                    ],
                    chroma: *chroma,
                    bits: *bits,
                    alpha: alpha.as_ref().map(|a| Arc::new(box_plane(a, w, h, ow, oh, n))),
                }
            }
            // (a GPU-resident picture is sampled at full size: reading it back would cost more)
            PixelData::Rgba8(_) | PixelData::RgbaF32(_) | PixelData::Native(_) => return None,
        };
        Some(VideoFrame { width: ow as u32, height: oh as u32, data, color: self.color, par: self.par, pts: self.pts })
    }

    /// The frame turned clockwise by `quarter_turns` × 90° (a container's display rotation).
    /// Planes rotate at their own resolution; 4:2:2 chroma is widened to 4:4:4 first for a quarter
    /// or three-quarter turn (its half-width chroma would become half-height, which has no
    /// [`Chroma`] variant). The pixel aspect ratio follows the turn. A GPU-resident picture
    /// ([`PixelData::Native`]) is not read back: it records the turn ([`NativePixels::turns`]).
    pub fn rotated(&self, quarter_turns: u8) -> VideoFrame {
        let q = quarter_turns % 4;
        if q == 0 {
            return self.clone();
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let data = match &self.data {
            // (the surface stays as decoded: the turn is recorded, and applied by the GPU's
            // placement or to the CPU copy when one is read)
            PixelData::Native(n) => PixelData::Native(n.rotated(q)),
            PixelData::Rgba8(d) => PixelData::Rgba8(Arc::new(rotate_plane(d, w, h, 4, q))),
            PixelData::RgbaF32(d) => PixelData::RgbaF32(Arc::new(rotate_plane(d, w, h, 4, q))),
            PixelData::Yuv8 { planes, chroma, alpha } => {
                let (c, chroma) = rotate_chroma(planes, *chroma, w, h, q);
                PixelData::Yuv8 {
                    planes: [Arc::new(rotate_plane(&planes[0], w, h, 1, q)), Arc::new(c[0].clone()), Arc::new(c[1].clone())],
                    chroma,
                    alpha: alpha.as_ref().map(|a| Arc::new(rotate_plane(a, w, h, 1, q))),
                }
            }
            PixelData::Yuv16 { planes, chroma, bits, alpha } => {
                let (c, chroma) = rotate_chroma(planes, *chroma, w, h, q);
                PixelData::Yuv16 {
                    planes: [Arc::new(rotate_plane(&planes[0], w, h, 1, q)), Arc::new(c[0].clone()), Arc::new(c[1].clone())],
                    chroma,
                    bits: *bits,
                    alpha: alpha.as_ref().map(|a| Arc::new(rotate_plane(a, w, h, 1, q))),
                }
            }
        };
        let (width, height, par) = if q % 2 == 1 { (self.height, self.width, (self.par.1, self.par.0)) } else { (self.width, self.height, self.par) };
        VideoFrame { width, height, data, color: self.color, par, pts: self.pts }
    }

    /// The frame mirrored: top to bottom when `top_bottom`, otherwise left to right (every plane at
    /// its own resolution). A GPU-resident picture is read back first.
    pub fn mirrored(&self, top_bottom: bool) -> VideoFrame {
        self.remapped(self.width, self.height, |ox, oy, w, h| if top_bottom { (ox, h - 1 - oy) } else { (w - 1 - ox, oy) })
    }

    /// The `w`×`h` region whose top-left is (`x`, `y`), clamped to the frame (at least 1×1).
    /// Subsampled chroma is cut at the sample covering the region's first pixel (an odd offset
    /// shifts colour by half a sample). A GPU-resident picture is read back first.
    pub fn cropped(&self, x: u32, y: u32, w: u32, h: u32) -> VideoFrame {
        let x = x.min(self.width.saturating_sub(1));
        let y = y.min(self.height.saturating_sub(1));
        let (w, h) = (w.clamp(1, self.width.saturating_sub(x).max(1)), h.clamp(1, self.height.saturating_sub(y).max(1)));
        // (plane coordinates scale with the plane: x0 in plane pixels = x * plane width / width)
        let (fw, fx, fy) = (self.width.max(1) as usize, x as usize, y as usize);
        let fh = self.height.max(1) as usize;
        self.remapped(w, h, move |ox, oy, pw, ph| (ox + fx * pw / fw, oy + fy * ph / fh))
    }

    /// A new `w`×`h` frame whose plane pixel (ox, oy) is the source plane's pixel `at(ox, oy,
    /// source plane width, source plane height)` (clamped to the plane); planes keep their
    /// subsampling.
    fn remapped(&self, w: u32, h: u32, at: impl Fn(usize, usize, usize, usize) -> (usize, usize) + Sync) -> VideoFrame {
        if let Some(c) = self.native_cpu() {
            return c.remapped(w, h, at);
        }
        let (sw, sh, ow, oh) = (self.width as usize, self.height as usize, w as usize, h as usize);
        let at = &at;
        let data = match &self.data {
            PixelData::Native(n) => PixelData::Native(n.clone()),
            PixelData::Rgba8(d) => PixelData::Rgba8(Arc::new(remap_plane(d, sw, sh, ow, oh, 4, at))),
            PixelData::RgbaF32(d) => PixelData::RgbaF32(Arc::new(remap_plane(d, sw, sh, ow, oh, 4, at))),
            PixelData::Yuv8 { planes, chroma, alpha } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch, ocw, och) = (sw.div_ceil(1 << sx), sh.div_ceil(1 << sy), ow.div_ceil(1 << sx), oh.div_ceil(1 << sy));
                PixelData::Yuv8 {
                    planes: [
                        Arc::new(remap_plane(&planes[0], sw, sh, ow, oh, 1, at)),
                        Arc::new(remap_plane(&planes[1], cw, ch, ocw, och, 1, at)),
                        Arc::new(remap_plane(&planes[2], cw, ch, ocw, och, 1, at)),
                    ],
                    chroma: *chroma,
                    alpha: alpha.as_ref().map(|a| Arc::new(remap_plane(a, sw, sh, ow, oh, 1, at))),
                }
            }
            PixelData::Yuv16 { planes, chroma, bits, alpha } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch, ocw, och) = (sw.div_ceil(1 << sx), sh.div_ceil(1 << sy), ow.div_ceil(1 << sx), oh.div_ceil(1 << sy));
                PixelData::Yuv16 {
                    planes: [
                        Arc::new(remap_plane(&planes[0], sw, sh, ow, oh, 1, at)),
                        Arc::new(remap_plane(&planes[1], cw, ch, ocw, och, 1, at)),
                        Arc::new(remap_plane(&planes[2], cw, ch, ocw, och, 1, at)),
                    ],
                    chroma: *chroma,
                    bits: *bits,
                    alpha: alpha.as_ref().map(|a| Arc::new(remap_plane(a, sw, sh, ow, oh, 1, at))),
                }
            }
        };
        VideoFrame { width: w, height: h, data, color: self.color, par: self.par, pts: self.pts }
    }

    /// Convert to premultiplied linear RGBA f32 (the compositor's working format).
    pub fn to_linear_f32(&self) -> Vec<f32> {
        self.to_linear_f32_decimated(1).2
    }

    /// Convert to premultiplied linear RGBA f32, box-filtering `n`×`n` blocks (n = 1, 2, 4, 8…)
    /// in linear light. Reduced-resolution playback uses this so it never builds full-size float
    /// buffers. Returns (width, height, pixels).
    pub fn to_linear_f32_decimated(&self, n: usize) -> (usize, usize, Vec<f32>) {
        self.to_linear_f32_decimated_with(n, None)
    }

    /// Like [`VideoFrame::to_linear_f32_decimated`], decoding each channel's signal through
    /// `decode` (a colour-managed curve: log, PQ, HLG scene light…) instead of the frame's
    /// transfer. Float frames are already linear and ignore it.
    pub fn to_linear_f32_decimated_with(&self, n: usize, decode: Option<&DecodeTable>) -> (usize, usize, Vec<f32>) {
        let n = n.max(1);
        let (w, h) = (self.width as usize, self.height as usize);
        let (ow, oh) = ((w / n).max(1), (h / n).max(1));
        let mut out = vec![0f32; ow * oh * 4];
        if let PixelData::RgbaF32(d) = &self.data
            && n == 1
        {
            out.copy_from_slice(d);
            return (ow, oh, out);
        }
        // Encoded (0..1, quantised to 12 bits) → linear lookup for this frame's transfer.
        let info = self.color;
        let lin: Vec<f32> = if decode.is_some() { Vec::new() } else { (0..4096).map(|i| to_linear(i as f32 / 4095.0, info.transfer)).collect() };
        let q = |v: f32| match decode {
            Some(t) => t.lookup(v),
            None => lin[(v.clamp(0.0, 1.0) * 4095.0 + 0.5) as usize],
        };
        let inv = 1.0 / (n * n) as f32;
        match &self.data {
            PixelData::Native(_) => return self.to_cpu().to_linear_f32_decimated_with(n, decode),
            PixelData::RgbaF32(d) => {
                out.par_chunks_mut(ow * 4).enumerate().for_each(|(oy, row)| {
                    for ox in 0..ow {
                        let mut acc = [0f32; 4];
                        for dy in 0..n {
                            let y = (oy * n + dy).min(h - 1);
                            for dx in 0..n {
                                let x = (ox * n + dx).min(w - 1);
                                let i = (y * w + x) * 4;
                                for k in 0..4 {
                                    acc[k] += d[i + k];
                                }
                            }
                        }
                        for k in 0..4 {
                            row[ox * 4 + k] = acc[k] * inv;
                        }
                    }
                });
            }
            PixelData::Rgba8(d) => {
                let table: Vec<f32>;
                let lut: &[f32] = match decode {
                    Some(t) => {
                        table = (0..256).map(|i| t.lookup(i as f32 / 255.0)).collect();
                        &table
                    }
                    None => srgb_u8_to_linear_table(),
                };
                out.par_chunks_mut(ow * 4).enumerate().for_each(|(oy, row)| {
                    for ox in 0..ow {
                        let mut acc = [0f32; 4];
                        for dy in 0..n {
                            let y = (oy * n + dy).min(h - 1);
                            for dx in 0..n {
                                let x = (ox * n + dx).min(w - 1);
                                let s = &d[(y * w + x) * 4..(y * w + x) * 4 + 4];
                                let a = s[3] as f32 / 255.0;
                                acc[0] += lut[s[0] as usize] * a;
                                acc[1] += lut[s[1] as usize] * a;
                                acc[2] += lut[s[2] as usize] * a;
                                acc[3] += a;
                            }
                        }
                        for k in 0..4 {
                            row[ox * 4 + k] = acc[k] * inv;
                        }
                    }
                });
            }
            PixelData::Yuv8 { planes, chroma, alpha } => {
                let (sx, sy) = chroma.shifts();
                let cw = w.div_ceil(1 << sx);
                let ytab: Vec<f32> = (0..256).map(|v| normalize_y(v, 8, info.range)).collect();
                let ctab: Vec<f32> = (0..256).map(|v| normalize_c(v, 8, info.range)).collect();
                let (kr, kb) = info.matrix.kr_kb();
                let kg = 1.0 - kr - kb;
                let (cr_r, cb_b) = (2.0 * (1.0 - kr), 2.0 * (1.0 - kb));
                let (cr_g, cb_g) = (cr_r * kr / kg, cb_b * kb / kg);
                out.par_chunks_mut(ow * 4).enumerate().for_each(|(oy, row)| {
                    for ox in 0..ow {
                        let mut acc = [0f32; 4];
                        for dy in 0..n {
                            let y = (oy * n + dy).min(h - 1);
                            let cy = y >> sy;
                            for dx in 0..n {
                                let x = (ox * n + dx).min(w - 1);
                                let cx = x >> sx;
                                let yy = ytab[planes[0][y * w + x] as usize];
                                let u = ctab[planes[1][cy * cw + cx] as usize];
                                let v = ctab[planes[2][cy * cw + cx] as usize];
                                let a = alpha.as_ref().map_or(1.0, |al| al[y * w + x] as f32 / 255.0);
                                acc[0] += q(yy + cr_r * v) * a;
                                acc[1] += q(yy - cr_g * v - cb_g * u) * a;
                                acc[2] += q(yy + cb_b * u) * a;
                                acc[3] += a;
                            }
                        }
                        for k in 0..4 {
                            row[ox * 4 + k] = acc[k] * inv;
                        }
                    }
                });
            }
            PixelData::Yuv16 { planes, chroma, bits, alpha } => {
                let (sx, sy) = chroma.shifts();
                let cw = w.div_ceil(1 << sx);
                let bits = *bits;
                let amax = ((1u32 << bits) - 1) as f32;
                out.par_chunks_mut(ow * 4).enumerate().for_each(|(oy, row)| {
                    for ox in 0..ow {
                        let mut acc = [0f32; 4];
                        for dy in 0..n {
                            let y = (oy * n + dy).min(h - 1);
                            let cy = y >> sy;
                            for dx in 0..n {
                                let x = (ox * n + dx).min(w - 1);
                                let cx = x >> sx;
                                let yy = normalize_y(planes[0][y * w + x] as u32, bits, info.range);
                                let u = normalize_c(planes[1][cy * cw + cx] as u32, bits, info.range);
                                let v = normalize_c(planes[2][cy * cw + cx] as u32, bits, info.range);
                                let rgb = ycbcr_to_rgb(yy, u, v, info.matrix);
                                let a = alpha.as_ref().map_or(1.0, |al| al[y * w + x] as f32 / amax);
                                acc[0] += q(rgb[0]) * a;
                                acc[1] += q(rgb[1]) * a;
                                acc[2] += q(rgb[2]) * a;
                                acc[3] += a;
                            }
                        }
                        for k in 0..4 {
                            row[ox * 4 + k] = acc[k] * inv;
                        }
                    }
                });
            }
        }
        (ow, oh, out)
    }

    /// Convert to straight-alpha sRGB RGBA8 for display (fast paths for 8-bit sources).
    pub fn to_rgba8(&self) -> Vec<u8> {
        if let Some(c) = self.native_cpu() {
            return c.to_rgba8();
        }
        let (w, h) = (self.width as usize, self.height as usize);
        match &self.data {
            PixelData::Rgba8(d) => d.as_ref().clone(),
            PixelData::Yuv8 { planes, chroma, alpha: None }
                if matches!(self.color.transfer, assembly_color::Transfer::Bt709 | assembly_color::Transfer::Srgb) =>
            {
                // Direct display path: Y'CbCr → R'G'B' without linearisation.
                let (sx, sy) = chroma.shifts();
                let cw = w.div_ceil(1 << sx);
                let (kr, kb) = self.color.matrix.kr_kb();
                let kg = 1.0 - kr - kb;
                let (ys, yo, cs) = match self.color.range {
                    Range::Limited => (255.0 / 219.0, 16.0, 255.0 / 224.0),
                    Range::Full => (1.0, 0.0, 1.0),
                };
                let (crr, cbb) = (2.0 * (1.0 - kr) * cs, 2.0 * (1.0 - kb) * cs);
                let (cgr, cgb) = (crr * kr / kg, cbb * kb / kg);
                let mut out = vec![0u8; w * h * 4];
                out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                    let cy = y >> sy;
                    let yrow = &planes[0][y * w..y * w + w];
                    let urow = &planes[1][cy * cw..cy * cw + cw];
                    let vrow = &planes[2][cy * cw..cy * cw + cw];
                    for x in 0..w {
                        let yy = (yrow[x] as f32 - yo) * ys;
                        let u = urow[x >> sx] as f32 - 128.0;
                        let v = vrow[x >> sx] as f32 - 128.0;
                        let o = &mut row[x * 4..x * 4 + 4];
                        o[0] = (yy + crr * v).round().clamp(0.0, 255.0) as u8;
                        o[1] = (yy - cgr * v - cgb * u).round().clamp(0.0, 255.0) as u8;
                        o[2] = (yy + cbb * u).round().clamp(0.0, 255.0) as u8;
                        o[3] = 255;
                    }
                });
                out
            }
            _ => {
                let lin = self.to_linear_f32();
                let mut out = vec![0u8; w * h * 4];
                out.par_chunks_mut(w * 4).zip(lin.par_chunks(w * 4)).for_each(|(o, s)| linear_premul_to_srgb8(s, o));
                out
            }
        }
    }

    /// Luma plane (8-bit, for scopes/thumbnails analysis).
    pub fn luma8(&self) -> Vec<u8> {
        if let Some(c) = self.native_cpu() {
            return c.luma8();
        }
        match &self.data {
            PixelData::Yuv8 { planes, .. } => planes[0].as_ref().clone(),
            _ => self.to_rgba8().as_chunks::<4>().0.iter().map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) as u8).collect(),
        }
    }
}

/// Convert a row of premultiplied linear f32 RGBA into straight sRGB RGBA8.
pub fn linear_premul_to_srgb8(src: &[f32], dst: &mut [u8]) {
    for (s, o) in src.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0) {
        let a = s[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            o.copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let inv = 1.0 / a;
        o[0] = linear_to_srgb_u8(s[0] * inv);
        o[1] = linear_to_srgb_u8(s[1] * inv);
        o[2] = linear_to_srgb_u8(s[2] * inv);
        o[3] = (a * 255.0 + 0.5) as u8;
    }
}

/// Planar f32 audio.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    /// One Vec per channel, all the same length.
    pub channels: Vec<Vec<f32>>,
}

impl AudioBuffer {
    pub fn silence(sample_rate: u32, channels: usize, frames: usize) -> Self {
        Self { sample_rate, channels: vec![vec![0.0; frames]; channels] }
    }
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }
    /// Mix `other` into self with gain (channel counts are matched by wrapping/mono-spreading).
    pub fn mix_from(&mut self, other: &AudioBuffer, gains: &[f32]) {
        let n = self.frames().min(other.frames());
        for (c, dst) in self.channels.iter_mut().enumerate() {
            let src = &other.channels[if other.channels.len() == 1 { 0 } else { c % other.channels.len() }];
            let g = gains.get(c).copied().unwrap_or(1.0);
            for i in 0..n {
                dst[i] += src[i] * g;
            }
        }
    }
    /// Interleave into a single Vec (for audio output / encoders).
    pub fn interleaved(&self) -> Vec<f32> {
        let n = self.frames();
        let c = self.channels.len();
        let mut out = vec![0.0; n * c];
        for (ci, ch) in self.channels.iter().enumerate() {
            for (i, s) in ch.iter().enumerate() {
                out[i * c + ci] = *s;
            }
        }
        out
    }
    /// Peak absolute sample per channel.
    pub fn peaks(&self) -> Vec<f32> {
        self.channels.iter().map(|c| c.iter().fold(0f32, |m, s| m.max(s.abs()))).collect()
    }
}

/// Matrix used when a decoder does not signal one: BT.601 for SD, BT.709 otherwise (common practice).
pub fn default_matrix(width: u32, height: u32) -> Matrix {
    if width <= 1024 && height <= 576 { Matrix::Bt601 } else { Matrix::Bt709 }
}

/// `n`×`n` box mean of a `w`×`h` plane into `ow`×`oh` (blocks clamped at the right / bottom).
fn box_plane<T: Copy + Into<u32> + TryFrom<u32> + Send + Sync + Default>(src: &[T], w: usize, h: usize, ow: usize, oh: usize, n: usize) -> Vec<T> {
    let mut out = vec![T::default(); ow * oh];
    if w == 0 || h == 0 || src.len() < w * h {
        return out;
    }
    out.par_chunks_mut(ow).enumerate().for_each(|(oy, row)| {
        let mut acc = vec![0u32; ow];
        let mut cnt = vec![0u32; ow];
        for y in (oy * n..(oy + 1) * n).filter(|&y| y < h) {
            let line = &src[y * w..y * w + w];
            for ((a, c), chunk) in acc.iter_mut().zip(cnt.iter_mut()).zip(line.chunks(n)) {
                *a += chunk.iter().map(|&v| v.into()).sum::<u32>();
                *c += chunk.len() as u32;
            }
        }
        for ((o, a), c) in row.iter_mut().zip(&acc).zip(&cnt) {
            let c = (*c).max(1);
            *o = T::try_from((a + c / 2) / c).unwrap_or_default();
        }
    });
    out
}

/// A `w`×`h` plane of `n`-element pixels turned clockwise by `q` (1–3) quarter turns.
fn rotate_plane<T: Copy + Default + Send + Sync>(src: &[T], w: usize, h: usize, n: usize, q: u8) -> Vec<T> {
    let mut out = vec![T::default(); w * h * n];
    if w == 0 || h == 0 || src.len() < w * h * n {
        return out;
    }
    // output width: h for a quarter / three-quarter turn
    let ow = if q % 2 == 1 { h } else { w };
    // Bands of TILE output rows, walked in TILE-wide columns: a quarter turn reads the source
    // down its columns, and a tile keeps those reads in cache (row by row, a 4K plane missed the
    // cache on almost every pixel).
    const TILE: usize = 32;
    let turn_band = |(band, rows): (usize, &mut [T])| {
        let oy0 = band * TILE;
        let nrows = rows.len() / (ow * n);
        // (a half turn reads rows backwards: no tiles)
        let tw = if q % 2 == 1 { TILE } else { ow };
        for ox0 in (0..ow).step_by(tw) {
            for dy in 0..nrows {
                let oy = oy0 + dy;
                let row = &mut rows[dy * ow * n..(dy + 1) * ow * n];
                for ox in ox0..(ox0 + tw).min(ow) {
                    // the source pixel shown at (ox, oy)
                    let (x, y) = match q {
                        1 => (oy, h - 1 - ox),
                        2 => (w - 1 - ox, h - 1 - oy),
                        _ => (w - 1 - oy, ox),
                    };
                    let s = (y * w + x) * n;
                    match n {
                        1 => row[ox] = src[s],
                        4 => row[ox * 4..ox * 4 + 4].copy_from_slice(&src[s..s + 4]),
                        _ => row[ox * n..ox * n + n].copy_from_slice(&src[s..s + n]),
                    }
                }
            }
        }
    };
    // On a worker of any rayon pool (an export's render worker) the turn runs on that thread:
    // `install` from there lets the worker run its own pool's queued jobs while it waits, and
    // under a decoder cache's lock those jobs need that lock (vertical export deadlock, again).
    match turn_pool().filter(|_| rayon::current_thread_index().is_none()) {
        Some(pool) => pool.install(|| out.par_chunks_mut(ow * n * TILE).enumerate().for_each(turn_band)),
        None => out.chunks_mut(ow * n * TILE).enumerate().for_each(turn_band),
    }
    out
}

/// An `ow`×`oh` plane of `n`-element pixels, pixel (ox, oy) taken from `src` (`w`×`h`) at
/// `at(ox, oy, w, h)`, clamped to the source plane.
fn remap_plane<T: Copy + Default + Send + Sync>(
    src: &[T],
    w: usize,
    h: usize,
    ow: usize,
    oh: usize,
    n: usize,
    at: &(impl Fn(usize, usize, usize, usize) -> (usize, usize) + Sync),
) -> Vec<T> {
    let mut out = vec![T::default(); ow * oh * n];
    if w == 0 || h == 0 || ow == 0 || src.len() < w * h * n {
        return out;
    }
    out.par_chunks_mut(ow * n).enumerate().for_each(|(oy, row)| {
        for ox in 0..ow {
            let (x, y) = at(ox, oy, w, h);
            let s = (y.min(h - 1) * w + x.min(w - 1)) * n;
            row[ox * n..ox * n + n].copy_from_slice(&src[s..s + n]);
        }
    });
    out
}

/// The thread pool frame turns ([`VideoFrame::rotated`]) run on: their own, not rayon's global
/// pool. A decoder cache turns a phone clip's frames while it holds the clip's lock, and the
/// global pool's render workers wait on that same lock for the clip's other frames. Waiting on the
/// global pool there deadlocked exports of vertical phone footage (every worker blocked on the
/// lock, the lock holder waiting for a free worker). The decoders run on pools of their own for
/// the same reason. `None` (the pool could not start): turns run on the calling thread.
fn turn_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
        rayon::ThreadPoolBuilder::new().num_threads(threads).thread_name(|i| format!("frame-turn-{i}")).build().ok()
    })
    .as_ref()
}

/// The two chroma planes of a `w`×`h` picture turned by `q` quarter turns, and their new format.
fn rotate_chroma<T: Copy + Default + Send + Sync>(planes: &[Arc<Vec<T>>; 3], chroma: Chroma, w: usize, h: usize, q: u8) -> ([Vec<T>; 2], Chroma) {
    let (sx, sy) = chroma.shifts();
    let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
    if chroma == Chroma::C422 && q % 2 == 1 {
        // widen to 4:4:4 (each chroma sample covers two luma columns), then turn
        let widen = |p: &[T]| -> Vec<T> {
            let mut o = vec![T::default(); w * h];
            if p.len() >= cw * h {
                for y in 0..h {
                    for x in 0..w {
                        o[y * w + x] = p[y * cw + x / 2];
                    }
                }
            }
            o
        };
        return ([rotate_plane(&widen(&planes[1]), w, h, 1, q), rotate_plane(&widen(&planes[2]), w, h, 1, q)], Chroma::C444);
    }
    ([rotate_plane(&planes[1], cw, ch, 1, q), rotate_plane(&planes[2], cw, ch, 1, q)], chroma)
}

#[cfg(test)]
mod tests {

    #[test]
    fn deinterlace_keeps_the_first_field_and_interpolates_the_other() {
        // 1×4 luma: the upper field (rows 0, 2) is 100, the lower field (rows 1, 3) is 200 (combing)
        let f = VideoFrame {
            width: 1,
            height: 4,
            data: PixelData::Rgba8(Arc::new([100u8, 100, 100, 255, 200, 200, 200, 255].repeat(2))),
            ..VideoFrame::rgba8(1, 4, vec![0; 16])
        };
        let row = |f: &VideoFrame, y: usize| match &f.data {
            PixelData::Rgba8(d) => d[y * 4],
            _ => 0,
        };
        let up = f.deinterlaced(true);
        assert_eq!((0..4).map(|y| row(&up, y)).collect::<Vec<_>>(), vec![100, 100, 100, 100]);
        let low = f.deinterlaced(false);
        assert_eq!((0..4).map(|y| row(&low, y)).collect::<Vec<_>>(), vec![200, 200, 200, 200]);
        // planar 4:2:0 with odd sizes and a short plane never panics
        let y = VideoFrame {
            width: 3,
            height: 3,
            data: PixelData::Yuv8 { planes: [Arc::new(vec![0; 9]), Arc::new(vec![0; 4]), Arc::new(vec![0; 1])], chroma: Chroma::C420, alpha: None },
            ..VideoFrame::rgba8(1, 1, vec![0; 4])
        };
        let _ = y.deinterlaced(true);
    }

    #[test]
    fn tiled_turns_match_the_pixel_mapping_across_tile_edges() {
        // larger than a tile in both directions, sizes not multiples of it
        let (w, h) = (70usize, 45usize);
        let src: Vec<u16> = (0..w * h).map(|i| (i * 7 % 1021) as u16).collect();
        for q in 1..4u8 {
            let out = rotate_plane(&src, w, h, 1, q);
            let ow = if q % 2 == 1 { h } else { w };
            for (i, &v) in out.iter().enumerate() {
                let (ox, oy) = (i % ow, i / ow);
                let (x, y) = match q {
                    1 => (oy, h - 1 - ox),
                    2 => (w - 1 - ox, h - 1 - oy),
                    _ => (w - 1 - oy, ox),
                };
                assert_eq!(v, src[y * w + x], "q {q} at ({ox}, {oy})");
            }
        }
        let rgba: Vec<u8> = (0..w * h * 4).map(|i| i as u8).collect();
        let out = rotate_plane(&rgba, w, h, 4, 1);
        assert_eq!(out[..4], rgba[(h - 1) * w * 4..(h - 1) * w * 4 + 4]);
    }

    #[test]
    fn rotation_turns_every_plane_clockwise() {
        // 4x2 RGBA8 with distinct pixels 0..8
        let px: Vec<u8> = (0..8u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let f = VideoFrame { par: (4, 3), ..VideoFrame::rgba8(4, 2, px) };
        let r = f.rotated(1);
        assert_eq!((r.width, r.height, r.par), (2, 4, (3, 4)));
        let red: Vec<u8> = r.to_rgba8().chunks(4).map(|p| p[0]).collect();
        // source rows [0 1 2 3] / [4 5 6 7] turned clockwise: the bottom row becomes the left column
        assert_eq!(red, [4, 0, 5, 1, 6, 2, 7, 3]);
        let red180: Vec<u8> = f.rotated(2).to_rgba8().chunks(4).map(|p| p[0]).collect();
        assert_eq!(red180, [7, 6, 5, 4, 3, 2, 1, 0]);
        let red270: Vec<u8> = f.rotated(3).to_rgba8().chunks(4).map(|p| p[0]).collect();
        assert_eq!(red270, [3, 7, 2, 6, 1, 5, 0, 4]);
        assert_eq!(f.rotated(4).width, 4);

        // 4:2:0 4x2: chroma 2x1 -> 1x2; 4:2:2 4x2: chroma 2x2 -> widened 4:4:4 2x4
        let yuv = |chroma: Chroma, c: Vec<u8>| VideoFrame {
            width: 4,
            height: 2,
            data: PixelData::Yuv8 { planes: [Arc::new((0..8).collect()), Arc::new(c.clone()), Arc::new(c)], chroma, alpha: None },
            color: ColorInfo::REC709,
            par: (1, 1),
            pts: Tick::ZERO,
        };
        let r = yuv(Chroma::C420, vec![10, 20]).rotated(1);
        let PixelData::Yuv8 { planes, chroma, .. } = &r.data else { panic!() };
        assert_eq!((*chroma, &planes[0][..], &planes[1][..]), (Chroma::C420, &[4, 0, 5, 1, 6, 2, 7, 3][..], &[10, 20][..]));
        let r = yuv(Chroma::C422, vec![10, 20, 30, 40]).rotated(1);
        let PixelData::Yuv8 { planes, chroma, .. } = &r.data else { panic!() };
        assert_eq!((*chroma, &planes[1][..]), (Chroma::C444, &[30, 10, 30, 10, 40, 20, 40, 20][..]));
    }

    #[test]
    fn mirror_and_crop_every_plane() {
        // 4x2 RGBA8 with distinct pixels 0..8: rows [0 1 2 3] / [4 5 6 7]
        let px: Vec<u8> = (0..8u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let f = VideoFrame::rgba8(4, 2, px);
        let red = |f: &VideoFrame| f.to_rgba8().chunks(4).map(|p| p[0]).collect::<Vec<u8>>();
        assert_eq!(red(&f.mirrored(false)), [3, 2, 1, 0, 7, 6, 5, 4]);
        assert_eq!(red(&f.mirrored(true)), [4, 5, 6, 7, 0, 1, 2, 3]);
        let c = f.cropped(1, 1, 2, 1);
        assert_eq!((c.width, c.height, red(&c)), (2, 1, vec![5, 6]));
        // out-of-range crops are clamped, never empty
        let c = f.cropped(9, 9, 0, 0);
        assert_eq!((c.width, c.height, red(&c)), (1, 1, vec![7]));
        // 4:2:0 4x4 + alpha: chroma 2x2 [10 20 / 30 40], cropped to the bottom-right 2x2
        let f = VideoFrame {
            width: 4,
            height: 4,
            data: PixelData::Yuv16 {
                planes: [Arc::new((0..16).collect()), Arc::new(vec![10, 20, 30, 40]), Arc::new(vec![10, 20, 30, 40])],
                chroma: Chroma::C420,
                bits: 10,
                alpha: Some(Arc::new((100..116).collect())),
            },
            color: ColorInfo::REC709,
            par: (1, 1),
            pts: Tick::ZERO,
        };
        let c = f.cropped(2, 2, 2, 2);
        let PixelData::Yuv16 { planes, alpha, bits, .. } = &c.data else { panic!() };
        assert_eq!((&planes[0][..], &planes[1][..], &alpha.as_ref().unwrap()[..], *bits), (&[10, 11, 14, 15][..], &[40][..], &[110, 111, 114, 115][..], 10));
        let m = f.mirrored(false);
        let PixelData::Yuv16 { planes, .. } = &m.data else { panic!() };
        assert_eq!((&planes[0][..4], &planes[1][..]), (&[3, 2, 1, 0][..], &[20, 10, 40, 30][..]));
    }

    #[test]
    fn box_decimation_averages_blocks_per_plane() {
        // 6x4 4:2:0: luma ramp, chroma 3x2
        let y: Vec<u8> = (0..24).map(|i| (i * 10) as u8).collect();
        let u = vec![10, 20, 30, 40, 50, 60];
        let v = vec![200; 6];
        let f = VideoFrame {
            width: 6,
            height: 4,
            data: PixelData::Yuv8 { planes: [Arc::new(y), Arc::new(u), Arc::new(v)], chroma: Chroma::C420, alpha: None },
            color: ColorInfo::REC709,
            par: (1, 1),
            pts: Tick::ZERO,
        };
        let d = f.box_decimated(2).expect("yuv");
        assert_eq!((d.width, d.height), (3, 2));
        let PixelData::Yuv8 { planes, .. } = &d.data else { panic!() };
        // luma block (0,0): 0, 10, 60, 70 -> 35
        assert_eq!(planes[0][0], 35);
        assert_eq!(planes[0].len(), 6);
        // chroma 3x2 -> 2x1: blocks {10,20,40,50} = 30 and the clamped edge block {30,60} = 45
        assert_eq!(&planes[1][..], &[30, 45]);
        assert_eq!(&planes[2][..], &[200, 200]);
        assert!(f.box_decimated(1).is_none());
        assert!(VideoFrame::rgba8(2, 2, vec![0; 16]).box_decimated(2).is_none());
    }
    use super::*;

    #[test]
    fn rgba8_roundtrip_through_linear() {
        let px: Vec<u8> = (0..=255u8).flat_map(|v| [v, 255 - v, v / 2, 255]).collect();
        let f = VideoFrame::rgba8(256, 1, px.clone());
        let lin = f.to_linear_f32();
        let back = VideoFrame::rgba_f32(256, 1, lin).to_rgba8();
        assert_eq!(back, px);
    }

    #[test]
    fn yuv_grey_is_grey() {
        let (w, h) = (4, 2);
        let y = Arc::new(vec![126u8; w * h]);
        let u = Arc::new(vec![128u8; 2]);
        let v = Arc::new(vec![128u8; 2]);
        let f = VideoFrame {
            width: 4,
            height: 2,
            data: PixelData::Yuv8 { planes: [y, u, v], chroma: Chroma::C420, alpha: None },
            color: ColorInfo::REC709,
            par: (1, 1),
            pts: Tick::ZERO,
        };
        let rgb = f.to_rgba8();
        assert_eq!(&rgb[0..4], &[128, 128, 128, 255]);
        // slow path agrees within 1
        let slow = VideoFrame::rgba_f32(4, 2, f.to_linear_f32()).to_rgba8();
        assert!((slow[0] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn audio_mix() {
        let mut a = AudioBuffer::silence(48000, 2, 4);
        let b = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.5; 4]] };
        a.mix_from(&b, &[1.0, 0.5]);
        assert_eq!(a.channels[1][0], 0.25);
        assert_eq!(a.interleaved()[..2], [0.5, 0.25]);
    }
}
