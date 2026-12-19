//! Graphic clips: text and shape layers drawn as vectors straight into the output (no resampling),
//! with fill, any number of strokes (outer / centre / inner), a background box and a drop shadow.
//! Each layer is rasterised into a tight premultiplied linear-light image that is cached while
//! the layer and its transform stay the same.
//!
//! [`item_layer_specs`] evaluates a graphic clip's layers the way they are shown: keyframes read
//! through Responsive Design – Time, per-character style runs, responsive pins resolved (pinned
//! layers move, pinned shapes resize), and the roll / crawl offset applied to every layer.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use assembly_geom::{Affine, Vec2};
use assembly_project::graphic::{LayerContent, LayerSpec, MediaProps, ShapeProps, TextProps, eval_layer};
use assembly_project::graphic_design::{GraphicMeta, PinNode, remap_time, resolve_pins, roll_offset};
use assembly_project::{EffectInstance, ItemId, TrackItem};
use assembly_text::raster::{Cap, Join, Xform, apply, fill_into, stroke_outline, xform_scale};
use assembly_text::{Align, Caps, Layout, Mask, ParagraphStyle, StrokeKind, StyleRun, TextStyle, layout_rich, mask, render};
use assembly_time::Tick;
use rayon::prelude::*;

use crate::graphics::premul_linear;
use crate::image::Image;

/// GFX-056: decodes the picture of a graphic's media layer: (item, media time, wanted fraction of
/// its size) → premultiplied linear image. Hosts without media access pass [`no_media`].
pub type MediaFrames<'a> = dyn Fn(ItemId, Tick, f32) -> Option<Image> + Sync + 'a;

/// A [`MediaFrames`] that has no pictures (media layers draw nothing).
pub fn no_media(_: ItemId, _: Tick, _: f32) -> Option<Image> {
    None
}

/// f64 affine → the text crate's f32 transform.
pub fn xform(a: &Affine) -> Xform {
    [a.a as f32, a.b as f32, a.c as f32, a.d as f32, a.e as f32, a.f as f32]
}

/// Layer pixels → graphic canvas pixels (position / anchor / scale / rotation).
pub fn layer_matrix(spec: &LayerSpec) -> Affine {
    let t = &spec.transform;
    Affine::motion(t.position, t.scale, t.rotation, t.anchor)
}

/// Text style + paragraph style of a text layer.
pub fn text_styles(t: &TextProps) -> (TextStyle, ParagraphStyle) {
    let (size, baseline_shift) = scripted(t.size, t.baseline_shift, t.script);
    (
        TextStyle {
            family: if t.font.is_empty() { assembly_text::fonts::DEFAULT_FAMILY.into() } else { t.font.clone() },
            style: if t.style.is_empty() { "Regular".into() } else { t.style.clone() },
            size,
            tracking: t.tracking,
            kerning: t.kerning,
            ligatures: t.ligatures,
            baseline_shift,
            faux_bold: t.faux_bold,
            faux_italic: t.faux_italic,
            caps: caps_of(t.caps),
            underline: t.underline,
        },
        ParagraphStyle {
            align: match t.align {
                1 => Align::Center,
                2 => Align::Right,
                3 => Align::Justify,
                4 => Align::JustifyCenter,
                5 => Align::JustifyRight,
                6 => Align::JustifyAll,
                _ => Align::Left,
            },
            leading: t.leading,
            width: (t.box_width > 0.0 && !t.vertical).then_some(t.box_width),
            rtl: None,
            vertical: t.vertical,
        },
    )
}

fn caps_of(c: u32) -> Caps {
    match c {
        1 => Caps::All,
        2 => Caps::Small,
        _ => Caps::Normal,
    }
}

/// Superscript / subscript (GFX-047): the size and baseline shift a character is set at.
// ponytail: fixed 58.3 % size and 33.3 % raise/drop (the usual vendor-app defaults); no preference.
fn scripted(size: f32, shift: f32, script: u32) -> (f32, f32) {
    match script {
        1 => (size * 0.583, shift + size * 0.333),
        2 => (size * 0.583, shift - size * 0.333),
        _ => (size, shift),
    }
}

/// The per-character style runs of a text layer as text-engine runs (overrides applied to the
/// layer's style).
pub fn text_runs(t: &TextProps, base: &TextStyle) -> Vec<StyleRun> {
    t.runs
        .iter()
        .map(|(r, c)| {
            // the run's own size / shift / script, each falling back to the layer's unscripted value
            let (size, baseline_shift) =
                scripted(c.size.map_or(t.size, |s| s.max(0.1)), c.baseline_shift.unwrap_or(t.baseline_shift), c.script.unwrap_or(t.script));
            StyleRun {
                range: r.clone(),
                style: TextStyle {
                    family: c.font.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| base.family.clone()),
                    style: c.font_style.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| base.style.clone()),
                    size,
                    // GFX-049: a character's manual kerning is extra space after it, like tracking
                    tracking: c.tracking.unwrap_or(base.tracking) + c.kern.unwrap_or(0.0),
                    baseline_shift,
                    faux_bold: c.faux_bold.unwrap_or(base.faux_bold),
                    faux_italic: c.faux_italic.unwrap_or(base.faux_italic),
                    caps: c.caps.map_or(base.caps, caps_of),
                    underline: c.underline.unwrap_or(base.underline),
                    ..base.clone()
                },
            }
        })
        .collect()
}

/// The laid-out text of a text layer (cached by the text engine).
pub fn text_layout(t: &TextProps) -> Arc<Layout> {
    let (st, ps) = text_styles(t);
    let runs = text_runs(t, &st);
    let l = layout_rich(&t.text, &st, &runs, &ps);
    let Some(h) = text_box_height(t) else { return l };
    // a box with a height: its top-left corner is the layer origin; the text block sits at the
    // top / centre / bottom of it (overflowing text keeps the top and is clipped when drawn)
    let mut l = (*l).clone();
    let free = (h - (l.bounds[3] - l.bounds[1])).max(0.0);
    let dy = match t.valign {
        1 => free / 2.0,
        2 => free,
        _ => 0.0,
    } - l.bounds[1];
    l.glyphs.iter_mut().for_each(|g| g.y += dy);
    l.lines.iter_mut().for_each(|x| x.baseline += dy);
    l.underlines.iter_mut().for_each(|u| {
        u[1] += dy;
        u[3] += dy;
    });
    l.bounds[1] = 0.0;
    l.bounds[3] = h;
    Arc::new(l)
}

/// The fixed height of a paragraph text box (None = point text or a box that grows with the text).
fn text_box_height(t: &TextProps) -> Option<f32> {
    (t.box_width > 0.0 && t.box_height > 0.0 && !t.vertical).then_some(t.box_height)
}

/// A shape layer's outline in layer pixels (centred on the layer origin).
pub fn shape_path(s: &ShapeProps) -> assembly_text::Path {
    let (w, h) = (s.size.0 / 2.0, s.size.1 / 2.0);
    match s.shape {
        1 => assembly_text::Path::ellipse(0.0, 0.0, w, h),
        2 => {
            let n = s.sides.max(3);
            let pts: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / n as f32 - std::f32::consts::FRAC_PI_2;
                    (a.cos() * w, a.sin() * h)
                })
                .collect();
            assembly_text::Path::polygon(&pts)
        }
        3 if s.points.len() >= 3 && s.closed => path_through(&s.points, &s.handles, true),
        3 if s.points.len() >= 2 => path_through(&s.points, &s.handles, false),
        _ => assembly_text::Path::round_rect(-w, -h, w, h, s.corner_radius),
    }
}

/// A Pen path: an outline through `points` (closed: back to the first); a segment whose ends have
/// Bézier handles (`handles[2i]` in, `handles[2i+1]` out, offsets from the point) is a cubic curve.
/// An open path's fill still closes it (as in other Pen tools); its strokes follow only the
/// drawn segments ([`stroke_line`]).
fn path_through(points: &[[f32; 2]], handles: &[[f32; 2]], closed: bool) -> assembly_text::Path {
    let h = |i: usize| handles.get(i).copied().unwrap_or([0.0, 0.0]);
    let mut p = assembly_text::Path::new();
    let Some(first) = points.first() else { return p };
    p.move_to(first[0], first[1]);
    let segments = if closed { points.len() } else { points.len() - 1 };
    for i in 0..segments {
        let (a, j) = (points[i], (i + 1) % points.len());
        let b = points[j];
        let (out, inn) = (h(2 * i + 1), h(2 * j));
        if out == [0.0, 0.0] && inn == [0.0, 0.0] {
            p.line_to(b[0], b[1]);
        } else {
            p.cubic_to(a[0] + out[0], a[1] + out[1], b[0] + inn[0], b[1] + inn[1], b[0], b[1]);
        }
    }
    p.close();
    p
}

