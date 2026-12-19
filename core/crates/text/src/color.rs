//! Colour glyphs (emoji): which characters use the bundled colour emoji font, and painting
//! COLRv0 / COLRv1 glyphs into premultiplied RGBA.
//!
//! The bundled face is Noto Color Emoji's vector COLRv1 build (`fonts::EMOJI`, OFL 1.1, native
//! builds only). Emoji sequences (ZWJ families, skin tones, flags, keycaps, VS16) are kept in the
//! emoji face as one shaping item ([`emoji_faces`]), so the font's GSUB ligatures turn each into
//! one glyph. Painting walks the glyph's paint graph (skrifa's [`ColorPainter`]) with our own
//! rasteriser: clip paths are glyph outlines filled into coverage masks, fills are solid colours
//! or linear / radial / sweep gradients (pad / repeat / reflect), layers composite with the
//! Porter-Duff and separable blend modes (HSL modes fall back to normal). Colour is worked in
//! premultiplied sRGB, like browsers, and converted to premultiplied linear light at the end.
//!
//! Not supported: sbix / CBDT bitmap emoji fonts (Apple Color Emoji, the CBDT Noto build) —
//! the bundled vector font covers emoji on every platform instead.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use assembly_color::srgb_to_linear;
use skrifa::color::{Brush, ColorPainter, ColorStop, CompositeMode, Extend, Transform};
use skrifa::instance::{LocationRef, Size};
use skrifa::raw::types::BoundingBox;
use skrifa::{GlyphId, MetadataProvider};

use crate::fonts::{self, FaceId};
use crate::layout::Glyph;
use crate::raster::{Mask, Path, Xform, apply, compose, fill, xform_scale};
use crate::render::{Cmd, outline};

/// Characters that continue an emoji sequence: ZWJ, variation selectors, keycap, skin-tone
/// modifiers and tag characters (subdivision flags).
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}' | '\u{20E3}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}')
}

/// Characters shown as emoji even without VS16 (Emoji_Presentation=Yes, plus the
/// supplementary emoji blocks and regional indicators).
fn emoji_by_default(c: char) -> bool {
    matches!(c,
        '\u{1F000}'..='\u{1FAFF}'
        | '\u{231A}'..='\u{231B}' | '\u{23E9}'..='\u{23EC}' | '\u{23F0}' | '\u{23F3}' | '\u{25FD}'..='\u{25FE}'
        | '\u{2614}'..='\u{2615}' | '\u{2648}'..='\u{2653}' | '\u{267F}' | '\u{2693}' | '\u{26A1}'
        | '\u{26AA}'..='\u{26AB}' | '\u{26BD}'..='\u{26BE}' | '\u{26C4}'..='\u{26C5}' | '\u{26CE}' | '\u{26D4}'
        | '\u{26EA}' | '\u{26F2}'..='\u{26F3}' | '\u{26F5}' | '\u{26FA}' | '\u{26FD}' | '\u{2705}'
        | '\u{270A}'..='\u{270B}' | '\u{2728}' | '\u{274C}' | '\u{274E}' | '\u{2753}'..='\u{2755}' | '\u{2757}'
        | '\u{2795}'..='\u{2797}' | '\u{27B0}' | '\u{27BF}' | '\u{2B1B}'..='\u{2B1C}' | '\u{2B50}' | '\u{2B55}')
}

/// Per-character faces with emoji sequences moved to the colour emoji face: a character shown as
/// emoji by default or followed by VS16 (U+FE0F) uses it when it covers the character, the
/// characters that continue a sequence follow the character before them, and VS15 (U+FE0E) keeps
/// text presentation. Everything else keeps the face it was given.
pub fn emoji_faces(chars: &[char], faces: &[FaceId]) -> Vec<FaceId> {
    let mut out = faces.to_vec();
    let Some(ef) = fonts::emoji_face() else { return out };
    let ef_face = fonts::face(ef);
    for i in 0..chars.len().min(out.len()) {
        let c = chars[i];
        let prev_emoji = i > 0 && out[i - 1] == ef;
        if is_joiner(c) && prev_emoji {
            out[i] = ef;
            continue;
        }
        let next = chars.get(i + 1).copied();
        if next == Some('\u{FE0E}') {
            continue;
        }
        let after_zwj = prev_emoji && chars[i - 1] == '\u{200D}';
        if (after_zwj || next == Some('\u{FE0F}') || emoji_by_default(c)) && ef_face.has_char(c) {
            out[i] = ef;
        }
    }
    out
}

