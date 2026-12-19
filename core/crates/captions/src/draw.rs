//! Per-word caption drawing (spec 097 items 5 and 14).
//!
//! [`render`] lays a caption out with its look and draws every word with its resolved look at
//! caption-relative time `t` ([`CaptionStyle::word_look`]: state, key word, own overrides, then the
//! animation pose from [`crate::motion`]). Pure function of (caption, look, t).
//!
//! Drawing order, back to front: line/block/word boxes of the track look, word boxes (`bg`) of word
//! looks, shadow, glow, outline, text fills, colour emoji. Text coverage is drawn without colour
//! glyphs (`draw_run_mono`); emoji go to their own RGBA buffer (`draw_color`), feed the outline and
//! shadow, and are composited last, so no fill, gradient or highlight ever tints them.
//!
//! Fit (item 14): the page is laid out at the look's size; if a line is still wider than the visible
//! width (a long word) or the block taller than the visible height, the size shrinks until it fits
//! (sized once per caption from its static look, so it never jumps while words light up). The
//! visible area is the frame minus `reserve`, intersected with the platform safe zone when the look
//! sets `platform`. Characters a font lacks fall back per character (`assembly_text` fallback), so
//! accents and punctuation never draw as boxes.

use std::ops::Range;

use assembly_project::{
    Caption, CaptionAlign, CaptionAnchor, CaptionBoxMode, CaptionCase, CaptionGlow, CaptionGradient, CaptionStyle, CaptionWordStyle, Markup, WordState,
};
use assembly_text::raster::{Path, Xform, compose, fill_into};
use assembly_text::{Layout, Mask, ParagraphStyle, StyleRun, TextStyle, layout_rich, render as tr};
use assembly_time::Tick;

use crate::burn::{Overlay, dilate, lin, vtt_overrides};
use crate::motion::{PoseOrigin, letter_level, letter_pose, word_pose};

/// CSS-style weight name for a font weight (100..900).
pub fn weight_name(w: u16) -> &'static str {
    match w {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=349 => "Light",
        350..=449 => "Regular",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        _ => "Black",
    }
}

fn style_name(weight: u16, italic: bool) -> String {
    match (weight_name(weight), italic) {
        (n, false) => n.to_string(),
        ("Regular", true) => "Italic".into(),
        (n, true) => format!("{n} Italic"),
    }
}

/// The font a byte of the caption is set in.
#[derive(Clone, Debug, PartialEq)]
struct FontKey {
    family: String,
    weight: u16,
    italic: bool,
    /// `<i>` markup (slanted, as before the look format).
    faux_italic: bool,
    underline: bool,
    /// Size in 1/1000 of the caption's size: a word's own (resting) scale, so a bigger key word takes
    /// its room in the line instead of growing over its neighbours.
    size: u32,
}

impl FontKey {
    fn style(&self, px: f32, tracking: f32) -> TextStyle {
        let mut st = TextStyle {
            style: style_name(self.weight, self.italic),
            size: px * self.size as f32 / 1000.0,
            tracking,
            faux_italic: self.faux_italic,
            underline: self.underline,
            ..Default::default()
        };
        if !self.family.trim().is_empty() {
            st.family = self.family.trim().into();
        }
        st
    }
}

/// Characters re-cased without changing their byte length (so byte ranges stay in place); a letter
/// whose other case is longer (ß -> SS) is kept as written.
pub fn apply_case(plain: &str, case: CaptionCase) -> String {
    if case == CaptionCase::None {
        return plain.to_string();
    }
    let mut prev_space = true;
    plain
        .chars()
        .map(|ch| {
            let first = prev_space;
            prev_space = ch.is_whitespace() || ch == '-';
            let mut it: Box<dyn Iterator<Item = char>> = match case {
                CaptionCase::Upper => Box::new(ch.to_uppercase()),
                CaptionCase::Lower => Box::new(ch.to_lowercase()),
                CaptionCase::Title if first => Box::new(ch.to_uppercase()),
                _ => return ch,
            };
            match (it.next(), it.next()) {
                (Some(u), None) if u.len_utf8() == ch.len_utf8() => u,
                _ => ch,
            }
        })
        .collect()
}

/// Word-wrap one line to `max_w` pixels in `face`: byte ranges of `line`.
fn wrap(line: &str, face: &TextStyle, max_w: f32) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut cur: Option<Range<usize>> = None;
    let mut pos = 0;
    for word in line.split(' ') {
        let w = pos..pos + word.len();
        pos = w.end + 1;
        cur = match cur {
            Some(c) if c.is_empty() => Some(w),
            Some(c) if assembly_text::measure(&line[c.start..w.end], face) > max_w => {
                out.push(c);
                Some(w)
            }
            Some(c) => Some(c.start..w.end),
            None => Some(w),
        };
    }
    out.extend(cur);
    out
}

/// The wrapped lines of `plain` (byte ranges), each non-empty.
fn wrap_all(plain: &str, face: &TextStyle, max_w: f32) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for l in plain.split('\n') {
        let lead = l.len() - l.trim_start().len();
        let t = l.trim();
        ranges.extend(wrap(t, face, max_w).into_iter().map(|r| r.start + at + lead..r.end + at + lead));
        at += l.len() + 1;
    }
    ranges.retain(|r| !r.is_empty());
    ranges
}

/// The lines caption text `text` draws in on a `w`×`h` frame with the track look `track` (its own line breaks
/// plus the wraps at the visible width, as [`render`] lays it out before any shrink).
pub fn drawn_lines(text: &str, track: &CaptionStyle, w: usize, h: usize) -> usize {
    let (fw, fh) = (w as f32, h as f32);
    let scale = fh / 1080.0;
    let r = track.reserve;
    let mut x0 = (r.left_px * scale).clamp(0.0, fw * 0.8);
    let mut x1 = (fw - r.right_px * scale).clamp(x0 + fw * 0.2, fw);
    if let Some(p) = track.platform {
        let s = p.insets(w as u32, h as u32).rect(fw, fh);
        x0 = x0.max(s[0]);
        x1 = x1.min(s[2]).max(x0 + 1.0);
    }
    let (plain, _) = assembly_project::styled_text(text);
    let plain = apply_case(&plain, track.text_case());
    let key =
        FontKey { family: track.font.clone(), weight: track.weight.clamp(1, 1000), italic: track.italic, faux_italic: false, underline: false, size: 1000 };
    let face = key.style((track.size * scale).max(4.0), track.letter_spacing.clamp(-0.5, 2.0) * 1000.0);
    wrap_all(&plain, &face, (x1 - x0) * 0.9).len()
}