/// GFX-018: a line stroke of `width` device px along a flattened open path's polyline (round
/// joins and caps), drawn into `m` (device px offset by `(x0, y0)`). Coverage is 1 within
/// width/2 of the line with a one-pixel antialiased edge.
// ponytail: distance per pixel per segment bbox; a scanline stroker if long curvy paths get slow.
fn stroke_line(path: &assembly_text::Path, width: f32, m: &mut Mask, (x0, y0): (i32, i32)) {
    let r = width / 2.0;
    if r <= 0.0 {
        return;
    }
    for c in &path.contours {
        for seg in c.windows(2) {
            let ((ax, ay), (bx, by)) = (seg[0], seg[1]);
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            let lo_x = ((ax.min(bx) - r - 1.0).floor() as i32 - x0).max(0);
            let hi_x = ((ax.max(bx) + r + 1.0).ceil() as i32 - x0).min(m.w as i32);
            let lo_y = ((ay.min(by) - r - 1.0).floor() as i32 - y0).max(0);
            let hi_y = ((ay.max(by) + r + 1.0).ceil() as i32 - y0).min(m.h as i32);
            for py in lo_y..hi_y {
                for px in lo_x..hi_x {
                    let (qx, qy) = ((px + x0) as f32 + 0.5 - ax, (py + y0) as f32 + 0.5 - ay);
                    let t = if len2 > 0.0 { ((qx * dx + qy * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                    let d = ((qx - t * dx).powi(2) + (qy - t * dy).powi(2)).sqrt();
                    let cov = (r - d + 0.5).clamp(0.0, 1.0);
                    if let Some(a) = m.a.get_mut(py as usize * m.w + px as usize) {
                        *a = a.max(cov);
                    }
                }
            }
        }
    }
}

/// Content bounds `[x0, y0, x1, y1]` of a layer in layer pixels (text box or shape box).
pub fn layer_local_bounds(spec: &LayerSpec) -> [f32; 4] {
    match &spec.content {
        LayerContent::Text(t) => text_layout(t).bounds,
        LayerContent::Shape(s) => match shape_path(s).bounds() {
            Some(b) => [b.0, b.1, b.2, b.3],
            None => [0.0; 4],
        },
        LayerContent::Media(m) => [-m.size.0 / 2.0, -m.size.1 / 2.0, m.size.0 / 2.0, m.size.1 / 2.0],
    }
}

/// The four corners of a layer's content box in graphic canvas pixels (selection boxes, hit
/// testing, alignment), clockwise from the top-left.
pub fn layer_quad(spec: &LayerSpec) -> [Vec2; 4] {
    let b = layer_local_bounds(spec);
    let m = layer_matrix(spec);
    [Vec2::new(b[0] as f64, b[1] as f64), Vec2::new(b[2] as f64, b[1] as f64), Vec2::new(b[2] as f64, b[3] as f64), Vec2::new(b[0] as f64, b[3] as f64)]
        .map(|p| m.apply(p))
}

/// A rendered layer: premultiplied linear RGBA at device position (`x`, `y`).
#[derive(Debug)]
pub struct LayerRaster {
    pub x: i32,
    pub y: i32,
    pub img: Image,
}

fn stroke_kind(k: u32) -> StrokeKind {
    match k {
        1 => StrokeKind::Center,
        2 => StrokeKind::Inner,
        _ => StrokeKind::Outer,
    }
}

fn bbox_of(m: &Xform, b: [f32; 4], pad: f32) -> [f32; 4] {
    let pts = [(b[0] - pad, b[1] - pad), (b[2] + pad, b[1] - pad), (b[0] - pad, b[3] + pad), (b[2] + pad, b[3] + pad)];
    let mut o = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for (x, y) in pts {
        let (a, c) = apply(m, x, y);
        o = [o[0].min(a), o[1].min(c), o[2].max(a), o[3].max(c)];
    }
    o
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Over-composite a two-stop gradient (from `c0` to `g.end`, across the layer box `lb`) through the
/// coverage `m`; `xf` maps layer → device pixels and (`x0`, `y0`) is the mask's device origin.
// ponytail: two stops, interpolated in linear light; a stop editor can come with N stops
fn over_mask_gradient(px: &mut [f32], m: &Mask, c0: [f32; 4], g: &assembly_project::graphic::Gradient, xf: &Xform, lb: [f32; 4], (x0, y0): (i32, i32)) {
    let det = xf[0] * xf[3] - xf[1] * xf[2];
    if m.w == 0 || det.abs() < 1e-12 {
        return;
    }
    // device → layer
    let inv = |x: f32, y: f32| {
        let (dx, dy) = (x - xf[4], y - xf[5]);
        ((xf[3] * dx - xf[2] * dy) / det, (-xf[1] * dx + xf[0] * dy) / det)
    };
    let (cx, cy) = ((lb[0] + lb[2]) / 2.0, (lb[1] + lb[3]) / 2.0);
    let (hw, hh) = (((lb[2] - lb[0]) / 2.0).max(1e-3), ((lb[3] - lb[1]) / 2.0).max(1e-3));
    let (ca, sa) = (g.angle.to_radians().cos(), g.angle.to_radians().sin());
    // half the box's extent along the direction, so the stops sit on the box edges
    let reach = (hw * ca.abs() + hh * sa.abs()).max(1e-3);
    let (a, b) = (premul_linear(c0), premul_linear(g.end));
    px.par_chunks_mut(4 * m.w).zip(m.a.par_chunks(m.w)).enumerate().for_each(|(j, (row, mrow))| {
        for (i, (p, &k)) in row.as_chunks_mut::<4>().0.iter_mut().zip(mrow).enumerate() {
            if k <= 0.0 {
                continue;
            }
            let (lx, ly) = inv(x0 as f32 + i as f32 + 0.5, y0 as f32 + j as f32 + 0.5);
            let (dx, dy) = (lx - cx, ly - cy);
            let t = if g.radial { ((dx / hw).powi(2) + (dy / hh).powi(2)).sqrt() } else { ((dx * ca + dy * sa) / reach + 1.0) / 2.0 }.clamp(0.0, 1.0);
            let c: [f32; 4] = std::array::from_fn(|n| a[n] + (b[n] - a[n]) * t);
            let q = 1.0 - c[3] * k;
            for n in 0..4 {
                p[n] = c[n] * k + p[n] * q;
            }
        }
    });
}

/// Multiply `m` by the same-size clip mask `c`.
fn clip_to(m: &mut Mask, c: &Mask) {
    m.a.iter_mut().zip(&c.a).for_each(|(a, k)| *a *= k);
}

/// Over-composite `c` (premultiplied) through `m` into `px` (premultiplied RGBA, same size).
fn over_mask(px: &mut [f32], m: &Mask, c: [f32; 4]) {
    if c[3] <= 0.0 || m.w == 0 {
        return;
    }
    px.par_chunks_mut(4 * m.w).zip(m.a.par_chunks(m.w)).for_each(|(row, mrow)| {
        for (p, &a) in row.as_chunks_mut::<4>().0.iter_mut().zip(mrow) {
            if a > 0.0 {
                let k = 1.0 - c[3] * a;
                for i in 0..4 {
                    p[i] = c[i] * a + p[i] * k;
                }
            }
        }
    });
}

/// Rasterise one layer with layer→device transform `m`, clipped to a `cw`×`ch` canvas.
pub fn raster_layer(spec: &LayerSpec, m: &Xform, cw: usize, ch: usize) -> Option<LayerRaster> {
    if !spec.enabled || spec.transform.opacity <= 0.0 {
        return None;
    }
    let s = xform_scale(m).max(1e-6);
    let ap = &spec.appearance;
    let text = match &spec.content {
        LayerContent::Text(t) => {
            let l = text_layout(t);
            if l.glyphs.is_empty() && l.underlines.is_empty() && ap.background.is_none() {
                return None;
            }
            Some(l)
        }
        LayerContent::Shape(_) => None,
        // drawn from its picture by `media_raster`
        LayerContent::Media(_) => return None,
    };
    let lb = match &text {
        Some(l) => l.bounds,
        None => layer_local_bounds(spec),
    };
    let shape = match &spec.content {
        LayerContent::Shape(sh) => Some(shape_path(sh).transformed(m)),
        _ => None,
    };
    // an open Pen path's strokes follow its line (the fill still closes it)
    let open_line = match &spec.content {
        LayerContent::Shape(sh) if sh.shape == 3 && !sh.closed && sh.points.len() >= 2 => shape.clone(),
        _ => None,
    };
    let stroke_out = ap
        .strokes
        .iter()
        .map(|(_, w, k)| {
            if *k == 2 {
                0.0
            } else if *k == 1 {
                w / 2.0
            } else {
                *w
            }
        })
        .fold(0.0f32, f32::max)
        * if ap.join == 0 { ap.miter_limit.max(1.0) } else { 1.0 };
    let overhang = text.as_ref().map_or(0.0, |l| l.glyphs.iter().map(|g| g.size).fold(0.0f32, f32::max) * 0.35);
    let mut bb = bbox_of(m, lb, overhang + stroke_out + 2.0 / s);
    if let Some((_, pad, _)) = ap.background {
        bb = union(bb, bbox_of(m, lb, pad + 1.0 / s));
    }
    let mut shadow_dev = (0.0f32, 0.0f32);
    if let Some(sh) = &ap.shadow {
        // the offset is in layer space, so it turns and scales with the layer
        shadow_dev = (m[0] * sh.offset.0 + m[2] * sh.offset.1, m[1] * sh.offset.0 + m[3] * sh.offset.1);
        let grow = (sh.size + sh.blur) * s + 2.0;
        bb = union(bb, [bb[0] + shadow_dev.0 - grow, bb[1] + shadow_dev.1 - grow, bb[2] + shadow_dev.0 + grow, bb[3] + shadow_dev.1 + grow]);
    }
    // clip to the canvas, keeping enough margin for blur to read content just outside it
    let margin = ap.shadow.as_ref().map_or(2.0, |sh| (sh.blur + sh.size) * s + shadow_dev.0.abs().max(shadow_dev.1.abs()) + 2.0);
    let x0 = bb[0].floor().max(-margin) as i32;
    let y0 = bb[1].floor().max(-margin) as i32;
    let x1 = bb[2].ceil().min(cw as f32 + margin) as i32;
    let y1 = bb[3].ceil().min(ch as f32 + margin) as i32;
    if x1 <= x0 || y1 <= y0 || x1 <= 0 || y1 <= 0 || x0 >= cw as i32 || y0 >= ch as i32 {
        return None;
    }
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    if w * h > 64 << 20 {
        return None;
    }
    let mut cover = Mask::new(w, h);
    if let Some(l) = &text {
        render::draw(l, m, &mut cover, (x0, y0));
    }
    // a paragraph box with a height hides the text outside it
    let clip = match &spec.content {
        LayerContent::Text(t) if text_box_height(t).is_some() => {
            let mut cm = Mask::new(w, h);
            fill_into(&assembly_text::Path::round_rect(lb[0], lb[1], lb[2], lb[3], 0.0).transformed(m), &mut cm, -x0 as f32, -y0 as f32);
            clip_to(&mut cover, &cm);
            Some(cm)
        }
        _ => None,
    };
    if let Some(p) = &shape {
        fill_into(p, &mut cover, -x0 as f32, -y0 as f32);
    }
    // GFX-011: round joins (and round caps) come from the distance field as before; miter / bevel
    // joins and butt / square caps from the vector outline
    let join = [Join::Miter, Join::Round, Join::Bevel].get(ap.join as usize).copied().unwrap_or(Join::Round);
    let cap = [Cap::Butt, Cap::Round, Cap::Square].get(ap.cap as usize).copied().unwrap_or(Cap::Round);
    let outline = (join != Join::Round || (open_line.is_some() && cap != Cap::Round)).then(|| match (&text, &shape) {
        (Some(l), _) => render::layout_path(l, m),
        (_, Some(p)) => p.clone(),
        _ => assembly_text::Path::new(),
    });
    let band = |o: &assembly_text::Path, width: f32, closed: bool| {
        let mut sm = Mask::new(w, h);
        fill_into(&stroke_outline(o, width, join, cap, ap.miter_limit, closed), &mut sm, -x0 as f32, -y0 as f32);
        sm
    };
    let mut strokes: Vec<(Mask, [f32; 4])> = ap
        .strokes
        .iter()
        .map(|(c, sw, k)| match (&open_line, &outline) {
            (Some(_), Some(o)) => (band(o, sw * s, false), *c),
            (Some(line), None) => {
                let mut sm = Mask::new(w, h);
                stroke_line(line, sw * s, &mut sm, (x0, y0));
                (sm, *c)
            }
            (None, Some(o)) => {
                let mut sm = band(o, sw * s * if *k == 1 { 1.0 } else { 2.0 }, true);
                match k {
                    1 => {}
                    2 => sm.a.iter_mut().zip(&cover.a).for_each(|(a, c)| *a = a.min(*c)),
                    _ => sm.max_with(&cover),
                }
                (sm, *c)
            }
            (None, None) => (mask::stroke(&cover, sw * s, stroke_kind(*k)), *c),
        })
        .collect();
    if let Some(cm) = &clip {
        strokes.iter_mut().for_each(|(sm, _)| clip_to(sm, cm));
    }
    let bg = ap.background.map(|(c, pad, r)| {
        let p = assembly_text::Path::round_rect(lb[0] - pad, lb[1] - pad, lb[2] + pad, lb[3] + pad, r).transformed(m);
        let mut bm = Mask::new(w, h);
        fill_into(&p, &mut bm, -x0 as f32, -y0 as f32);
        (bm, c)
    });
    let mut px = vec![0.0f32; w * h * 4];
    if let Some(sh) = &ap.shadow {
        let mut u = if ap.fill.is_some() { cover.clone() } else { Mask::new(w, h) };
        for (sm, _) in &strokes {
            u.max_with(sm);
        }
        if let Some((bm, _)) = &bg {
            u.max_with(bm);
        }
        if sh.size > 0.0 {
            u = mask::stroke(&u, sh.size * s, StrokeKind::Outer);
        }
        let u = mask::offset(&u, shadow_dev.0.round() as i32, shadow_dev.1.round() as i32);
        let u = mask::blur(&u, sh.blur * s / 3.0);
        over_mask(&mut px, &u, premul_linear(sh.color));
    }
    if let Some((bm, c)) = &bg {
        over_mask(&mut px, bm, premul_linear(*c));
    }
    // outer strokes sit under the fill; centre and inner strokes are drawn over it
    let outer = |k: u32| open_line.is_none() && k != 1 && k != 2;
    for ((sm, c), (_, _, k)) in strokes.iter().zip(&ap.strokes).rev() {
        if outer(*k) {
            over_mask(&mut px, sm, premul_linear(*c));
        }
    }
    if let Some(c) = ap.fill {
        // per-character fills: each style run with its own colour is drawn on its own
        let run_fills: Vec<Option<[f32; 4]>> = match &spec.content {
            LayerContent::Text(t) => t.runs.iter().map(|(_, s)| s.fill).collect(),
            _ => Vec::new(),
        };
        match &text {
            _ if ap.gradient.is_some() && !run_fills.iter().any(Option::is_some) => {
                if let Some(g) = &ap.gradient {
                    over_mask_gradient(&mut px, &cover, c, g, m, lb, (x0, y0));
                }
            }
            Some(l) if run_fills.iter().any(Option::is_some) => {
                let mut groups: Vec<([f32; 4], Vec<u16>)> = Vec::new();
                for r in 0..=run_fills.len() {
                    let col = if r == 0 { c } else { run_fills[r - 1].unwrap_or(c) };
                    match groups.iter_mut().find(|g| g.0 == col) {
                        Some(g) => g.1.push(r as u16),
                        None => groups.push((col, vec![r as u16])),
                    }
                }
                for (col, runs) in groups {
                    let mut m_run = Mask::new(w, h);
                    for r in runs {
                        render::draw_run(l, m, &mut m_run, (x0, y0), Some(r));
                    }
                    if let Some(cm) = &clip {
                        clip_to(&mut m_run, cm);
                    }
                    over_mask(&mut px, &m_run, premul_linear(col));
                }
            }
            _ => over_mask(&mut px, &cover, premul_linear(c)),
        }
    }
    for ((sm, c), (_, _, k)) in strokes.iter().zip(&ap.strokes).rev() {
        if !outer(*k) {
            over_mask(&mut px, sm, premul_linear(*c));
        }
    }
    let op = spec.transform.opacity;
    if op < 1.0 {
        px.iter_mut().for_each(|v| *v *= op);
    }
    Some(LayerRaster { x: x0, y: y0, img: Image { w, h, px } })
}

type Cache = Mutex<HashMap<u64, (u64, Option<Arc<LayerRaster>>)>>;

fn raster_cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// [`raster_layer`] through a small cache (static titles re-composite without re-rasterising).
pub fn raster_layer_cached(spec: &LayerSpec, m: &Xform, cw: usize, ch: usize) -> Option<Arc<LayerRaster>> {
    let mut hs = std::collections::hash_map::DefaultHasher::new();
    format!("{spec:?}").hash(&mut hs);
    m.iter().for_each(|v| v.to_bits().hash(&mut hs));
    (cw, ch).hash(&mut hs);
    let key = hs.finish();
    static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = CLOCK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(e) = raster_cache().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&key) {
        e.0 = now;
        return e.1.clone();
    }
    let r = raster_layer(spec, m, cw, ch).map(Arc::new);
    let mut c = raster_cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 96
        && let Some(k) = c.iter().min_by_key(|(_, v)| v.0).map(|(k, _)| *k)
    {
        c.remove(&k);
    }
    c.insert(key, (now, r.clone()));
    r
}

/// Over-composite a raster at (`r.x` + `dx`, `r.y` + `dy`) onto `img`.
/// A shown layer's "Mask with Text / Shape" (Some(invert)); a hidden mask layer masks nothing.
fn layer_mask(spec: &LayerSpec) -> Option<bool> {
    spec.appearance.mask.filter(|_| spec.enabled)
}

/// GFX-055: keep what is already in `img` only where the mask layer `r` has coverage (or only
/// where it has none, `invert`). An empty mask (`None`) clears everything (keeps all, inverted).
fn mask_with_raster(img: &mut Image, r: Option<&LayerRaster>, dx: i32, dy: i32, invert: bool) {
    let iw = img.w;
    img.px.par_chunks_mut(iw * 4).enumerate().for_each(|(y, row)| {
        for x in 0..iw {
            let c = r.map_or(0.0, |r| {
                let (sx, sy) = (x as i32 - r.x - dx, y as i32 - r.y - dy);
                if sx < 0 || sy < 0 || sx as usize >= r.img.w || sy as usize >= r.img.h {
                    0.0
                } else {
                    r.img.px.get((sy as usize * r.img.w + sx as usize) * 4 + 3).copied().unwrap_or(0.0)
                }
            });
            let k = if invert { 1.0 - c } else { c }.clamp(0.0, 1.0);
            row[x * 4..x * 4 + 4].iter_mut().for_each(|v| *v *= k);
        }
    });
}

pub fn composite_raster(img: &mut Image, r: &LayerRaster, dx: i32, dy: i32) {
    let (rx, ry) = (r.x + dx, r.y + dy);
    let (w, h) = (img.w as i32, img.h as i32);
    let ys = ry.max(0)..(ry + r.img.h as i32).min(h);
    let xs = rx.max(0)..(rx + r.img.w as i32).min(w);
    if ys.is_empty() || xs.is_empty() {
        return;
    }
    let iw = img.w;
    img.px[ys.start as usize * iw * 4..ys.end as usize * iw * 4].par_chunks_mut(iw * 4).enumerate().for_each(|(row_i, row)| {
        let sy = (ys.start + row_i as i32 - ry) as usize;
        for x in xs.clone() {
            let si = (sy * r.img.w + (x - rx) as usize) * 4;
            let s = &r.img.px[si..si + 4];
            if s[3] <= 0.0 {
                continue;
            }
            let d = &mut row[x as usize * 4..x as usize * 4 + 4];
            let k = 1.0 - s[3];
            for c in 0..4 {
                d[c] = s[c] + d[c] * k;
            }
        }
    });
}

/// Axis-aligned bounds `[x0, y0, x1, y1]` of a layer's content box in canvas pixels.
pub fn layer_bounds(spec: &LayerSpec) -> [f64; 4] {
    let q = layer_quad(spec);
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in q {
        b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
    }
    b
}

/// Resolve responsive pins of evaluated layers in place: pinned layers move, shapes pinned on
/// opposite edges resize.
pub fn apply_pins(specs: &mut [LayerSpec], canvas: (u32, u32)) {
    if !specs.iter().any(|s| s.pin.is_some()) {
        return;
    }
    let nodes: Vec<PinNode> = specs
        .iter()
        .map(|s| PinNode { uid: s.uid, pin: s.pin.clone(), bounds: layer_bounds(s), resizable: matches!(s.content, LayerContent::Shape(_)) })
        .collect();
    let out = resolve_pins(&nodes, [0.0, 0.0, canvas.0 as f64, canvas.1 as f64]);
    for ((s, n), b) in specs.iter_mut().zip(&nodes).zip(out) {
        if b == n.bounds {
            continue;
        }
        let (ow, oh) = (n.bounds[2] - n.bounds[0], n.bounds[3] - n.bounds[1]);
        let (nw, nh) = (b[2] - b[0], b[3] - b[1]);
        if let LayerContent::Shape(sh) = &mut s.content {
            let kx = if ow > 1e-9 { nw / ow } else { 1.0 };
            let ky = if oh > 1e-9 { nh / oh } else { 1.0 };
            if (kx - 1.0).abs() > 1e-12 || (ky - 1.0).abs() > 1e-12 {
                sh.size = ((sh.size.0 as f64 * kx) as f32, (sh.size.1 as f64 * ky) as f32);
                sh.points.iter_mut().for_each(|p| *p = [(p[0] as f64 * kx) as f32, (p[1] as f64 * ky) as f32]);
                sh.handles.iter_mut().for_each(|p| *p = [(p[0] as f64 * kx) as f32, (p[1] as f64 * ky) as f32]);
            }
        }
        let now = layer_bounds(s);
        s.transform.position = Vec2::new(s.transform.position.x + b[0] - now[0], s.transform.position.y + b[1] - now[1]);
    }
}

/// Evaluated layers of a graphic clip's effect list at clip time `t`, in paint order, with pins
/// resolved.
pub fn graphic_specs(effects: &[EffectInstance], t: Tick, canvas: (u32, u32)) -> Vec<LayerSpec> {
    let mut v: Vec<LayerSpec> = effects.iter().filter(|e| assembly_project::graphic::is_layer(e)).filter_map(|e| eval_layer(e, t, canvas)).collect();
    apply_pins(&mut v, canvas);
    v
}

/// The media time at which a graphic clip's layers are read at media time `mt` (Responsive Design
/// – Time), and the clip-relative time and clip length (media time) for rolls.
pub fn graphic_time(item: &TrackItem, mt: Tick) -> (Tick, Tick, Tick) {
    let u = mt - item.source_in;
    let d = Tick((item.duration.0 as f64 * item.speed.abs().max(1e-9)).round() as i64);
    let t = match item.graphic.as_deref() {
        Some(m) if m.has_responsive_time() => remap_time(m, u, d),
        _ => mt,
    };
    (t, u, d)
}

/// Union of the layers' bounds (with background padding) for rolls and crawls.
fn content_bounds(specs: &[LayerSpec]) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    for s in specs.iter().filter(|s| s.enabled) {
        let mut lb = layer_bounds(s);
        if let Some((_, pad, _)) = s.appearance.background {
            let k = s.transform.scale.x.abs().max(s.transform.scale.y.abs());
            let p = pad as f64 * k;
            lb = [lb[0] - p, lb[1] - p, lb[2] + p, lb[3] + p];
        }
        b = Some(match b {
            Some(a) => [a[0].min(lb[0]), a[1].min(lb[1]), a[2].max(lb[2]), a[3].max(lb[3])],
            None => lb,
        });
    }
    b
}

/// A graphic clip's layers at media time `mt` as shown: `(effect index, layer)` in paint order,
/// with Responsive Design – Time, pins and the roll / crawl offset applied. Includes hidden
/// layers (their `enabled` is false).
pub fn item_layer_specs(item: &TrackItem, mt: Tick, canvas: (u32, u32)) -> Vec<(usize, LayerSpec)> {
    let (t, u, d) = graphic_time(item, mt);
    let mut idx = Vec::new();
    let mut specs = Vec::new();
    for (i, e) in item.effects.iter().enumerate() {
        if assembly_project::graphic::is_layer(e)
            && let Some(s) = eval_layer(e, t, canvas)
        {
            idx.push(i);
            specs.push(s);
        }
    }
    apply_pins(&mut specs, canvas);
    if let Some(meta) = item.graphic.as_deref() {
        apply_roll(meta, &mut specs, u, d, canvas);
    }
    idx.into_iter().zip(specs).collect()
}

/// Move every layer by the roll / crawl offset at clip time `u` of a clip `d` long.
pub fn apply_roll(meta: &GraphicMeta, specs: &mut [LayerSpec], u: Tick, d: Tick, canvas: (u32, u32)) {
    if meta.roll.mode == assembly_project::RollMode::Off {
        return;
    }
    let Some(cb) = content_bounds(specs) else { return };
    let (dx, dy) = roll_offset(&meta.roll, u, d, canvas, cb);
    for s in specs.iter_mut() {
        s.transform.position = Vec2::new(s.transform.position.x + dx, s.transform.position.y + dy);
    }
}

/// GFX-056: a media layer's picture placed with layer → device transform `m` (layer pixels
/// centred on the origin), clipped to a `cw`×`ch` canvas, at the layer's opacity. The picture is
/// read at time `t` (the graphic's media time: a video layer plays from the graphic's start).
fn media_raster(spec: &LayerSpec, mp: &MediaProps, t: Tick, m: &Affine, cw: usize, ch: usize, media: &MediaFrames) -> Option<LayerRaster> {
    if !spec.enabled || spec.transform.opacity <= 0.0 || mp.size.0 <= 0.0 || mp.size.1 <= 0.0 {
        return None;
    }
    let q = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| m.apply(Vec2::new(x * mp.size.0 as f64 / 2.0, y * mp.size.1 as f64 / 2.0)));
    let x0 = q.iter().map(|p| p.x).fold(f64::MAX, f64::min).floor().max(0.0) as i32;
    let y0 = q.iter().map(|p| p.y).fold(f64::MAX, f64::min).floor().max(0.0) as i32;
    let x1 = (q.iter().map(|p| p.x).fold(f64::MIN, f64::max).ceil() as i32).min(cw as i32);
    let y1 = (q.iter().map(|p| p.y).fold(f64::MIN, f64::max).ceil() as i32).min(ch as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // request the picture at about the size it is shown (never above full size)
    let lin = (m.a * m.a + m.b * m.b).sqrt().max((m.c * m.c + m.d * m.d).sqrt());
    let pic = media(mp.item, t, lin.clamp(1.0 / 64.0, 1.0) as f32)?;
    if pic.w == 0 || pic.h == 0 {
        return None;
    }
    // picture px → layer px (stretched over the layer box) → device px → raster px
    let to = Affine::translate(-x0 as f64, -y0 as f64)
        .then_apply(m)
        .then_apply(&Affine::translate(-mp.size.0 as f64 / 2.0, -mp.size.1 as f64 / 2.0))
        .then_apply(&Affine::scale(mp.size.0 as f64 / pic.w as f64, mp.size.1 as f64 / pic.h as f64));
    let mut img = pic.transformed((x1 - x0) as usize, (y1 - y0) as usize, &to);
    let op = spec.transform.opacity;
    if op < 1.0 {
        img.px.iter_mut().for_each(|v| *v *= op);
    }
    Some(LayerRaster { x: x0, y: y0, img })
}

/// A layer's raster: vector layers through the cache, media layers from their picture.
fn layer_raster(spec: &LayerSpec, t: Tick, m: &Affine, cw: usize, ch: usize, media: &MediaFrames) -> Option<Arc<LayerRaster>> {
    let lm = m.then_apply(&layer_matrix(spec));
    match &spec.content {
        LayerContent::Media(mp) => media_raster(spec, mp, t, &lm, cw, ch, media).map(Arc::new),
        _ => raster_layer_cached(spec, &xform(&lm), cw, ch),
    }
}

/// Draw all layers of a graphic clip at media time `mt` onto `out`; `m` maps graphic canvas
/// pixels to `out` pixels. Media layers draw nothing (see [`render_graphic_with`]).
pub fn render_graphic(item: &TrackItem, mt: Tick, canvas: (u32, u32), m: &Affine, out: &mut Image) {
    render_graphic_with(item, mt, canvas, m, out, &no_media);
}

/// [`render_graphic`] with media layers' pictures from `media` (GFX-056).
pub fn render_graphic_with(item: &TrackItem, mt: Tick, canvas: (u32, u32), m: &Affine, out: &mut Image, media: &MediaFrames) {
    let (t, _, _) = graphic_time(item, mt);
    let specs: Vec<LayerSpec> = item_layer_specs(item, mt, canvas).into_iter().map(|(_, s)| s).collect();
    draw_specs(&specs, t, m, out, media);
}

/// Draw a graphic's layers (an effect list, without clip settings) at time `t` onto `out`.
pub fn render_graphic_layers(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), m: &Affine, out: &mut Image) {
    render_graphic_layers_with(effects, t, canvas, m, out, &no_media);
}

/// [`render_graphic_layers`] with media layers' pictures from `media`.
pub fn render_graphic_layers_with(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), m: &Affine, out: &mut Image, media: &MediaFrames) {
    draw_specs(&graphic_specs(effects, t, canvas), t, m, out, media);
}