/// Whether glyph `gid` of `face` is a colour (COLR) glyph.
pub fn is_color_glyph(face: FaceId, gid: u32) -> bool {
    let f = fonts::face(face);
    if !f.has_colr() {
        return false;
    }
    f.font().is_some_and(|font| font.color_glyphs().get(GlyphId::new(gid)).is_some())
}

/// A rasterised colour glyph: premultiplied linear-light RGBA (`px`, 4 floats per pixel) and its
/// alpha as a coverage mask, with the top-left at `(left, top)` from the pen's whole-pixel position.
#[derive(Debug)]
pub struct ColorGlyphMask {
    pub px: Vec<f32>,
    pub alpha: Mask,
    pub left: i32,
    pub top: i32,
}

type CKey = (FaceId, u32, u32, u8);

/// Paint colour glyph `g` at pixel size `px`, horizontal phase `frac` (quantised to ¼); cached.
/// None when the glyph is not a colour glyph or paints nothing.
pub fn color_glyph(g: &Glyph, px: f32, frac: f32) -> Option<Arc<ColorGlyphMask>> {
    static C: OnceLock<Mutex<HashMap<CKey, Option<Arc<ColorGlyphMask>>>>> = OnceLock::new();
    let c = C.get_or_init(Default::default);
    let size_q = (px * 8.0).round().max(1.0) as u32;
    let frac_q = ((frac.rem_euclid(1.0) * 4.0).round() as u8) % 4;
    let key = (g.face, g.id, size_q, frac_q);
    if let Some(v) = c.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return v.clone();
    }
    let v = paint_glyph(g.face, g.id, size_q as f32 / 8.0, frac_q as f32 / 4.0).map(Arc::new);
    let mut m = c.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 4096 {
        m.clear();
    }
    m.insert(key, v.clone());
    v
}

fn paint_glyph(face: FaceId, gid: u32, px: f32, fq: f32) -> Option<ColorGlyphMask> {
    let f = fonts::face(face);
    let font = f.font()?;
    let cg = font.color_glyphs().get(GlyphId::new(gid))?;
    let upem = f.units_per_em();
    let k = px / upem;
    // ink box in pixels (y down): the COLRv1 clip box, else the em box with room for overhangs
    let (x0, y0, x1, y1) = match cg.bounding_box(LocationRef::default(), Size::new(px)) {
        Some(b) => (b.x_min, -b.y_max, b.x_max, -b.y_min),
        None => {
            let adv = font.glyph_metrics(Size::new(px), LocationRef::default()).advance_width(GlyphId::new(gid)).unwrap_or(px);
            (-0.1 * px, -1.1 * px, adv + 0.1 * px, 0.4 * px)
        }
    };
    let left = (x0 + fq).floor() as i32 - 1;
    let top = y0.floor() as i32 - 1;
    let w = ((x1 + fq).ceil() as i32 + 1 - left).clamp(1, 4096) as usize;
    let h = (y1.ceil() as i32 + 1 - top).clamp(1, 4096) as usize;
    let palette: Vec<[f32; 4]> = font
        .color_palettes()
        .get(0)
        .map(|p| p.colors().iter().map(|c| [c.red as f32 / 255.0, c.green as f32 / 255.0, c.blue as f32 / 255.0, c.alpha as f32 / 255.0]).collect())
        .unwrap_or_default();
    // font units (y up) → mask pixels (y down)
    let base: Xform = [k, 0.0, 0.0, -k, fq - left as f32, -(top as f32)];
    let mut p = Painter { face, w, h, xf: vec![base], clips: Vec::new(), layers: vec![(vec![0.0; w * h * 4], CompositeMode::SrcOver)], palette };
    cg.paint(LocationRef::default(), &mut p).ok()?;
    let (mut px_buf, _) = p.layers.swap_remove(0);
    let mut alpha = Mask::new(w, h);
    let mut any = false;
    for (j, q) in px_buf.chunks_mut(4).enumerate() {
        let a = q[3].clamp(0.0, 1.0);
        alpha.a[j] = a;
        if a <= 0.0 {
            q.fill(0.0);
            continue;
        }
        any = true;
        for c in &mut q[..3] {
            *c = srgb_to_linear((*c / a).clamp(0.0, 1.0)) * a;
        }
        q[3] = a;
    }
    any.then_some(ColorGlyphMask { px: px_buf, alpha, left, top })
}