/// Style runs of one line: bytes whose font differs from the base font, merged.
fn line_runs(keys: &[FontKey], base: &FontKey, line: &Range<usize>, px: f32, tracking: f32) -> Vec<StyleRun> {
    let mut out: Vec<(Range<usize>, &FontKey)> = Vec::new();
    for b in line.clone() {
        let Some(k) = keys.get(b) else { break };
        if k == base {
            continue;
        }
        let r = b - line.start;
        match out.last_mut() {
            Some((x, xk)) if x.end == r && *xk == k => x.end = r + 1,
            _ => out.push((r..r + 1, k)),
        }
    }
    out.into_iter().map(|(range, k)| StyleRun { range, style: k.style(px, tracking) }).collect()
}

/// A word's fill, opacity and glow: words that share one share a coverage group.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fill {
    Solid([u8; 4]),
    /// Gradient over a box `[x0, y0, x1, y1]` (device pixels).
    Gradient(CaptionGradient, [f32; 4]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Paint {
    fill: Fill,
    glow: Option<CaptionGlow>,
}

/// One coverage group: glyphs drawn with one paint, coverage premultiplied by opacity.
struct Group {
    paint: Paint,
    /// Glitch copies (drawn under the text; no outline, shadow or glow).
    ghost: bool,
    cover: Vec<f32>,
}

/// What moves a run of glyphs: nothing, its word's pose, or its own letter pose (glyph index).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Plain,
    Word(usize),
    Letter(usize),
}

/// A word's (or letter's) device geometry and animation: its laid-out box, transform, opacity,
/// blur (device px), wipe share and RGB-split distance (device px).
#[derive(Clone, Copy, Debug)]
struct Geo {
    rect: [f32; 4],
    xf: Option<Xform>,
    opacity: f32,
    blur: f32,
    reveal: f32,
    split: f32,
}

impl Geo {
    /// Drawn like plain text (no transform, opaque, no effect).
    fn plain(&self) -> bool {
        self.xf.is_none() && self.opacity >= 1.0 && self.blur <= 0.0 && self.reveal >= 1.0 && self.split <= 0.0
    }
}

/// A left-to-right wipe edge in device x with a soft feather.
#[derive(Clone, Copy, Debug)]
struct Wipe {
    edge: f32,
    feather: f32,
}

impl Wipe {
    fn at(&self, x: f32) -> f32 {
        ((self.edge - x) / self.feather).clamp(0.0, 1.0)
    }
}

/// The overlay being drawn: size, device origin, and how far letters may reach past their box.
struct Frame {
    ow: usize,
    oh: usize,
    ox: i32,
    oy: i32,
    pad: f32,
}

impl Frame {
    fn wipe(&self, g: &Geo) -> Option<Wipe> {
        if g.reveal >= 1.0 {
            return None;
        }
        let b = bounds_of(g.rect, g.xf.as_ref());
        let feather = ((b[2] - b[0]) * 0.25).max(2.0);
        Some(Wipe { edge: b[0] - self.pad + g.reveal * (b[2] - b[0] + 2.0 * self.pad + feather), feather })
    }