fn draw_specs(specs: &[LayerSpec], t: Tick, m: &Affine, out: &mut Image, media: &MediaFrames) {
    for spec in specs {
        match (layer_raster(spec, t, m, out.w, out.h, media), layer_mask(spec)) {
            (r, Some(invert)) => mask_with_raster(out, r.as_deref(), 0, 0, invert),
            (Some(r), None) => composite_raster(out, &r, 0, 0),
            (None, None) => {}
        }
    }
}

/// All layers composed into one tight image (for the GPU plan): `(image, x, y)` in output pixels.
/// Media layers draw nothing (see [`render_graphic_tight_with`]).
pub fn render_graphic_tight(item: &TrackItem, mt: Tick, canvas: (u32, u32), m: &Affine, w: usize, h: usize) -> Option<(Image, i32, i32)> {
    render_graphic_tight_with(item, mt, canvas, m, w, h, &no_media)
}

/// [`render_graphic_tight`] with media layers' pictures from `media` (GFX-056).
pub fn render_graphic_tight_with(
    item: &TrackItem,
    mt: Tick,
    canvas: (u32, u32),
    m: &Affine,
    w: usize,
    h: usize,
    media: &MediaFrames,
) -> Option<(Image, i32, i32)> {
    let (t, _, _) = graphic_time(item, mt);
    let layers: Vec<(Option<Arc<LayerRaster>>, Option<bool>)> =
        item_layer_specs(item, mt, canvas).iter().map(|(_, spec)| (layer_raster(spec, t, m, w, h, media), layer_mask(spec))).collect();
    // the box covers the drawn layers only (masks cut inside it)
    let rasters: Vec<&Arc<LayerRaster>> = layers.iter().filter(|(_, mk)| mk.is_none()).filter_map(|(r, _)| r.as_ref()).collect();
    let x0 = rasters.iter().map(|r| r.x).min()?.max(0);
    let y0 = rasters.iter().map(|r| r.y).min()?.max(0);
    let x1 = rasters.iter().map(|r| r.x + r.img.w as i32).max()?.min(w as i32);
    let y1 = rasters.iter().map(|r| r.y + r.img.h as i32).max()?.min(h as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut img = Image::new((x1 - x0) as usize, (y1 - y0) as usize);
    for (r, mk) in &layers {
        match (r, mk) {
            (r, Some(invert)) => mask_with_raster(&mut img, r.as_deref(), -x0, -y0, *invert),
            (Some(r), None) => composite_raster(&mut img, r, -x0, -y0),
            (None, None) => {}
        }
    }
    Some((img, x0, y0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::graphic::{new_shape_layer, new_text_layer};
    use assembly_project::{ParamValue, find_effect};

    fn set(e: &mut EffectInstance, k: &str, v: ParamValue) {
        e.params.get_mut(k).unwrap_or_else(|| panic!("{k}")).value = v;
    }

    /// A 5 s graphic clip holding `layers` (canvas 400×300 at 25 fps).
    fn graphic_item(layers: Vec<EffectInstance>) -> TrackItem {
        let mut p = assembly_project::Project::new("t");
        let rate = assembly_time::FrameRate::FPS_25;
        let g = p.add_item("G", assembly_project::Label::Rose, assembly_project::ItemKind::Graphic { width: 400, height: 300, rate }, None);
        let mut it = p
            .make_track_item(g, assembly_project::TrackKind::Video, Tick::ZERO, assembly_time::TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(5.0)), rate)
            .unwrap();
        it.effects.extend(layers);
        it
    }

    fn ink_box(img: &Image) -> Option<[usize; 4]> {
        let mut b: Option<[usize; 4]> = None;
        for y in 0..img.h {
            for x in 0..img.w {
                if img.get(x, y)[3] > 0.5 {
                    b = Some(match b {
                        Some(a) => [a[0].min(x), a[1].min(y), a[2].max(x), a[3].max(y)],
                        None => [x, y, x, y],
                    });
                }
            }
        }
        b
    }

    #[test]
    fn pen_path_handles_make_curves() {
        use assembly_project::graphic::ShapeProps;
        let sq = vec![[-50.0, -50.0], [50.0, -50.0], [50.0, 50.0], [-50.0, 50.0]];
        let shape =
            |handles: Vec<[f32; 2]>| ShapeProps { shape: 3, size: (100.0, 100.0), sides: 6, corner_radius: 0.0, points: sq.clone(), handles, closed: true };
        // no handles: the polygon
        assert_eq!(shape_path(&shape(vec![])).bounds(), Some((-50.0, -50.0, 50.0, 50.0)));
        // the top edge bulges up: out handle of point 0 and in handle of point 1 pull upwards
        let mut h = vec![[0.0, 0.0]; 8];
        h[1] = [30.0, -40.0];
        h[2] = [-30.0, -40.0];
        let b = shape_path(&shape(h)).bounds().unwrap_or_default();
        assert!(b.1 < -75.0 && b.1 > -95.0, "curve reaches up to 3/4 of the handle height: {b:?}");
        assert_eq!((b.0, b.2, b.3), (-50.0, 50.0, 50.0), "other sides stay straight: {b:?}");
    }
    #[test]
    fn superscript_and_subscript_shrink_and_shift_characters() {
        use assembly_project::graphic_design::{CharStyle, LayerExtra, StyleRun};
        let ink = |e: &EffectInstance| {
            let mut img = Image::new(400, 200);
            render_graphic_layers(std::slice::from_ref(e), Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
            ink_box(&img).unwrap()
        };
        let mut e = new_text_layer("H", Vec2::new(20.0, 120.0), 60.0);
        let plain = ink(&e);
        let h = (plain[3] - plain[1]) as f32;
        for (script, raised) in [(1u32, true), (2, false)] {
            set(&mut e, "script", ParamValue::Choice(script));
            let b = ink(&e);
            let bh = (b[3] - b[1]) as f32;
            assert!((bh / h - 0.583).abs() < 0.06, "58.3 % size: {plain:?} {b:?}");
            // raised / dropped by a third of the font size (60 px → 20 px) from the plain baseline
            let shift = plain[3] as f32 - b[3] as f32;
            assert!((shift - if raised { 20.0 } else { -20.0 }).abs() <= 1.5, "script {script}: shift {shift}");
        }
        // a character run: "H2" with a subscript 2 keeps the H as is
        set(&mut e, "script", ParamValue::Choice(0));
        set(&mut e, "text", ParamValue::Text("HH".into()));
        let two = ink(&e);
        let sub = CharStyle { script: Some(2), ..Default::default() };
        e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 1, end: 2, style: sub }], ..Default::default() }));
        let b = ink(&e);
        assert_eq!(b[1], two[1], "the first H keeps its top");
        assert!(b[3] >= two[3] + 18, "the second H drops below the baseline: {two:?} {b:?}");
        assert!(b[2] + 10 < two[2], "the subscript H is narrower");
    }
    #[test]
    fn manual_kerning_moves_the_characters_after_the_pair() {
        // GFX-049: kern +500 / −200 (1/1000 em) on the first of "HHH" at 60 px moves the 2nd and
        // 3rd H by 30 / −12 px; the first H stays
        use assembly_project::graphic_design::{CharStyle, LayerExtra, StyleRun};
        let ink = |e: &EffectInstance| {
            let mut img = Image::new(400, 200);
            render_graphic_layers(std::slice::from_ref(e), Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
            ink_box(&img).unwrap()
        };
        let mut e = new_text_layer("HHH", Vec2::new(20.0, 120.0), 60.0);
        let plain = ink(&e);
        for (kern, moved) in [(500.0f32, 30i64), (-200.0, -12)] {
            let k = CharStyle { kern: Some(kern), ..Default::default() };
            e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 0, end: 1, style: k }], ..Default::default() }));
            let b = ink(&e);
            assert_eq!(b[0], plain[0], "the first H stays");
            assert!((b[2] as i64 - plain[2] as i64 - moved).abs() <= 1, "kern {kern}: {plain:?} {b:?}");
        }
    }

    #[test]
    fn per_character_fill_and_size() {
        use assembly_project::graphic_design::{CharStyle, LayerExtra, StyleRun};
        let mut e = new_text_layer("AAAA", Vec2::new(20.0, 100.0), 60.0);
        set(&mut e, "fill_color", ParamValue::Color([1.0, 1.0, 1.0, 1.0]));
        let red = CharStyle { fill: Some([1.0, 0.0, 0.0, 1.0]), ..Default::default() };
        e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 2, end: 4, style: red }], ..Default::default() }));
        let mut img = Image::new(400, 200);
        render_graphic_layers(&[e.clone()], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
        let l = text_layout(match &eval_layer(&e, Tick::ZERO, (400, 200)).unwrap().content {
            LayerContent::Text(t) => t,
            _ => unreachable!(),
        });
        let split = 20.0 + l.caret(2).0;
        let (mut white, mut red_px) = (0, 0);
        for y in 0..200 {
            for x in 0..400 {
                let p = img.get(x, y);
                if p[3] > 0.9 {
                    if p[1] > 0.9 {
                        white += 1;
                        assert!((x as f32) < split + 1.0, "white only in the first half at {x}");
                    } else if p[0] > 0.9 && p[1] < 0.05 {
                        red_px += 1;
                        assert!((x as f32) > split - 1.0, "red only in the second half at {x}");
                    }
                }
            }
        }
        assert!(white > 200 && red_px > 200, "{white} {red_px}");
        // a bigger run is taller and sits on the same baseline
        let big = CharStyle { size: Some(120.0), ..Default::default() };
        e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 3, end: 4, style: big }], ..Default::default() }));
        let mut img2 = Image::new(400, 200);
        render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img2);
        let (b1, b2) = (ink_box(&img).unwrap(), ink_box(&img2).unwrap());
        assert!(b2[1] + 30 < b1[1], "the big letter rises higher: {b1:?} {b2:?}");
        assert!(b2[3].abs_diff(b1[3]) <= 1, "same baseline: {b1:?} {b2:?}");
    }

    #[test]
    fn pinned_box_follows_text_growth() {
        use assembly_project::graphic_design::{LayerExtra, Pin, PinTarget};
        let mut t = new_text_layer("Hi", Vec2::new(50.0, 100.0), 40.0);
        t.layer = Some(Box::new(LayerExtra { uid: 1, ..Default::default() }));
        let mut bx = new_shape_layer(0, Vec2::new(60.0, 90.0), Vec2::new(40.0, 40.0), vec![]);
        let tb = layer_bounds(&eval_layer(&t, Tick::ZERO, (400, 300)).unwrap());
        let padded = [tb[0] - 10.0, tb[1] - 10.0, tb[2] + 10.0, tb[3] + 10.0];
        let pin = Pin::new(PinTarget::Layer(1), [true; 4], padded, tb);
        bx.layer = Some(Box::new(LayerExtra { uid: 2, pin: Some(pin), ..Default::default() }));
        for text in ["Hi", "Hello there, world"] {
            set(&mut t, "text", ParamValue::Text(text.into()));
            let specs = graphic_specs(&[bx.clone(), t.clone()], Tick::ZERO, (400, 300));
            let (b, tt) = (layer_bounds(&specs[0]), layer_bounds(&specs[1]));
            for k in 0..4 {
                let want = tt[k] + if k < 2 { -10.0 } else { 10.0 };
                assert!((b[k] - want).abs() < 1e-3, "{text}: edge {k}: {b:?} vs {tt:?}");
            }
        }
    }

    #[test]
    fn roll_moves_the_whole_graphic() {
        use assembly_project::graphic_design::{GraphicMeta, Roll, RollMode};
        let e = new_shape_layer(0, Vec2::new(200.0, 150.0), Vec2::new(100.0, 100.0), vec![]);
        let mut item = graphic_item(vec![e]);
        item.graphic = Some(Box::new(GraphicMeta {
            roll: Roll { mode: RollMode::Roll, start_off_screen: true, end_off_screen: true, ..Default::default() },
            ..Default::default()
        }));
        let at = |item: &TrackItem, s: f64| {
            let sp = item_layer_specs(item, Tick::from_seconds_f64(s), (400, 300));
            layer_bounds(&sp[0].1)
        };
        // the box (y 100..200) starts with its top at the frame bottom and ends above the frame
        assert!((at(&item, 0.0)[1] - 300.0).abs() < 1e-6);
        assert!(at(&item, 5.0)[3].abs() < 1e-6);
        // half way: offset (200 + (-200)) / 2 = 0 → back where it was laid out
        assert!((at(&item, 2.5)[1] - 100.0).abs() < 1e-6, "{:?}", at(&item, 2.5));
        let mut img = Image::new(400, 300);
        render_graphic(&item, Tick::from_seconds_f64(2.5), (400, 300), &Affine::IDENTITY, &mut img);
        assert!(img.get(200, 150)[3] > 0.9, "centre at mid-roll");
        let mut img0 = Image::new(400, 300);
        render_graphic(&item, Tick::ZERO, (400, 300), &Affine::IDENTITY, &mut img0);
        assert!(ink_box(&img0).is_none(), "off screen at the start");
    }

    #[test]
    fn linear_and_radial_gradient_fills() {
        let shape = |kind: u32, angle: f64| {
            let mut e = new_shape_layer(0, Vec2::new(200.0, 150.0), Vec2::new(200.0, 100.0), vec![]);
            set(&mut e, "fill_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
            set(&mut e, "fill_type", ParamValue::Choice(kind));
            set(&mut e, "fill_color2", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
            set(&mut e, "gradient_angle", ParamValue::Float(angle));
            let mut img = Image::new(400, 300);
            render_graphic_layers(&[e], Tick::ZERO, (400, 300), &Affine::IDENTITY, &mut img);
            img
        };
        // left → right: red at the left edge, blue at the right, both in the middle
        let l = shape(1, 0.0);
        let (left, right, mid) = (l.get(102, 150), l.get(297, 150), l.get(200, 150));
        assert!(left[0] > 0.9 && left[2] < 0.05, "{left:?}");
        assert!(right[2] > 0.9 && right[0] < 0.05, "{right:?}");
        assert!(mid[0] > 0.1 && mid[2] > 0.1, "{mid:?}");
        // 90°: top → bottom
        let v = shape(1, 90.0);
        assert!(v.get(200, 102)[0] > 0.9 && v.get(200, 197)[2] > 0.9);
        // radial: start colour in the centre, end colour at the edge
        let r = shape(2, 0.0);
        assert!(r.get(200, 150)[0] > 0.95 && r.get(299, 150)[2] > 0.9, "{:?} {:?}", r.get(200, 150), r.get(299, 150));
        // solid is unchanged
        let s = shape(0, 0.0);
        assert!(s.get(102, 150)[0] > 0.99 && s.get(297, 150)[0] > 0.99);
    }

    #[test]
    fn paragraph_box_height_clips_and_aligns_vertically() {
        let boxed = |text: &str, valign: u32| {
            let mut e = new_text_layer(text, Vec2::new(50.0, 50.0), 40.0);
            set(&mut e, "box_width", ParamValue::Float(300.0));
            set(&mut e, "box_height", ParamValue::Float(100.0));
            set(&mut e, "valign", ParamValue::Choice(valign));
            let mut img = Image::new(400, 300);
            render_graphic_layers(&[e], Tick::ZERO, (400, 300), &Affine::IDENTITY, &mut img);
            ink_box(&img).unwrap()
        };
        // six lines overflow the 100 px box: nothing is drawn outside it
        let over = boxed("A\nB\nC\nD\nE\nF", 0);
        assert!(over[1] >= 50 && over[3] < 150 && over[3] > 130, "{over:?}");
        // one line at the top / centre / bottom of the box
        let (top, mid, bot) = (boxed("H", 0), boxed("H", 1), boxed("H", 2));
        assert!(top[1] < 70, "{top:?}");
        assert!(bot[3] > 135 && bot[3] < 150, "{bot:?}");
        let c = (mid[1] + mid[3]) / 2;
        assert!(c > 85 && c < 115, "{mid:?}");
        // the box is the layer's bounds (selection box / background)
        let mut e = new_text_layer("H", Vec2::new(50.0, 50.0), 40.0);
        set(&mut e, "box_width", ParamValue::Float(300.0));
        set(&mut e, "box_height", ParamValue::Float(100.0));
        let spec = eval_layer(&e, Tick::ZERO, (400, 300)).unwrap();
        assert_eq!(layer_local_bounds(&spec), [0.0, 0.0, 300.0, 100.0]);
    }

    #[test]
    fn text_layer_renders_white_text_at_position() {
        let e = new_text_layer("HELLO", Vec2::new(100.0, 150.0), 60.0);
        let mut img = Image::new(400, 200);
        render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
        let ink: Vec<(usize, usize)> = (0..200).flat_map(|y| (0..400).map(move |x| (x, y))).filter(|&(x, y)| img.get(x, y)[3] > 0.5).collect();
        assert!(ink.len() > 500);
        let minx = ink.iter().map(|p| p.0).min().unwrap();
        let maxy = ink.iter().map(|p| p.1).max().unwrap();
        assert!((98..=106).contains(&minx), "starts at the position: {minx}");
        assert!((145..=152).contains(&maxy), "sits on the baseline: {maxy}");
        assert!(img.get(ink[0].0, ink[0].1)[0] > 0.4, "white");
    }

    #[test]
    fn shape_appearance_layers() {
        let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(80.0, 40.0), vec![]);
        set(&mut e, "fill_color", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
        set(&mut e, "stroke", ParamValue::Bool(true));
        set(&mut e, "stroke_width", ParamValue::Float(6.0));
        set(&mut e, "stroke_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
        set(&mut e, "shadow", ParamValue::Bool(true));
        set(&mut e, "shadow_distance", ParamValue::Float(20.0));
        set(&mut e, "shadow_blur", ParamValue::Float(0.0));
        let mut img = Image::new(200, 200);
        render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
        let p = img.get(100, 100);
        assert!(p[2] > 0.9 && p[0] < 0.05, "blue fill {p:?}");
        let s = img.get(100, 78);
        assert!(s[0] > 0.9 && s[2] < 0.05, "red outer stroke above the box {s:?}");
        // shadow: below-right of the box, outside the stroke
        let sh = img.get(150, 135);
        assert!(sh[3] > 0.5 && sh[0] < 0.05 && sh[2] < 0.05, "black shadow {sh:?}");
        assert_eq!(img.get(20, 20)[3], 0.0);
    }

    #[test]
    fn open_pen_path_strokes_only_its_segments() {
        // GFX-018: an open L-shaped path, stroke only: ink along both drawn segments (centred on
        // them, round ends), nothing on the closing diagonal; closed = the diagonal is stroked.
        let pts = vec![[-60.0, -60.0], [-60.0, 60.0], [60.0, 60.0]];
        let draw = |closed: bool| {
            let mut e = new_shape_layer(3, Vec2::new(100.0, 100.0), Vec2::new(120.0, 120.0), pts.clone());
            set(&mut e, "fill", ParamValue::Bool(false));
            set(&mut e, "stroke", ParamValue::Bool(true));
            set(&mut e, "stroke_width", ParamValue::Float(7.0));
            set(&mut e, "stroke_color", ParamValue::Color([0.0, 1.0, 0.0, 1.0]));
            set(&mut e, "closed", ParamValue::Bool(closed));
            let mut img = Image::new(200, 200);
            render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
            img
        };
        let open = draw(false);
        for (x, y) in [(40, 100), (42, 100), (37, 100), (100, 160), (100, 162), (100, 157)] {
            let p = open.get(x, y);
            assert!(p[1] > 0.9 && p[3] > 0.9, "line ink at {x},{y}: {p:?}");
        }
        for (x, y) in [(45, 100), (34, 100), (100, 165), (100, 100), (70, 70), (130, 130)] {
            assert!(open.get(x, y)[3] < 0.05, "no ink at {x},{y}: {:?}", open.get(x, y));
        }
        // round end cap past the last point; antialiased edge
        assert!(open.get(162, 160)[3] > 0.9 && open.get(166, 160)[3] < 0.05);
        let edge = open.get(43, 100)[3];
        assert!(edge > 0.1 && edge < 0.9, "antialiased edge {edge}");
        // closed: the diagonal (100, 100) is stroked
        assert!(draw(true).get(100, 100)[3] > 0.5);
    }

    #[test]
    fn inner_and_centre_strokes() {
        for (kind, inside, outside) in [(2u32, true, false), (1, true, true)] {
            let mut e = new_shape_layer(2, Vec2::new(100.0, 100.0), Vec2::new(120.0, 120.0), vec![]);
            set(&mut e, "sides", ParamValue::Float(4.0));
            set(&mut e, "stroke", ParamValue::Bool(true));
            set(&mut e, "stroke_width", ParamValue::Float(6.0));
            set(&mut e, "stroke_type", ParamValue::Choice(kind));
            set(&mut e, "stroke_color", ParamValue::Color([0.0, 1.0, 0.0, 1.0]));
            let mut img = Image::new(200, 200);
            render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
            // diamond: top vertex at y = 40; probe straight below/above the right vertex (160, 100)
            let green = |x: usize| {
                let p = img.get(x, 100);
                p[1] > 0.9 && p[0] < 0.1
            };
            assert_eq!(green(157), inside, "kind {kind} inside");
            assert_eq!(green(161), outside, "kind {kind} outside");
            assert!(!green(120), "fill in the middle");
        }
    }

    #[test]
    fn rotation_scale_and_opacity() {
        let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(100.0, 10.0), vec![]);
        set(&mut e, "rotation", ParamValue::Float(90.0));
        set(&mut e, "opacity", ParamValue::Float(50.0));
        let mut img = Image::new(200, 200);
        render_graphic_layers(&[e.clone()], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
        assert!((img.get(100, 60)[3] - 0.5).abs() < 0.02, "vertical after 90°");
        assert_eq!(img.get(60, 100)[3], 0.0);
        // a 2× output transform (e.g. Motion scale) draws vectors crisply at the larger size
        let mut big = Image::new(400, 400);
        render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::scale(2.0, 2.0), &mut big);
        assert!((big.get(200, 110)[3] - 0.5).abs() < 0.02);
        let q = layer_quad(&eval_layer(&find_effect("graphic_shape").unwrap().instance(), Tick::ZERO, (200, 200)).unwrap());
        assert!((q[0].x - (100.0 - 200.0)).abs() < 1e-6 && (q[2].y - (100.0 + 100.0)).abs() < 1e-6);
    }

    #[test]
    fn mask_with_text_cuts_out_the_layers_below() {
        let canvas = (220, 160);
        let mut rect = new_shape_layer(0, Vec2::new(110.0, 80.0), Vec2::new(200.0, 140.0), vec![]);
        set(&mut rect, "fill_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
        let mut text = new_text_layer("OK", Vec2::new(40.0, 115.0), 80.0);
        let draw = |fx: Vec<EffectInstance>| {
            let mut img = Image::new(220, 160);
            render_graphic(&graphic_item(fx), Tick::ZERO, canvas, &Affine::IDENTITY, &mut img);
            img
        };
        let (r, tx) = (draw(vec![rect.clone()]), draw(vec![text.clone()]));
        set(&mut text, "mask", ParamValue::Bool(true));
        for invert in [false, true] {
            set(&mut text, "mask_invert", ParamValue::Bool(invert));
            let fx = vec![rect.clone(), text.clone()];
            let m = draw(fx.clone());
            let (mut kept, mut cut) = (0, 0);
            for y in 0..160 {
                for x in 0..220 {
                    let (c, a) = (tx.get(x, y)[3], r.get(x, y)[3]);
                    let want = if invert { 1.0 - c } else { c } * a;
                    let p = m.get(x, y);
                    assert!((p[3] - want).abs() < 1e-4, "invert {invert} at {x},{y}: {} vs {want}", p[3]);
                    assert!(p[1] < 1e-4, "only the red layer shows (the white text is not drawn)");
                    if a > 0.99 {
                        if want > 0.99 {
                            kept += 1
                        } else if want < 0.01 {
                            cut += 1
                        }
                    }
                }
            }
            assert!(kept > 500 && cut > 500, "{kept} {cut}");
            // the GPU plan's tight image is the same picture
            let (tight, x0, y0) = render_graphic_tight(&graphic_item(fx), Tick::ZERO, canvas, &Affine::IDENTITY, 220, 160).unwrap();
            for yy in 0..tight.h {
                for xx in 0..tight.w {
                    let (p, q) = (tight.get(xx, yy), m.get(xx + x0 as usize, yy + y0 as usize));
                    assert!((0..4).all(|i| (p[i] - q[i]).abs() < 1e-5), "tight {xx},{yy}");
                }
            }
        }
        // a hidden mask layer masks nothing
        text.enabled = false;
        let m = draw(vec![rect.clone(), text]);
        assert_eq!(m.px, r.px);
    }

    #[test]
    fn stroke_joins_caps_and_added_strokes() {
        // GFX-011: a 100×60 box at (50, 70)–(150, 130) with a 10 px red outer stroke; probes outside
        // its top-left corner: (41, 61) only a miter reaches, (44, 64) a miter and the round join
        let red = |img: &Image, x: usize, y: usize| img.get(x, y)[0] > 0.9 && img.get(x, y)[3] > 0.9;
        let draw = |join: u32, extra: bool| {
            let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(100.0, 60.0), vec![]);
            set(&mut e, "stroke", ParamValue::Bool(true));
            set(&mut e, "stroke_width", ParamValue::Float(10.0));
            set(&mut e, "stroke_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
            set(&mut e, "line_join", ParamValue::Choice(join));
            if extra {
                // the "+" stroke draws under the first one
                assert_eq!(assembly_project::graphic::add_stroke(&mut e), 3);
                set(&mut e, "stroke3_width", ParamValue::Float(20.0));
                set(&mut e, "stroke3_color", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
            }
            let mut img = Image::new(200, 200);
            let item = graphic_item(vec![e]);
            render_graphic(&item, Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
            // the GPU plan's tight image is the same picture
            let (tight, x, y) = render_graphic_tight(&item, Tick::ZERO, (200, 200), &Affine::IDENTITY, 200, 200).unwrap();
            for yy in 0..tight.h {
                for xx in 0..tight.w {
                    assert!((tight.get(xx, yy)[3] - img.get(xx + x as usize, yy + y as usize)[3]).abs() < 1e-5);
                }
            }
            img
        };
        let miter = draw(0, false);
        assert!(red(&miter, 41, 61) && red(&miter, 44, 64) && red(&miter, 100, 62));
        let round = draw(1, false);
        assert!(!red(&round, 41, 61) && red(&round, 44, 64) && red(&round, 100, 62));
        let bevel = draw(2, false);
        assert!(!red(&bevel, 41, 61) && !red(&bevel, 44, 64) && red(&bevel, 100, 62));
        // the miter limit bevels a right angle (√2) when set below it
        let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(100.0, 60.0), vec![]);
        for (k, v) in [
            ("stroke", ParamValue::Bool(true)),
            ("stroke_width", ParamValue::Float(10.0)),
            ("line_join", ParamValue::Choice(0)),
            ("miter_limit", ParamValue::Float(1.2)),
        ] {
            set(&mut e, k, v);
        }
        let mut img = Image::new(200, 200);
        render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
        assert!(img.get(41, 61)[3] < 0.01 && img.get(100, 62)[3] > 0.9);
        // a third stroke: blue 20 px under the red 10 px one
        let three = draw(0, true);
        let blue = three.get(100, 55);
        assert!(blue[2] > 0.9 && blue[0] < 0.1, "{blue:?}");
        assert!(red(&three, 100, 65));
        // text: a miter stroke differs from the round one and still covers the letters' outline
        let text = |join: u32| {
            let mut e = new_text_layer("MW", Vec2::new(30.0, 120.0), 80.0);
            set(&mut e, "stroke", ParamValue::Bool(true));
            set(&mut e, "stroke_width", ParamValue::Float(8.0));
            set(&mut e, "line_join", ParamValue::Choice(join));
            let mut img = Image::new(200, 200);
            render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
            img.px.chunks(4).map(|p| p[3]).sum::<f32>()
        };
        let (m, r) = (text(0), text(1));
        assert!(m > r * 1.005 && m < r * 1.2, "miter {m} round {r}");
    }

    #[test]
    fn open_path_caps() {
        // GFX-011: an open Pen line (60, 100) → (140, 100), 10 px stroke: butt ends at the points,
        // square reaches 5 px past them, round only on the axis
        let draw = |cap: u32| {
            let mut e = new_shape_layer(3, Vec2::new(100.0, 100.0), Vec2::new(0.0, 0.0), vec![[-40.0, 0.0], [40.0, 0.0]]);
            for (k, v) in [
                ("closed", ParamValue::Bool(false)),
                ("fill", ParamValue::Bool(false)),
                ("stroke", ParamValue::Bool(true)),
                ("stroke_width", ParamValue::Float(10.0)),
                ("line_cap", ParamValue::Choice(cap)),
            ] {
                set(&mut e, k, v);
            }
            let mut img = Image::new(200, 200);
            render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
            move |x: usize, y: usize| img.get(x, y)[3]
        };
        let butt = draw(0);
        assert!(butt(138, 100) > 0.99 && butt(141, 100) < 0.01 && butt(58, 100) < 0.01);
        let square = draw(2);
        assert!(square(143, 96) > 0.99 && square(56, 103) > 0.99 && square(146, 100) < 0.01);
        let round = draw(1);
        assert!(round(143, 100) > 0.99 && round(144, 96) < 0.2);
    }

    #[test]
    fn tight_image_matches_full_render() {
        let a = new_text_layer("Tight", Vec2::new(50.0, 80.0), 40.0);
        let b = new_shape_layer(1, Vec2::new(150.0, 120.0), Vec2::new(60.0, 60.0), vec![]);
        let fx = vec![b, a];
        let mut full = Image::new(220, 160);
        let item = graphic_item(fx);
        render_graphic(&item, Tick::ZERO, (220, 160), &Affine::IDENTITY, &mut full);
        let (tight, x, y) = render_graphic_tight(&item, Tick::ZERO, (220, 160), &Affine::IDENTITY, 220, 160).unwrap();
        assert!(tight.w < 220 && tight.h < 160);
        for yy in 0..tight.h {
            for xx in 0..tight.w {
                let (p, q) = (tight.get(xx, yy), full.get(xx + x as usize, yy + y as usize));
                assert!((p[3] - q[3]).abs() < 1e-5);
            }
        }
    }
}