struct Painter {
    face: FaceId,
    w: usize,
    h: usize,
    /// Transform stack (font units → mask pixels); never empty.
    xf: Vec<Xform>,
    /// Clip coverage stack (each already intersected with the one below).
    clips: Vec<Vec<f32>>,
    /// Layers of premultiplied sRGB RGBA with the mode they merge down with; never empty.
    layers: Vec<(Vec<f32>, CompositeMode)>,
    /// CPAL palette 0, straight sRGB RGBA.
    palette: Vec<[f32; 4]>,
}

fn to_xform(t: &Transform) -> Xform {
    [t.xx, t.yx, t.xy, t.yy, t.dx, t.dy]
}

fn invert(m: &Xform) -> Option<Xform> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-12 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

impl Painter {
    fn cur(&self) -> Xform {
        self.xf.last().copied().unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }

    fn push_clip_path(&mut self, p: &Path) {
        let mut m = fill(p, self.w, self.h, 0.0, 0.0).a;
        if let Some(top) = self.clips.last() {
            for (a, b) in m.iter_mut().zip(top) {
                *a *= b;
            }
        }
        self.clips.push(m);
    }

    /// Premultiplied colour of palette entry `idx` times `alpha` (0xFFFF = foreground: black).
    fn color(&self, idx: u16, alpha: f32) -> [f32; 4] {
        let c = self.palette.get(idx as usize).copied().unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let a = (c[3] * alpha).clamp(0.0, 1.0);
        [c[0] * a, c[1] * a, c[2] * a, a]
    }

    fn stops(&self, s: &[ColorStop]) -> Vec<(f32, [f32; 4])> {
        s.iter().map(|s| (s.offset, self.color(s.palette_index, s.alpha))).collect()
    }
}

fn extend(t: f32, e: Extend) -> f32 {
    match e {
        Extend::Repeat => t - t.floor(),
        Extend::Reflect => {
            let m = t.rem_euclid(2.0);
            if m > 1.0 { 2.0 - m } else { m }
        }
        _ => t.clamp(0.0, 1.0),
    }
}

fn sample(stops: &[(f32, [f32; 4])], t: f32) -> [f32; 4] {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else { return [0.0; 4] };
    if t <= first.0 {
        return first.1;
    }
    if t >= last.0 {
        return last.1;
    }
    for w in stops.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= b.0 {
            let f = if b.0 > a.0 { (t - a.0) / (b.0 - a.0) } else { 1.0 };
            return std::array::from_fn(|k| a.1[k] + (b.1[k] - a.1[k]) * f);
        }
    }
    last.1
}