    /// Draw `sub` under `m` into `cover` at opacity `op`, blurred by `blur` (device px) and wiped
    /// by `g.reveal`, through a scratch mask the size of the glyphs' box.
    #[allow(clippy::too_many_arguments)]
    fn put(&self, sub: &Layout, m: &Xform, g: &Geo, op: f32, blur: f32, cover: &mut [f32], scratch: &mut Vec<f32>) {
        if op <= 0.0 || g.reveal <= 0.0 {
            return;
        }
        let r = [g.rect[0] - self.pad, g.rect[1] - self.pad, g.rect[2] + self.pad, g.rect[3] + self.pad];
        let mut b = bounds_of(r, g.xf.as_ref());
        // blur spreads the letters; glitch copies are shifted by up to `split`
        let reach = (blur * 1.5).ceil() + 2.0 + g.split.ceil();
        b = [b[0] - reach, b[1] - reach, b[2] + reach, b[3] + reach];
        let x0 = (b[0].floor() as i32).max(self.ox);
        let y0 = (b[1].floor() as i32).max(self.oy);
        let x1 = (b[2].ceil() as i32).min(self.ox + self.ow as i32);
        let y1 = (b[3].ceil() as i32).min(self.oy + self.oh as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        scratch.clear();
        scratch.resize(w * h, 0.0);
        let mut mask = Mask { w, h, a: std::mem::take(scratch) };
        tr::draw_run_mono(sub, m, &mut mask, (x0, y0), None);
        if blur > 0.0 {
            mask = assembly_text::mask::blur(&mask, blur / 2.0);
        }
        let wipe = self.wipe(g);
        for y in 0..h {
            let row = (y + (y0 - self.oy) as usize) * self.ow + (x0 - self.ox) as usize;
            for x in 0..w {
                let Some(&v) = mask.a.get(y * w + x) else { continue };
                if v <= 0.0 {
                    continue;
                }
                let a = v * op * wipe.map_or(1.0, |wp| wp.at((x0 + x as i32) as f32 + 0.5));
                if let Some(d) = cover.get_mut(row + x) {
                    *d = (*d + a).min(1.0);
                }
            }
        }
        *scratch = mask.a;
    }
}

/// Scale and offset of a moved word, limited so its box (`rect`, scaled around `origin`) stays
/// inside `area` when it starts inside: animation never pushes text out of the frame or safe zone.
fn keep_inside(rect: [f32; 4], origin: (f32, f32), s: f32, dx: f32, dy: f32, area: [f32; 4]) -> (f32, f32, f32) {
    let lim = |lo: f32, hi: f32, c: f32, a: f32, b: f32| -> f32 {
        let mut m = f32::MAX;
        if a < c {
            m = m.min((c - lo) / (c - a));
        }
        if b > c {
            m = m.min((hi - c) / (b - c));
        }
        m
    };
    let (cx, cy) = origin;
    let smax = lim(area[0], area[2], cx, rect[0], rect[2]).min(lim(area[1], area[3], cy, rect[1], rect[3]));
    let s = if s > 1.0 && smax.is_finite() { s.min(smax.max(1.0)) } else { s };
    let (nx0, nx1) = (cx + (rect[0] - cx) * s, cx + (rect[2] - cx) * s);
    let (ny0, ny1) = (cy + (rect[1] - cy) * s, cy + (rect[3] - cy) * s);
    let dx = dx.max((area[0] - nx0).min(0.0)).min((area[2] - nx1).max(0.0));
    let dy = dy.max((area[1] - ny0).min(0.0)).min((area[3] - ny1).max(0.0));
    (s, dx, dy)
}

/// A box behind text: device rectangle, corner radius in pixels, colour, opacity, transform.
struct BoxShape {
    rect: [f32; 4],
    radius: f32,
    color: [u8; 4],
    opacity: f32,
    xf: Option<Xform>,
}

fn rotate_scale_about(cx: f32, cy: f32, s: f32, deg: f32, dx: f32, dy: f32) -> Xform {
    let (sin, cos) = deg.to_radians().sin_cos();
    let (a, b, c, d) = (cos * s, sin * s, -sin * s, cos * s);
    // x' = a x + c y + e, centred at (cx, cy), then moved by (dx, dy)
    [a, b, c, d, cx - a * cx - c * cy + dx, cy - b * cx - d * cy + dy]
}

fn bounds_of(rect: [f32; 4], xf: Option<&Xform>) -> [f32; 4] {
    let Some(m) = xf else { return rect };
    let pts = [(rect[0], rect[1]), (rect[2], rect[1]), (rect[0], rect[3]), (rect[2], rect[3])].map(|(x, y)| assembly_text::raster::apply(m, x, y));
    let xs = pts.map(|p| p.0);
    let ys = pts.map(|p| p.1);
    [
        xs.iter().copied().fold(f32::MAX, f32::min),
        ys.iter().copied().fold(f32::MAX, f32::min),
        xs.iter().copied().fold(f32::MIN, f32::max),
        ys.iter().copied().fold(f32::MIN, f32::max),
    ]
}

/// The layout restricted to the glyphs whose index `keep` accepts (an underline follows the first
/// glyph of its style run under it).
fn sub_layout(l: &Layout, keep: impl Fn(usize) -> bool) -> Layout {
    let glyphs: Vec<_> = l.glyphs.iter().enumerate().filter(|(i, _)| keep(*i)).map(|(_, g)| *g).collect();
    let mut underlines = Vec::new();
    let mut underline_runs = Vec::new();
    for (u, r) in l.underlines.iter().zip(&l.underline_runs) {
        if l.glyphs.iter().position(|g| g.run == *r && g.x >= u[0] - 0.5 && g.x < u[2]).is_some_and(&keep) {
            underlines.push(*u);
            underline_runs.push(*r);
        }
    }
    Layout { glyphs, underlines, underline_runs, ..l.clone() }
}

fn grad_color(g: &CaptionGradient, b: [f32; 4], x: f32, y: f32) -> [f32; 4] {
    // CSS angle: 0 = to top, 90 = to right, 180 = to bottom
    let (s, c) = g.angle.to_radians().sin_cos();
    let (dx, dy) = (s, -c);
    let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
    let half = ((b[2] - b[0]) * dx.abs() + (b[3] - b[1]) * dy.abs()) / 2.0;
    let f = if half > 0.0 { (((x - cx) * dx + (y - cy) * dy) / half * 0.5 + 0.5).clamp(0.0, 1.0) } else { 0.5 };
    let (a, z) = (lin(g.from), lin(g.to));
    [a[0] + (z[0] - a[0]) * f, a[1] + (z[1] - a[1]) * f, a[2] + (z[2] - a[2]) * f, a[3] + (z[3] - a[3]) * f]
}

fn over(p: &mut [f32; 4], c: [f32; 4], a: f32) {
    if a > 0.0 {
        for k in 0..4 {
            p[k] = c[k] * a + p[k] * (1.0 - c[3] * a);
        }
    }
}

/// Lay out and rasterise one caption with its look at caption-relative time `t` (None: no word
/// states, no animation time) for a `w`x`h` frame.
pub fn render(c: &Caption, track: &CaptionStyle, t: Option<Tick>, w: usize, h: usize) -> Option<Overlay> {
    if w == 0 || h == 0 {
        return None;
    }
    // the caption's own formatting over the track look
    let style = &c.style.apply(track);
    let scale = h as f32 / 1080.0;
    let (fw, fh) = (w as f32, h as f32);
    // the visible area: the frame minus the edges other graphics reserve (never narrower than a fifth
    // of it), inside the platform's safe zone when the look names one
    let r = style.reserve;
    let mut x0 = (r.left_px * scale).clamp(0.0, fw * 0.8);
    let mut x1 = (fw - r.right_px * scale).clamp(x0 + fw * 0.2, fw);
    let mut y0 = (r.top_px * scale).clamp(0.0, fh * 0.8);
    let mut y1 = (fh - r.bottom_px * scale).clamp(y0 + fh * 0.2, fh);
    if let Some(p) = style.platform {
        let s = p.insets(w as u32, h as u32).rect(fw, fh);
        x0 = x0.max(s[0]);
        x1 = x1.min(s[2]).max(x0 + 1.0);
        y0 = y0.max(s[1]);
        y1 = y1.min(s[3]).max(y0 + 1.0);
    }
    let max_w = (x1 - x0) * 0.9;
    // (speaker names are metadata; like the reference editor, they are not burned in)
    let (plain, runs) = assembly_project::styled_text(&c.text);
    // ---- words: byte ranges (before re-casing; it keeps byte lengths), state, look, pose ----
    let ranges_w = c.word_ranges(&plain).unwrap_or_default();
    let plain = apply_case(&plain, style.text_case());
    let tracking = style.letter_spacing.clamp(-0.5, 2.0) * 1000.0;
    let lit = if style.lights_words() || !style.animation.is_none() { t.and_then(|t| c.active_word(t)) } else { None };
    let mut word_of = vec![None::<usize>; plain.len() + 1];
    for (k, r) in ranges_w.iter().enumerate() {
        for b in r.clone() {
            if let Some(x) = word_of.get_mut(b) {
                *x = Some(k);
            }
        }
    }
    let looks: Vec<CaptionWordStyle> = ranges_w
        .iter()
        .enumerate()
        .map(|(k, _)| {
            let wd = c.words.get(k);
            style.word_look(lit.map(|a| WordState::of(k, a)), wd.is_some_and(|w| w.key), wd.map(|w| &w.style).unwrap_or(&CaptionWordStyle::default()))
        })
        .collect();
    let statics: Vec<CaptionWordStyle> = ranges_w
        .iter()
        .enumerate()
        .map(|(k, _)| {
            let wd = c.words.get(k);
            style.word_look(None, wd.is_some_and(|w| w.key), wd.map(|w| &w.style).unwrap_or(&CaptionWordStyle::default()))
        })
        .collect();

    // ---- fonts per byte ----
    let base_key =
        FontKey { family: style.font.clone(), weight: style.weight.clamp(1, 1000), italic: style.italic, faux_italic: false, underline: false, size: 1000 };
    // a word's resting scale (key words, its own look) is laid out; state scales (the spoken word's pop) are drawn over it
    let rest_scale = |k: usize| statics.get(k).and_then(|l| l.scale).unwrap_or(1.0).clamp(0.1, 10.0);
    let keys_for = |looks: &[CaptionWordStyle]| -> Vec<FontKey> {
        (0..=plain.len())
            .map(|b| {
                let m: Markup = runs.iter().find(|(r, _)| r.contains(&b)).map(|(_, m)| *m).unwrap_or_default();
                let k = word_of.get(b).copied().flatten();
                let wl = k.and_then(|k| looks.get(k));
                FontKey {
                    size: k.map_or(1000, |k| (rest_scale(k) * 1000.0).round() as u32),
                    family: wl.and_then(|l| l.font.clone()).unwrap_or_else(|| base_key.family.clone()),
                    weight: wl.and_then(|l| l.weight).unwrap_or(if m.bold { 700 } else { base_key.weight }),
                    italic: wl.and_then(|l| l.italic).unwrap_or(base_key.italic),
                    faux_italic: m.italic,
                    underline: m.underline,
                }
            })
            .collect()
    };
    let static_keys = keys_for(&statics);
    let keys = keys_for(&looks);

    // ---- fit: shrink until every line fits the visible width and the block its height ----
    let mut px = (style.size * scale).max(4.0);
    let mut ranges: Vec<Range<usize>>;
    let mut n = 0;
    loop {
        let face = base_key.style(px, tracking);
        ranges = wrap_all(&plain, &face, max_w);
        let widest = ranges
            .iter()
            .map(|r| {
                let runs = line_runs(&static_keys, &base_key, r, px, tracking);
                let l = plain.get(r.clone()).unwrap_or("");
                if runs.is_empty() { assembly_text::measure(l, &face) } else { layout_rich(l, &face, &runs, &ParagraphStyle::default()).bounds[2] }
            })
            .fold(0.0f32, f32::max);
        let block = px * style.line_spacing.max(0.8) * ranges.len() as f32;
        let k = (max_w / widest.max(1.0)).min((y1 - y0) / block.max(1.0));
        n += 1;
        if k >= 1.0 || px <= 4.0 || n >= 8 {
            break;
        }
        px = (px * k.max(0.3) * 0.99).max(4.0);
    }
    let lines: Vec<&str> = ranges.iter().filter_map(|r| plain.get(r.clone())).collect();
    if lines.is_empty() || lines.len() != ranges.len() {
        return None;
    }
    let face = base_key.style(px, tracking);
    let line_run_lists: Vec<Vec<StyleRun>> = ranges.iter().map(|r| line_runs(&keys, &base_key, r, px, tracking)).collect();
    let any_runs = line_run_lists.iter().any(|r| !r.is_empty());
    let layouts: Vec<std::sync::Arc<Layout>> = lines.iter().zip(&line_run_lists).map(|(l, rs)| layout_rich(l, &face, rs, &ParagraphStyle::default())).collect();
    let vm = assembly_text::fonts::face(assembly_text::resolve(&face.family, &face.style).face).metrics(px);
    let (asc, desc) = (vm.ascent, vm.descent);
    let lh = px * style.line_spacing.max(0.8);
    let pad_x = (px * 0.3).round();
    let block_h = lh * lines.len() as f32;

    // ---- placement ----
    let (line_override, align_override) = vtt_overrides(&c.settings);
    let align = align_override.unwrap_or(style.align);
    let margin = style.margin.clamp(0.0, 0.45) * fh;
    let mut top = match (line_override, style.anchor) {
        (Some(f), _) => (f * fh).min(fh - block_h),
        (None, _) if style.y.is_some_and(f32::is_finite) => (style.y.unwrap_or(0.0).clamp(0.0, 1.0) * fh - block_h / 2.0).min(fh - block_h),
        (None, CaptionAnchor::Top) => y0 + margin,
        (None, CaptionAnchor::Middle) => y0 + (y1 - y0 - block_h) / 2.0,
        (None, CaptionAnchor::Bottom) => y1 - margin - block_h,
    }
    .max(0.0)
    .round();
    // a shrunk page, or one inside a platform safe zone, stays inside the visible area
    if style.platform.is_some() || n > 1 {
        // inside a safe zone the outline and the shadow's offset stay inside too (qc checks what is drawn)
        let deco = if style.platform.is_some() {
            let drop = style.shadow_offset.map_or(style.shadow * std::f32::consts::FRAC_1_SQRT_2, |o| o[1].abs());
            ((style.outline.max(0.0) + drop.clamp(0.0, 200.0)) * scale).ceil() + 2.0
        } else {
            0.0
        };
        top = top.min(y1 - block_h - deco).max(y0 + deco).round();
    }
    let side = (x1 - x0) * 0.05;
    // left/right lines keep their box padding inside the visible area too
    let edge = match style.background_pad {
        Some([p, _]) if style.background => (p.clamp(0.0, 4.0) * px).max(pad_x),
        _ => pad_x,
    };
    let widths: Vec<f32> =
        lines.iter().zip(&layouts).map(|(l, lay)| if any_runs { lay.bounds[2] - lay.bounds[0] } else { assembly_text::measure(l, &face) }).collect();
    let mut xs: Vec<f32> = widths
        .iter()
        .map(|&lw| match align {
            CaptionAlign::Left => (x0 + side + edge).min(x1 - edge - lw).max(x0),
            CaptionAlign::Right => (x1 - side - edge - lw).max(x0 + edge).min(x1 - lw),
            CaptionAlign::Center => x0 + (x1 - x0 - lw) / 2.0,
        })
        .collect();
    // Clear of the caption's avoid boxes (graphics on screen with it): right of the box if the block still fits
    // the visible area, else below it if it fits the frame, else above it.
    let gap = 16.0 * scale;
    for b in &c.style.avoid {
        let [bx, by, bw, bh] = b.map(|v| v * scale);
        let left = xs.iter().fold(f32::MAX, |a, &x| a.min(x)) - pad_x;
        let right = xs.iter().zip(&widths).fold(f32::MIN, |a, (x, lw)| a.max(x + lw)) + pad_x;
        if right <= bx || left >= bx + bw || top + block_h <= by || top >= by + bh {
            continue;
        }
        let dx = bx + bw + gap - left;
        if right + dx <= x1 {
            xs.iter_mut().for_each(|x| *x += dx);
        } else if by + bh + gap + block_h <= fh {
            top = (by + bh + gap).ceil();
        } else {
            top = (by - gap - block_h).max(0.0).floor();
        }
    }
    let baselines: Vec<f32> = (0..lines.len()).map(|i| (top + lh * i as f32 + (lh - (asc + desc)) / 2.0 + asc).round()).collect();

    // ---- word geometry: line, x span (device), transform, animation pose ----
    let outline_px = (style.outline * scale).max(0.0);
    let block_box = [xs.iter().fold(f32::MAX, |a, &x| a.min(x)), top, xs.iter().zip(&widths).fold(f32::MIN, |a, (x, lw)| a.max(x + lw)), top + block_h];
    let geos: Vec<Option<Geo>> = ranges_w
        .iter()
        .enumerate()
        .map(|(k, wr)| {
            let i = ranges.iter().position(|r| r.start <= wr.start && wr.start < r.end)?;
            let (r, l) = (ranges.get(i)?, layouts.get(i)?);
            let caret = |b: usize| l.lines.iter().flat_map(|ln| ln.carets.iter()).find(|(o, _)| *o == b).map(|(_, x)| *x);
            let a = caret(wr.start - r.start)?;
            let z = caret(wr.end.min(r.end) - r.start).unwrap_or(widths.get(i).copied().unwrap_or(a));
            let bl = *baselines.get(i)?;
            let rs = rest_scale(k);
            let rect = [xs[i] + a.min(z), bl - asc * rs, xs[i] + a.max(z), bl + desc * rs];
            let lk = looks.get(k)?;
            let pose = word_pose(style, c, k, i, lit.map(|a| WordState::of(k, a)), t);
            let s = lk.scale.unwrap_or(1.0).clamp(0.1, 10.0) / rs * pose.scale;
            let opacity = (lk.opacity.unwrap_or(1.0) * pose.opacity).clamp(0.0, 1.0);
            let xf = (s != 1.0 || pose.moves()).then(|| {
                let (cx, cy) = match pose.origin {
                    PoseOrigin::Word => ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0),
                    PoseOrigin::Line => (xs[i] + widths[i] / 2.0, bl - (asc - desc) / 2.0),
                    PoseOrigin::Caption => ((block_box[0] + block_box[2]) / 2.0, (block_box[1] + block_box[3]) / 2.0),
                };
                let ink = [rect[0] - outline_px, rect[1] - outline_px, rect[2] + outline_px, rect[3] + outline_px];
                let (s, dx, dy) = keep_inside(ink, (cx, cy), s, pose.dx * scale, pose.dy * scale, [x0, y0, x1, y1]);
                rotate_scale_about(cx, cy, s, pose.rotate, dx, dy)
            });
            Some(Geo { rect, xf, opacity, blur: pose.blur * scale, reveal: pose.reveal.clamp(0.0, 1.0), split: pose.split * scale })
        })
        .collect();