/// The colour of `brush` at point (x, y) in brush space.
fn eval(stops: &[(f32, [f32; 4])], brush: &Brush<'_>, x: f32, y: f32) -> [f32; 4] {
    match brush {
        Brush::Solid { .. } => stops.first().map_or([0.0; 4], |s| s.1),
        Brush::LinearGradient { p0, p1, extend: e, .. } => {
            let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 { ((x - p0.x) * dx + (y - p0.y) * dy) / l2 } else { 0.0 };
            sample(stops, extend(t, *e))
        }
        Brush::RadialGradient { c0, r0, c1, r1, extend: e, .. } => {
            // two-point conical: the largest t with |p - c(t)| = r(t) and r(t) >= 0
            let (cdx, cdy, dr) = (c1.x - c0.x, c1.y - c0.y, r1 - r0);
            let (px, py) = (x - c0.x, y - c0.y);
            let a = cdx * cdx + cdy * cdy - dr * dr;
            let b = px * cdx + py * cdy + r0 * dr;
            let c = px * px + py * py - r0 * r0;
            let ok = |t: f32| r0 + t * dr >= 0.0;
            let t = if a.abs() < 1e-6 {
                if b.abs() < 1e-9 {
                    return [0.0; 4];
                }
                let t = c / (2.0 * b);
                if !ok(t) {
                    return [0.0; 4];
                }
                t
            } else {
                let disc = b * b - a * c;
                if disc < 0.0 {
                    return [0.0; 4];
                }
                let s = disc.sqrt();
                let (t1, t2) = ((b + s) / a, (b - s) / a);
                let (hi, lo) = if t1 > t2 { (t1, t2) } else { (t2, t1) };
                if ok(hi) {
                    hi
                } else if ok(lo) {
                    lo
                } else {
                    return [0.0; 4];
                }
            };
            sample(stops, extend(t, *e))
        }
        Brush::SweepGradient { c0, start_angle, end_angle, extend: e, .. } => {
            // skrifa hands clockwise angles: a design-grid (counter-clockwise) angle θ reads at 360 - θ
            let ccw = (y - c0.y).atan2(x - c0.x).to_degrees().rem_euclid(360.0);
            let ang = (360.0 - ccw).rem_euclid(360.0);
            let span = end_angle - start_angle;
            let t = if span.abs() > 1e-6 {
                (ang - start_angle) / span
            } else if ang < *start_angle {
                0.0
            } else {
                1.0
            };
            sample(stops, extend(t, *e))
        }
    }
}

/// `src` composited onto `dst` (both premultiplied) with `mode`.
fn composite(s: [f32; 4], d: [f32; 4], mode: CompositeMode) -> [f32; 4] {
    use CompositeMode as M;
    let (sa, da) = (s[3], d[3]);
    let pd = |fs: f32, fd: f32| -> [f32; 4] { std::array::from_fn(|k| s[k] * fs + d[k] * fd) };
    let blend = |f: fn(f32, f32) -> f32| -> [f32; 4] {
        let mut o = [0.0; 4];
        for k in 0..3 {
            let cs = if sa > 0.0 { s[k] / sa } else { 0.0 };
            let cb = if da > 0.0 { d[k] / da } else { 0.0 };
            o[k] = (1.0 - da) * s[k] + (1.0 - sa) * d[k] + sa * da * f(cs, cb);
        }
        o[3] = sa + da - sa * da;
        o
    };
    fn hard_light(cs: f32, cb: f32) -> f32 {
        if cs <= 0.5 {
            cb * 2.0 * cs
        } else {
            let s = 2.0 * cs - 1.0;
            cb + s - cb * s
        }
    }
    match mode {
        M::Clear => [0.0; 4],
        M::Src => s,
        M::Dest => d,
        M::DestOver => pd(1.0 - da, 1.0),
        M::SrcIn => pd(da, 0.0),
        M::DestIn => pd(0.0, sa),
        M::SrcOut => pd(1.0 - da, 0.0),
        M::DestOut => pd(0.0, 1.0 - sa),
        M::SrcAtop => pd(da, 1.0 - sa),
        M::DestAtop => pd(1.0 - da, sa),
        M::Xor => pd(1.0 - da, 1.0 - sa),
        M::Plus => std::array::from_fn(|k| (s[k] + d[k]).min(1.0)),
        M::Screen => blend(|cs, cb| cs + cb - cs * cb),
        M::Overlay => blend(|cs, cb| hard_light(cb, cs)),
        M::Darken => blend(f32::min),
        M::Lighten => blend(f32::max),
        M::ColorDodge => blend(|cs, cb| {
            if cb <= 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }),
        M::ColorBurn => blend(|cs, cb| {
            if cb >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }),
        M::HardLight => blend(hard_light),
        M::SoftLight => blend(|cs, cb| {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let dd = if cb <= 0.25 { ((16.0 * cb - 12.0) * cb + 4.0) * cb } else { cb.sqrt() };
                cb + (2.0 * cs - 1.0) * (dd - cb)
            }
        }),
        M::Difference => blend(|cs, cb| (cs - cb).abs()),
        M::Exclusion => blend(|cs, cb| cs + cb - 2.0 * cs * cb),
        M::Multiply => blend(|cs, cb| cs * cb),
        // SrcOver, the HSL modes (approximated) and unknown values
        _ => pd(1.0, 1.0 - sa),
    }
}

impl ColorPainter for Painter {
    fn push_transform(&mut self, t: Transform) {
        let m = compose(&self.cur(), &to_xform(&t));
        self.xf.push(m);
    }
    fn pop_transform(&mut self) {
        if self.xf.len() > 1 {
            self.xf.pop();
        }
    }
    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        let m = self.cur();
        let mut p = Path::new();
        p.detail = xform_scale(&m).max(0.05);
        if let Some(cmds) = outline(self.face, glyph_id.to_u32()) {
            let pt = |x: f32, y: f32| apply(&m, x, y);
            for c in cmds.iter() {
                match *c {
                    Cmd::M(x, y) => {
                        let (a, b) = pt(x, y);
                        p.move_to(a, b)
                    }
                    Cmd::L(x, y) => {
                        let (a, b) = pt(x, y);
                        p.line_to(a, b)
                    }
                    Cmd::Q(cx, cy, x, y) => {
                        let (c0, c1) = pt(cx, cy);
                        let (a, b) = pt(x, y);
                        p.quad_to(c0, c1, a, b)
                    }
                    Cmd::C(c0x, c0y, c1x, c1y, x, y) => {
                        let (p0, p1) = pt(c0x, c0y);
                        let (q0, q1) = pt(c1x, c1y);
                        let (a, b) = pt(x, y);
                        p.cubic_to(p0, p1, q0, q1, a, b)
                    }
                    Cmd::Z => p.close(),
                }
            }
            p.close();
        }
        self.push_clip_path(&p);
    }
    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        let m = self.cur();
        let pts = [(b.x_min, b.y_min), (b.x_max, b.y_min), (b.x_max, b.y_max), (b.x_min, b.y_max)].map(|(x, y)| apply(&m, x, y));
        self.push_clip_path(&Path::polygon(&pts));
    }
    fn pop_clip(&mut self) {
        self.clips.pop();
    }
    fn fill(&mut self, brush: Brush<'_>) {
        let stops = match &brush {
            Brush::Solid { palette_index, alpha } => vec![(0.0, self.color(*palette_index, *alpha))],
            Brush::LinearGradient { color_stops, .. } | Brush::RadialGradient { color_stops, .. } | Brush::SweepGradient { color_stops, .. } => {
                self.stops(color_stops)
            }
        };
        let Some(inv) = invert(&self.cur()) else { return };
        let (w, h) = (self.w, self.h);
        let clip = self.clips.last();
        let Some((layer, _)) = self.layers.last_mut() else { return };
        for y in 0..h {
            for x in 0..w {
                let j = y * w + x;
                let cov = clip.map_or(1.0, |c| c[j]);
                if cov <= 0.0 {
                    continue;
                }
                let (bx, by) = apply(&inv, x as f32 + 0.5, y as f32 + 0.5);
                let c = eval(&stops, &brush, bx, by);
                let sa = c[3] * cov;
                if sa <= 0.0 {
                    continue;
                }
                let d = &mut layer[j * 4..j * 4 + 4];
                for k in 0..4 {
                    d[k] = c[k] * cov + d[k] * (1.0 - sa);
                }
            }
        }
    }
    fn push_layer(&mut self, mode: CompositeMode) {
        self.layers.push((vec![0.0; self.w * self.h * 4], mode));
    }
    fn pop_layer_with_mode(&mut self, mode: CompositeMode) {
        if self.layers.len() < 2 {
            return;
        }
        let Some((src, _)) = self.layers.pop() else { return };
        let Some((dst, _)) = self.layers.last_mut() else { return };
        for (s, d) in src.chunks(4).zip(dst.chunks_mut(4)) {
            let o = composite([s[0], s[1], s[2], s[3]], [d[0], d[1], d[2], d[3]], mode);
            d.copy_from_slice(&o);
        }
    }
}