    // letter-level entrances: a pose per letter (glyph) still entering, over its word's
    let letter_geos: Vec<Vec<Option<Geo>>> = if t.is_some() && letter_level(style) {
        layouts
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let Some(r) = ranges.get(i) else { return Vec::new() };
                let (Some(&bl), Some(&lx)) = (baselines.get(i), xs.get(i)) else { return Vec::new() };
                l.glyphs
                    .iter()
                    .enumerate()
                    .map(|(gi, g)| {
                        let b = r.start + g.cluster;
                        let k = word_of.get(b).copied().flatten()?;
                        let wr = ranges_w.get(k)?;
                        let li = plain.get(wr.start..b.max(wr.start))?.chars().count();
                        let lp = letter_pose(style, c, k, li, t)?;
                        let wg = geos.get(k)?.as_ref()?;
                        let next_x = l.glyphs.get(gi + 1).map(|n| n.x).filter(|&x| x > g.x).unwrap_or(g.x + g.size * 0.6);
                        let rect = [lx + g.x, bl - asc, lx + next_x, bl + desc];
                        let lxf = lp.moves().then(|| {
                            let (cx, cy) = ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
                            rotate_scale_about(cx, cy, lp.scale, lp.rotate, lp.dx * scale, lp.dy * scale)
                        });
                        let xf = match (wg.xf, lxf) {
                            (Some(w), Some(l)) => Some(compose(&w, &l)),
                            (w, l) => w.or(l),
                        };
                        Some(Geo {
                            rect,
                            xf,
                            opacity: wg.opacity * lp.opacity.clamp(0.0, 1.0),
                            blur: wg.blur + lp.blur * scale,
                            reveal: wg.reveal.min(lp.reveal.clamp(0.0, 1.0)),
                            split: wg.split.max(lp.split * scale),
                        })
                    })
                    .collect()
            })
            .collect()
    } else {
        Vec::new()
    };

    // a word box follows the letters typed so far (letter-level entrances): it ends at the last
    // shown letter and is hidden until the first one shows
    let box_geos: Vec<Option<Geo>> = if letter_geos.is_empty() {
        geos.clone()
    } else {
        let mut shown: Vec<(bool, f32)> = vec![(false, f32::MIN); geos.len()];
        for (i, l) in layouts.iter().enumerate() {
            let (Some(r), Some(lg), Some(&lx)) = (ranges.get(i), letter_geos.get(i), xs.get(i)) else { continue };
            for (gi, g) in l.glyphs.iter().enumerate() {
                let Some(k) = word_of.get(r.start + g.cluster).copied().flatten() else { continue };
                let hidden = lg.get(gi).and_then(|x| x.as_ref()).is_some_and(|x| x.opacity < 0.5);
                if let Some(sk) = shown.get_mut(k) {
                    sk.0 |= hidden;
                    if !hidden {
                        let next_x = l.glyphs.get(gi + 1).map(|n| n.x).filter(|&x| x > g.x).unwrap_or(g.x + g.size * 0.6);
                        sk.1 = sk.1.max(lx + next_x);
                    }
                }
            }
        }
        geos.iter()
            .zip(&shown)
            .map(|(g, &(any_hidden, right))| {
                let mut g = (*g)?;
                if any_hidden {
                    if right <= g.rect[0] {
                        g.opacity = 0.0;
                    } else {
                        g.rect[2] = right.min(g.rect[2]);
                    }
                }
                Some(g)
            })
            .collect()
    };

    // ---- boxes ----
    let mut boxes: Vec<BoxShape> = Vec::new();
    let legacy_line_box = style.background_mode == CaptionBoxMode::Line && style.background_pad.is_none() && style.background_radius == 0.0;
    if style.background && style.background_color[3] > 0 && !legacy_line_box {
        let [pxe, pye] = style.background_pad.unwrap_or(match style.background_mode {
            CaptionBoxMode::Word => [0.08, 0.06],
            _ => [0.3, 0.0],
        });
        let (bpx, bpy) = (pxe * px, pye * px);
        let radius = |r: [f32; 4]| style.background_radius.clamp(0.0, 0.5) * (r[3] - r[1]);
        match style.background_mode {
            CaptionBoxMode::Line => {
                for i in 0..lines.len() {
                    let lt = top + lh * i as f32;
                    let rect = [xs[i] - bpx, lt - bpy, xs[i] + widths[i] + bpx, lt + lh + bpy];
                    boxes.push(BoxShape { rect, radius: radius(rect), color: style.background_color, opacity: 1.0, xf: None });
                }
            }
            CaptionBoxMode::Block => {
                let rect = [block_box[0] - bpx, top - bpy, block_box[2] + bpx, top + block_h + bpy];
                boxes.push(BoxShape { rect, radius: radius(rect), color: style.background_color, opacity: 1.0, xf: None });
            }
            CaptionBoxMode::Word => {
                for g in box_geos.iter().flatten() {
                    let rect = [g.rect[0] - bpx, g.rect[1] - bpy, g.rect[2] + bpx, g.rect[3] + bpy];
                    boxes.push(BoxShape { rect, radius: radius(rect), color: style.background_color, opacity: g.opacity * g.reveal, xf: g.xf });
                }
            }
        }
    }
    for (k, g) in box_geos.iter().enumerate() {
        let (Some(g), Some(b)) = (g, looks.get(k).and_then(|l| l.bg)) else { continue };
        let [pxe, pye] = b.pad.unwrap_or([0.18, 0.08]);
        let rect = [g.rect[0] - pxe * px, g.rect[1] - pye * px, g.rect[2] + pxe * px, g.rect[3] + pye * px];
        boxes.push(BoxShape { rect, radius: b.radius.clamp(0.0, 0.5) * (rect[3] - rect[1]), color: b.color, opacity: g.opacity * g.reveal, xf: g.xf });
    }

    // ---- overlay bounds ----
    let outline = (style.outline * scale).max(0.0);
    let grow = outline.ceil() + 1.0;
    // the shadow: an offset (default: down and to the right, the reference editor's 135 degrees), softened by blur
    let (sdx, sdy) = match style.shadow_offset {
        Some([x, y]) => ((x.clamp(-200.0, 200.0) * scale).round(), (y.clamp(-200.0, 200.0) * scale).round()),
        None => {
            let d = (style.shadow.clamp(0.0, 100.0) * scale * std::f32::consts::FRAC_1_SQRT_2).round();
            (d, d)
        }
    };
    let has_shadow =
        (sdx != 0.0 || sdy != 0.0 || style.shadow_blur > 0.0) && style.shadow_color[3] > 0 && (style.shadow > 0.0 || style.shadow_offset.is_some());
    let shadow_blur = if has_shadow { style.shadow_blur.clamp(0.0, 100.0) * scale } else { 0.0 };
    let glow_r = looks.iter().filter_map(|l| l.glow).chain(style.glow).map(|g| g.radius.clamp(0.0, 200.0) * scale).fold(0.0f32, f32::max);
    let soft = (glow_r * 1.5).max(shadow_blur * 2.0).ceil();
    let (sx0, sy0, sx1, sy1) = ((-sdx).max(0.0), (-sdy).max(0.0), sdx.max(0.0), sdy.max(0.0));
    let mut b0 = xs.iter().map(|x| x - pad_x - grow - sx0 - soft).fold(f32::MAX, f32::min);
    let mut b1 = xs.iter().zip(&widths).map(|(x, lw)| x + lw + pad_x + grow + sx1 + soft).fold(f32::MIN, f32::max);
    let mut c0 = top - grow - sy0 - soft;
    let mut c1 = top + block_h + grow + sy1 + soft;
    let extra = grow + soft + sx0.max(sx1).max(sy0).max(sy1);
    let mut grow_to = |r: [f32; 4], e: f32| {
        b0 = b0.min(r[0] - e);
        c0 = c0.min(r[1] - e);
        b1 = b1.max(r[2] + e);
        c1 = c1.max(r[3] + e);
    };
    for b in &boxes {
        grow_to(bounds_of(b.rect, b.xf.as_ref()), 1.0);
    }
    for g in geos
        .iter()
        .flatten()
        .chain(letter_geos.iter().flatten().flatten())
        .filter(|g| g.xf.is_some() || g.blur > 0.0 || g.split > 0.0 || g.rect[3] - g.rect[1] > asc + desc + 0.5)
    {
        // a moved or bigger word: its letters may reach past the box (accents, descenders); allow a line height
        let r = [g.rect[0] - lh * 0.25, g.rect[1] - lh * 0.25, g.rect[2] + lh * 0.25, g.rect[3] + lh * 0.25];
        grow_to(bounds_of(r, g.xf.as_ref()), extra + (g.blur * 1.5).ceil() + g.split.ceil());
    }
    // keep the overlay a sane size whatever a look says
    let (bx0, bx1) = (b0.max(-fw).floor(), b1.min(2.0 * fw).ceil());
    let (by0, by1) = (c0.max(-fh).floor(), c1.min(2.0 * fh).ceil());
    let (ox, oy) = (bx0 as i32, by0 as i32);
    let ow = (bx1 - bx0).max(1.0) as usize;
    let oh = (by1 - by0).max(1.0) as usize;
    let n_px = ow * oh;

    // ---- coverage groups ----
    // One coverage buffer per paint (fill + glow). Coverage is premultiplied by each word's (or
    // letter's) opacity, so moved and fading words share their paint's buffer.
    let base_fill = match style.gradient {
        Some(g) => Fill::Gradient(g, block_box),
        None => Fill::Solid(style.color),
    };
    let base_paint = Paint { fill: base_fill, glow: style.glow };
    let paint_of = |b: usize| -> (Paint, Option<usize>) {
        let k = word_of.get(b).copied().flatten();
        let bold = runs.iter().any(|(r, m)| m.bold && r.contains(&b));
        let mut p = base_paint;
        if let (true, Some(hc)) = (bold, style.highlight) {
            p.fill = Fill::Solid(hc);
        }
        let Some(k) = k else { return (p, None) };
        let (Some(l), Some(g)) = (looks.get(k), geos.get(k).and_then(|g| g.as_ref())) else { return (p, None) };
        if let Some(gr) = l.gradient {
            p.fill = Fill::Gradient(gr, g.rect);
        } else if let Some(col) = l.color {
            p.fill = Fill::Solid(col);
        }
        if l.glow.is_some() {
            p.glow = l.glow;
        }
        (p, Some(k))
    };
    let mut groups: Vec<Group> = vec![Group { paint: base_paint, ghost: false, cover: Vec::new() }];
    let group_for = |groups: &mut Vec<Group>, paint: Paint, ghost: bool| -> usize {
        match groups.iter().position(|x| x.paint == paint && x.ghost == ghost) {
            Some(j) => j,
            None => {
                groups.push(Group { paint, ghost, cover: Vec::new() });
                groups.len() - 1
            }
        }
    };
    let mut emoji: Vec<f32> = if layouts.iter().any(|l| tr::has_color(l)) { vec![0.0f32; n_px * 4] } else { Vec::new() };
    let frame = Frame { ow, oh, ox, oy, pad: lh * 0.3 };
    let mut scratch: Vec<f32> = Vec::new();
    for (i, l) in layouts.iter().enumerate() {
        let Some(r) = ranges.get(i) else { continue };
        let place = tr::at(xs[i], baselines[i]);
        let lgeo = letter_geos.get(i);
        // each glyph's paint group and what moves it: nothing, its word, or its own letter pose
        let keys: Vec<(usize, Item)> = l
            .glyphs
            .iter()
            .enumerate()
            .map(|(gi, g)| {
                let (p, word) = paint_of(r.start + g.cluster);
                let j = group_for(&mut groups, p, false);
                let letter = lgeo.and_then(|v| v.get(gi)).is_some_and(|g| g.is_some());
                let moved = word.filter(|&k| geos.get(k).and_then(|g| g.as_ref()).is_some_and(|g| !g.plain()));
                let item = match (letter, moved) {
                    (true, _) => Item::Letter(gi),
                    (false, Some(k)) => Item::Word(k),
                    _ => Item::Plain,
                };
                (j, item)
            })
            .collect();
        let mut used = keys.clone();
        used.sort_unstable();
        used.dedup();
        for (j, item) in used {
            let sub = sub_layout(l, |ix| keys.get(ix) == Some(&(j, item)));
            let geo = match item {
                Item::Plain => None,
                Item::Word(k) => geos.get(k).and_then(|g| g.as_ref()),
                Item::Letter(gi) => lgeo.and_then(|v| v.get(gi)).and_then(|g| g.as_ref()),
            };
            let m: Xform = match geo.and_then(|g| g.xf) {
                Some(xf) => compose(&xf, &place),
                None => place,
            };
            let Some(grp) = groups.get_mut(j) else { continue };
            if grp.cover.is_empty() {
                grp.cover = vec![0.0f32; n_px];
            }
            match geo {
                None => {
                    let mut mask = Mask { w: ow, h: oh, a: std::mem::take(&mut grp.cover) };
                    tr::draw_run_mono(&sub, &m, &mut mask, (ox, oy), None);
                    grp.cover = mask.a;
                }
                Some(g) => {
                    frame.put(&sub, &m, g, g.opacity, g.blur, &mut grp.cover, &mut scratch);
                    if g.split > 0.0 {
                        // glitch: red and cyan copies of the letters, left and right, under them
                        for (col, dir) in [([255u8, 40, 90, 255], -1.0f32), ([0, 230, 255, 255], 1.0)] {
                            let gj = group_for(&mut groups, Paint { fill: Fill::Solid(col), glow: None }, true);
                            let Some(gg) = groups.get_mut(gj) else { continue };
                            if gg.cover.is_empty() {
                                gg.cover = vec![0.0f32; n_px];
                            }
                            let mut shifted = m;
                            shifted[4] += dir * g.split;
                            frame.put(&sub, &shifted, g, g.opacity * 0.8, 0.0, &mut gg.cover, &mut scratch);
                        }
                    }
                }
            }
            if !emoji.is_empty() && tr::has_color(&sub) {
                let (op, reveal) = geo.map(|g| (g.opacity, g.reveal)).unwrap_or((1.0, 1.0));
                if op >= 1.0 && reveal >= 1.0 {
                    tr::draw_color(&sub, &m, &mut emoji, ow, oh, (ox, oy), None);
                } else if op > 0.0 && reveal > 0.0 {
                    let mut tmp = vec![0.0f32; n_px * 4];
                    tr::draw_color(&sub, &m, &mut tmp, ow, oh, (ox, oy), None);
                    let wipe = geo.map(|g| frame.wipe(g)).unwrap_or(None);
                    for (px_i, (e, s)) in emoji.chunks_mut(4).zip(tmp.chunks(4)).enumerate() {
                        let a = op * wipe.map_or(1.0, |w| w.at((ox + (px_i % ow) as i32) as f32 + 0.5));
                        let k = 1.0 - s[3] * a;
                        for q in 0..4 {
                            e[q] = s[q] * a + e[q] * k;
                        }
                    }
                }
            }
        }
    }
    groups.retain(|g| !g.cover.is_empty());
    // glitch copies sit under the text
    groups.sort_by_key(|g| !g.ghost);

    // the text silhouette (each group at its opacity) plus the emoji: the outline and shadow follow it
    let mut ink = vec![0.0f32; n_px];
    for g in groups.iter().filter(|g| !g.ghost) {
        for (d, s) in ink.iter_mut().zip(&g.cover) {
            *d = (*d + s).min(1.0);
        }
    }
    if !emoji.is_empty() {
        ink.iter_mut().zip(emoji.chunks(4)).for_each(|(c, e)| *c = c.max(e[3]));
    }
    let stroke = if outline > 0.0 { dilate(&ink, ow, oh, outline) } else { Vec::new() };
    let shadow = if has_shadow {
        let (dx, dy) = (sdx as i64, sdy as i64);
        let mut m = vec![0.0f32; n_px];
        for y in 0..oh as i64 {
            let sy = y - dy;
            if sy < 0 || sy >= oh as i64 {
                continue;
            }
            for x in 0..ow as i64 {
                let sx = x - dx;
                if sx < 0 || sx >= ow as i64 {
                    continue;
                }
                let j = (sy as usize) * ow + sx as usize;
                m[y as usize * ow + x as usize] = ink[j].max(stroke.get(j).copied().unwrap_or(0.0));
            }
        }
        if shadow_blur > 0.0 { assembly_text::mask::blur(&Mask { w: ow, h: oh, a: m }, shadow_blur / 2.0).a } else { m }
    } else {
        Vec::new()
    };
    // glows: one blurred silhouette per glow
    let mut glows: Vec<(CaptionGlow, Vec<f32>)> = Vec::new();
    for g in groups.iter().filter(|g| !g.ghost) {
        let Some(gl) = g.paint.glow.filter(|gl| gl.radius > 0.0 && gl.color[3] > 0) else { continue };
        let slot = match glows.iter().position(|(x, _)| *x == gl) {
            Some(j) => j,
            None => {
                glows.push((gl, vec![0.0f32; n_px]));
                glows.len() - 1
            }
        };
        if let Some((_, m)) = glows.get_mut(slot) {
            for (d, s) in m.iter_mut().zip(&g.cover) {
                *d = (*d + s).min(1.0);
            }
        }
    }
    let glows: Vec<([f32; 4], Vec<f32>)> = glows
        .into_iter()
        .map(|(gl, m)| {
            let b = assembly_text::mask::blur(&Mask { w: ow, h: oh, a: m }, gl.radius.clamp(0.0, 200.0) * scale / 2.0);
            (lin(gl.color), b.a.into_iter().map(|v| (v * 2.0).min(1.0)).collect())
        })
        .collect();

    // ---- boxes to coverage ----
    // the classic line box: exact pixel coverage of each line's rectangle (as before the look format)
    let mut bg = Vec::new();
    if legacy_line_box && style.background && style.background_color[3] > 0 {
        bg = vec![0.0f32; n_px];
        for i in 0..lines.len() {
            let lt = top + lh * i as f32;
            let (x0, x1) = (xs[i] - pad_x, xs[i] + widths[i] + pad_x);
            let (y0, y1) = (lt, lt + lh);
            for y in (y0.floor() as i32).max(oy)..(y1.ceil() as i32).min(oy + oh as i32) {
                let fy = ((y as f32 + 1.0).min(y1) - (y as f32).max(y0)).clamp(0.0, 1.0);
                for x in (x0.floor() as i32).max(ox)..(x1.ceil() as i32).min(ox + ow as i32) {
                    let fx = ((x as f32 + 1.0).min(x1) - (x as f32).max(x0)).clamp(0.0, 1.0);
                    let j = (y - oy) as usize * ow + (x - ox) as usize;
                    bg[j] = (bg[j] + fx * fy).min(1.0);
                }
            }
        }
    }
    let box_masks: Vec<([f32; 4], Vec<f32>)> = boxes
        .iter()
        .map(|b| {
            let mut p = Path::round_rect(b.rect[0], b.rect[1], b.rect[2], b.rect[3], b.radius);
            if let Some(m) = &b.xf {
                p = p.transformed(m);
            }
            let mut m = Mask::new(ow, oh);
            fill_into(&p, &mut m, -ox as f32, -oy as f32);
            let a = b.opacity;
            (lin(b.color), m.a.into_iter().map(|v| v * a).collect())
        })
        .collect();

    // ---- composite ----
    let (bc, oc, sc) = (lin(style.background_color), lin(style.outline_color), lin(style.shadow_color));
    let solid: Vec<Option<[f32; 4]>> = groups
        .iter()
        .map(|g| match g.paint.fill {
            Fill::Solid(c) => Some(lin(c)),
            Fill::Gradient(..) => None,
        })
        .collect();
    let mut out = vec![0.0f32; n_px * 4];
    for j in 0..n_px {
        let mut p = [0.0f32; 4];
        if let Some(&a) = bg.get(j) {
            over(&mut p, bc, a);
        }
        for (c, m) in &box_masks {
            over(&mut p, *c, m[j]);
        }
        if let Some(&a) = shadow.get(j) {
            over(&mut p, sc, a);
        }
        for (c, m) in &glows {
            over(&mut p, *c, m[j]);
        }
        if let Some(&a) = stroke.get(j) {
            over(&mut p, oc, a);
        }
        for (g, s) in groups.iter().zip(&solid) {
            let a = g.cover[j];
            if a <= 0.0 {
                continue;
            }
            let col = match (s, g.paint.fill) {
                (Some(c), _) => *c,
                (None, Fill::Gradient(gr, b)) => grad_color(&gr, b, (ox + (j % ow) as i32) as f32 + 0.5, (oy + (j / ow) as i32) as f32 + 0.5),
                (None, Fill::Solid(c)) => lin(c),
            };
            over(&mut p, col, a);
        }
        if let Some(e) = emoji.get(j * 4..j * 4 + 4) {
            for k in 0..4 {
                p[k] = e[k] + p[k] * (1.0 - e[3]);
            }
        }
        out[j * 4..j * 4 + 4].copy_from_slice(&p);
    }
    Some(Overlay { x: ox, y: oy, w: ow, h: oh, px: out })
}