/// Composite colour glyph `cg` (premultiplied linear RGBA) over `out` (`w`×`h` premultiplied RGBA)
/// at `(x, y)`.
pub fn blit(cg: &ColorGlyphMask, out: &mut [f32], w: usize, h: usize, x: i32, y: i32) {
    let (gw, gh) = (cg.alpha.w, cg.alpha.h);
    for gy in 0..gh {
        let ty = y + gy as i32;
        if ty < 0 || ty >= h as i32 {
            continue;
        }
        for gx in 0..gw {
            let tx = x + gx as i32;
            if tx < 0 || tx >= w as i32 {
                continue;
            }
            let s = &cg.px[(gy * gw + gx) * 4..(gy * gw + gx) * 4 + 4];
            if s[3] <= 0.0 {
                continue;
            }
            let i = (ty as usize * w + tx as usize) * 4;
            let Some(d) = out.get_mut(i..i + 4) else { continue };
            for k in 0..4 {
                d[k] = s[k] + d[k] * (1.0 - s[3]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{ParagraphStyle, TextStyle, layout};
    use crate::render::{at, draw_color, draw_run, draw_run_mono, has_color};

    fn st() -> TextStyle {
        TextStyle { size: 64.0, ..Default::default() }
    }

    fn color_glyphs(text: &str) -> usize {
        let l = layout(text, &st(), &ParagraphStyle::default());
        l.glyphs.iter().filter(|g| is_color_glyph(g.face, g.id)).count()
    }

    /// Count of clearly coloured pixels (saturated, opaque) in a premultiplied RGBA buffer.
    fn colourful(px: &[f32]) -> usize {
        px.chunks(4)
            .filter(|p| {
                p[3] > 0.9 && {
                    let (mx, mn) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
                    mx - mn > 0.2
                }
            })
            .count()
    }

    #[test]
    fn sequences_shape_to_one_colour_glyph_each() {
        if fonts::emoji_face().is_none() {
            return; // web build: no bundled emoji font
        }
        assert_eq!(color_glyphs("\u{1F600}"), 1, "grinning face");
        assert_eq!(color_glyphs("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"), 1, "ZWJ family");
        assert_eq!(color_glyphs("\u{1F44D}\u{1F3FD}"), 1, "thumbs up, medium skin tone");
        assert_eq!(color_glyphs("\u{1F1EF}\u{1F1F5}"), 1, "flag of Japan");
        assert_eq!(color_glyphs("\u{2764}\u{FE0F}"), 1, "red heart with VS16");
        assert_eq!(color_glyphs("1\u{FE0F}\u{20E3}"), 1, "keycap one");
        assert_eq!(color_glyphs("Hi \u{1F600} you \u{1F44D}\u{1F3FD}"), 2);
        // text stays text; VS15 asks for text presentation
        assert_eq!(color_glyphs("Hello 1 # *"), 0);
        assert_eq!(color_glyphs("\u{2764}\u{FE0E}"), 0);
        // no tofu: every glyph is a real glyph
        let l = layout("a \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{1F1EF}\u{1F1F5} b", &st(), &ParagraphStyle::default());
        assert!(l.glyphs.iter().all(|g| g.id != 0), "no .notdef");
    }

    #[test]
    fn emoji_paint_in_colour_and_text_stays_mono() {
        if fonts::emoji_face().is_none() {
            return;
        }
        for text in ["\u{1F600}", "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", "\u{1F44D}\u{1F3FD}", "\u{1F1EF}\u{1F1F5}"] {
            let l = layout(text, &st(), &ParagraphStyle::default());
            assert!(has_color(&l));
            let (w, h) = (160, 120);
            let mut rgba = vec![0.0f32; w * h * 4];
            assert!(draw_color(&l, &at(20.0, 90.0), &mut rgba, w, h, (0, 0), None), "{text:?}");
            let n = rgba.chunks(4).filter(|p| p[3] > 0.9).count();
            assert!(n > 1500, "{text:?}: {n} opaque pixels");
            // in colour, not one flat colour (Noto's family sign is grey and black, the rest are saturated)
            let grey = text.contains('\u{200D}');
            assert!(grey || colourful(&rgba) > 300, "{text:?}: {} coloured pixels", colourful(&rgba));
            let lum: Vec<f32> = rgba.chunks(4).filter(|p| p[3] > 0.9).map(|p| p[0] + p[1] + p[2]).collect();
            let (lo, hi) = lum.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            assert!(hi - lo > 0.5, "{text:?}: shaded, not a flat silhouette");
            // the mono pass leaves emoji out; the plain coverage pass keeps their silhouette
            let mut mono = Mask::new(w, h);
            draw_run_mono(&l, &at(20.0, 90.0), &mut mono, (0, 0), None);
            assert!(mono.a.iter().all(|a| *a == 0.0), "{text:?}");
            let mut cover = Mask::new(w, h);
            draw_run(&l, &at(20.0, 90.0), &mut cover, (0, 0), None);
            assert!(cover.a.iter().filter(|a| **a > 0.9).count() > n / 2, "{text:?}");
        }
        let l = layout("Hello", &st(), &ParagraphStyle::default());
        assert!(!has_color(&l));
    }

    #[test]
    fn grinning_face_is_yellow() {
        let Some(ef) = fonts::emoji_face() else { return };
        let gid = fonts::face(ef).glyph('\u{1F600}').unwrap_or(0);
        let g = Glyph { face: ef, id: gid, x: 0.0, y: 0.0, size: 96.0, cluster: 0, synth_bold: false, synth_italic: false, run: 0 };
        let cg = color_glyph(&g, 96.0, 0.0).expect("painted");
        let (w, h) = (cg.alpha.w, cg.alpha.h);
        // the middle of the face (between the eyes and the mouth): yellow-orange in linear light
        let c = &cg.px[((h / 2 - h / 10) * w + w / 2) * 4..][..4];
        assert!(c[3] > 0.99 && c[0] > 0.5 && c[1] > 0.2 && c[2] < 0.1, "{c:?}");
    }

    #[test]
    fn composite_modes() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let half_blue = [0.0, 0.0, 0.5, 0.5];
        assert_eq!(composite(half_blue, red, CompositeMode::SrcOver), [0.5, 0.0, 0.5, 1.0]);
        assert_eq!(composite(half_blue, red, CompositeMode::DestIn), [0.5, 0.0, 0.0, 0.5]);
        assert_eq!(composite(red, [0.5, 0.5, 0.5, 1.0], CompositeMode::Multiply), [0.5, 0.0, 0.0, 1.0]);
        assert_eq!(extend(1.25, Extend::Reflect), 0.75);
        assert_eq!(extend(-0.25, Extend::Repeat), 0.75);
        assert_eq!(extend(3.0, Extend::Pad), 1.0);
    }
}
