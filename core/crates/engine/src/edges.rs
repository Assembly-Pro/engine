//! A move never shows an edge (`edges.guard`, lane noedge 2026-12-07): full-frame footage stays full-frame.
//!
//! After a build (`run` / `apply` / a building verb) the CLI calls `edges.guard`: every footage clip of the open
//! sequence whose picture covers the frame at some point, but whose Motion (a push-in, a reframe, a page's
//! `transform`, keys set by hand) pulls an edge into the frame elsewhere, is held full-frame: the position is moved
//! (and the scale raised a little when the picture is just too small) to the nearest values that cover. One short
//! line says where (`edges: 0:12-0:15 move held full-frame`); nothing when every picture covers.
//!
//! Measurable intent, never taste: picture smaller than the frame for the whole clip (picture-in-picture, side by
//! side, a cut-out) is deliberate and left alone, and so is a stretch that uncovers more than [`MAX_GAP`] of the
//! frame (a slide, a wipe, a shrink into a box). Also left alone: rotated pictures, distort / transform / keying
//! effects, masks, picture with alpha, a crop window inside the frame (a deliberate trim), and footage whose own
//! source has black bars (reported on the `source:` line instead, [`bars_token`]). A crop that only trims what lies
//! outside the frame (a layout page's stage) keeps its place in the frame while the picture moves.

use assembly_geom::Vec2;
use assembly_project::{ClipId, ItemId, ItemKind, MediaRef, Project, Sequence, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, has_seq};
use crate::{Result, Session};

const CMD: &str = "edges.guard";
/// The largest uncovered part (fraction of the frame width or height) still treated as an accident.
const MAX_GAP: f64 = 0.10;
/// A crop window this close to a frame edge (fraction of the frame) is a stage crop at that edge (a layout page's
/// keys round it by a pixel or two), not a deliberate trim; a fix puts it on the edge.
const WINDOW_TOL: f64 = 0.01;
/// Pixels of slack before a gap counts.
const EPS: f64 = 0.5;
/// Media item metadata: the source's own black bars (`black bars right 3%`, or `none`), measured once.
pub const META_BARS: &str = "assembly.edges.bars";
/// Most spans named on the reply line.
const SPANS: usize = 3;

/// Effect folders that move or cut the picture in ways the guard does not model: a clip with one is left alone.
const GEOMETRIC: &[&str] = &["Distort", "Transform", "Perspective", "Immersive Video", "Keying"];

/// One frame of a clip: Motion (frame = pos + s * (p - anchor)), the picture size and the crop (source pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    mt: Tick,
    pos: Vec2,
    anchor: Vec2,
    /// Motion scale params (percent): height, width.
    scale: (f64, f64),
    /// Effective pixels per source pixel (scale to frame folded in).
    k: (f64, f64),
    /// Crop percentages left, top, right, bottom.
    crop: [f64; 4],
}

/// What a fix does to one frame: the Motion scale factor and the new position (None = left as it is).
type Fix = Option<(f64, Vec2)>;

fn picture(f: &Frame, src: (f64, f64)) -> [f64; 4] {
    let x0 = f.pos.x - f.k.0 * f.anchor.x;
    let y0 = f.pos.y - f.k.1 * f.anchor.y;
    [x0, y0, x0 + f.k.0 * src.0, y0 + f.k.1 * src.1]
}

/// The crop window in the frame (only sides with a crop; the others are unbounded).
fn window(f: &Frame, src: (f64, f64)) -> [f64; 4] {
    let p = picture(f, src);
    let side = |pct: f64, edge: f64| if pct > 0.0 { Some(edge) } else { None };
    [
        side(f.crop[0], p[0] + f.k.0 * src.0 * f.crop[0] / 100.0).unwrap_or(f64::NEG_INFINITY),
        side(f.crop[1], p[1] + f.k.1 * src.1 * f.crop[1] / 100.0).unwrap_or(f64::NEG_INFINITY),
        side(f.crop[2], p[2] - f.k.0 * src.0 * f.crop[2] / 100.0).unwrap_or(f64::INFINITY),
        side(f.crop[3], p[3] - f.k.1 * src.1 * f.crop[3] / 100.0).unwrap_or(f64::INFINITY),
    ]
}

fn size_covers(f: &Frame, src: (f64, f64), fw: f64, fh: f64) -> bool {
    f.k.0 * src.0 >= fw - EPS && f.k.1 * src.1 >= fh - EPS
}

/// The fix for one frame and how much of the frame it uncovered (fraction), or None when it covers.
fn need(f: &Frame, src: (f64, f64), fw: f64, fh: f64) -> Option<(f64, Vec2, f64)> {
    let p = picture(f, src);
    if p[0] <= EPS && p[1] <= EPS && p[2] >= fw - EPS && p[3] >= fh - EPS {
        return None;
    }
    // too small: scale up about the anchor (the position stays), just enough
    let grow = (fw / (f.k.0 * src.0)).max(fh / (f.k.1 * src.1)).max(1.0);
    let (kx, ky) = (f.k.0 * grow, f.k.1 * grow);
    // then the nearest position that covers
    let px = f.pos.x.clamp(fw - kx * (src.0 - f.anchor.x), kx * f.anchor.x);
    let py = f.pos.y.clamp(fh - ky * (src.1 - f.anchor.y), ky * f.anchor.y);
    let gap = (p[0].max(0.0) + (fw - p[2]).max(0.0)) / fw;
    let gap = gap.max((p[1].max(0.0) + (fh - p[3]).max(0.0)) / fh).max(1.0 - 1.0 / grow);
    Some((grow, Vec2::new(px, py), gap))
}

/// Per-frame fixes for a clip's frames: stretches that uncover too much are deliberate and keep None. None when the
/// clip needs nothing or is left alone.
fn plan(frames: &[Frame], src: (f64, f64), fw: f64, fh: f64) -> Option<Vec<Fix>> {
    if !frames.iter().any(|f| size_covers(f, src, fw, fh)) {
        return None; // smaller than the frame throughout: deliberate
    }
    // a crop window inside the frame is a deliberate trim
    if frames.iter().any(|f| {
        let w = window(f, src);
        let (tx, ty) = (fw * WINDOW_TOL, fh * WINDOW_TOL);
        w[0] > tx || w[1] > ty || w[2] < fw - tx || w[3] < fh - ty
    }) {
        return None;
    }
    let needs: Vec<Option<(f64, Vec2, f64)>> = frames.iter().map(|f| need(f, src, fw, fh)).collect();
    let mut out: Vec<Fix> = vec![None; frames.len()];
    let mut i = 0;
    while i < needs.len() {
        if needs[i].is_none() {
            i += 1;
            continue;
        }
        let start = i;
        while i < needs.len() && needs[i].is_some() {
            i += 1;
        }
        let worst = needs[start..i].iter().flatten().map(|n| n.2).fold(0.0, f64::max);
        if worst <= MAX_GAP {
            for j in start..i {
                out[j] = needs[j].map(|(g, p, _)| (g, p));
            }
        }
    }
    out.iter().any(Option::is_some).then_some(out)
}

/// The clip's size in source pixels when the guard looks at it (plain footage or a still, no alpha).
fn source_size(project: &Project, seq: &Sequence, c: &TrackItem) -> Option<(u32, u32)> {
    let it = project.item(c.item)?;
    let ItemKind::Media(m) = &it.kind else { return None };
    if !matches!(m.media, MediaRef::File { .. }) || it.metadata.get(META_BARS).is_some_and(|b| b != "none") {
        return None;
    }
    let v = m.info.video.as_ref()?;
    if v.has_alpha && !m.interpret.ignore_alpha {
        return None;
    }
    assembly_render::layer_size(project, seq, c.item)
}

fn plain(c: &TrackItem) -> bool {
    c.enabled
        && c.frame_hold.is_none()
        && !c.has_opacity_masks()
        && !c.effects.iter().any(|e| {
            e.enabled
                && (e.def().is_some_and(|d| d.category.last().is_some_and(|k| GEOMETRIC.contains(k)))
                    || e.effect == "rounded_crop"
                    || (e.effect == "crop" && e.param("zoom").and_then(|p| p.value.as_bool()).unwrap_or(false))
                    || (e.effect == "motion"
                        && (e.f64_at("rotation", Tick(0)).abs() > 1e-6 || e.params.get("rotation").is_some_and(|p| !p.keyframes.is_empty()))))
        })
}

/// Every frame of a clip (one when nothing on it is keyed).
fn frames_of(seq: &Sequence, c: &TrackItem, src: (u32, u32)) -> Vec<Frame> {
    let keyed = ["motion", "crop"].iter().any(|id| c.effect(id).is_some_and(|e| e.enabled && e.is_animated()));
    let step = seq.settings.frame_rate.frame_duration();
    let n = if keyed && step.0 > 0 { (c.duration.0 / step.0).clamp(1, 200_000) } else { 1 };
    let crop = c.effect("crop").filter(|e| e.enabled);
    let motion = c.effect("motion").filter(|e| e.enabled);
    (0..n)
        .map(|i| {
            let t = Tick(c.start.0 + i * step.0);
            let mt = c.effect_time_at(t);
            let m = assembly_render::motion_matrix(seq, c, src, mt);
            let scale = motion.map_or((100.0, 100.0), |e| {
                let s = e.f64_at("scale", mt);
                let uniform = e.param("uniform_scale").and_then(|p| p.value.as_bool()).unwrap_or(true);
                (s, if uniform { s } else { e.f64_at("scale_width", mt) })
            });
            let anchor = motion
                .filter(|e| e.param("anchor").is_some())
                .map(|e| e.vec2_at("anchor", mt))
                .unwrap_or(Vec2::new(f64::from(src.0) / 2.0, f64::from(src.1) / 2.0));
            let (kx, ky) = (m.a, m.d);
            let pos = Vec2::new(m.e + kx * anchor.x, m.f + ky * anchor.y);
            let cr = |id: &str| crop.map_or(0.0, |e| e.f64_at(id, mt).clamp(0.0, 100.0));
            Frame { mt, pos, anchor, scale, k: (kx, ky), crop: [cr("left"), cr("top"), cr("right"), cr("bottom")] }
        })
        .collect()
}

/// The frame after a fix: Motion scale and position, the crop moved so its window keeps its place in the frame.
fn fixed(f: &Frame, fix: Fix, src: (f64, f64), fw: f64, fh: f64) -> Frame {
    let Some((g, pos)) = fix else { return *f };
    let mut w = window(f, src);
    // a stage crop a pixel or two inside the frame goes onto the edge
    let (tx, ty) = (fw * WINDOW_TOL, fh * WINDOW_TOL);
    if w[0] > 0.0 && w[0] <= tx {
        w[0] = 0.0;
    }
    if w[1] > 0.0 && w[1] <= ty {
        w[1] = 0.0;
    }
    if w[2] < fw && w[2] >= fw - tx {
        w[2] = fw;
    }
    if w[3] < fh && w[3] >= fh - ty {
        w[3] = fh;
    }
    let mut n = Frame { pos, scale: (f.scale.0 * g, f.scale.1 * g), k: (f.k.0 * g, f.k.1 * g), ..*f };
    let p = picture(&n, src);
    let (pw, ph) = (n.k.0 * src.0, n.k.1 * src.1);
    if f.crop[0] > 0.0 {
        n.crop[0] = ((w[0] - p[0]) / pw * 100.0).clamp(0.0, 100.0);
    }
    if f.crop[1] > 0.0 {
        n.crop[1] = ((w[1] - p[1]) / ph * 100.0).clamp(0.0, 100.0);
    }
    if f.crop[2] > 0.0 {
        n.crop[2] = ((p[2] - w[2]) / pw * 100.0).clamp(0.0, 100.0);
    }
    if f.crop[3] > 0.0 {
        n.crop[3] = ((p[3] - w[3]) / ph * 100.0).clamp(0.0, 100.0);
    }
    n
}

/// Writes the fixed frames back onto the clip (keys only where something changes, as a layout page writes them).
fn write(c: &mut TrackItem, frames: &[Frame], uniform: bool) {
    let one = frames.len() == 1;
    let mi = crate::page_layout::effect(c, "motion");
    {
        let m = &mut c.effects[mi];
        let pos: Vec<(Tick, [f64; 2])> = frames.iter().map(|f| (f.mt, [f.pos.x, f.pos.y])).collect();
        let anchor_set = m.param("anchor").is_some();
        crate::page_layout::set_param_v(m, "position", &pos, 0.05);
        if !anchor_set && let Some(f) = frames.first() {
            m.params.insert("anchor".into(), assembly_project::keyframe::Param::new(assembly_project::keyframe::ParamValue::Vec2(f.anchor)));
        }
        crate::page_layout::set_param_f(m, "scale", &frames.iter().map(|f| (f.mt, f.scale.0)).collect::<Vec<_>>(), 0.01);
        if !uniform {
            crate::page_layout::set_param_f(m, "scale_width", &frames.iter().map(|f| (f.mt, f.scale.1)).collect::<Vec<_>>(), 0.01);
        }
        if one {
            for id in ["position", "scale", "scale_width"] {
                if let Some(p) = m.params.get_mut(id) {
                    p.keyframes.clear();
                }
            }
        }
    }
    if let Some(ci) = c.effects.iter().position(|e| e.effect == "crop" && e.enabled) {
        let cr = &mut c.effects[ci];
        for (k, id) in ["left", "top", "right", "bottom"].into_iter().enumerate() {
            if frames.iter().any(|f| f.crop[k] > 0.0) {
                crate::page_layout::set_param_f(cr, id, &frames.iter().map(|f| (f.mt, (f.crop[k] * 1000.0).round() / 1000.0)).collect::<Vec<_>>(), 0.01);
                if one && let Some(p) = cr.params.get_mut(id) {
                    p.keyframes.clear();
                }
            }
        }
    }
}

/// m:ss of a timeline tick.
fn at(t: Tick) -> String {
    crate::readout::mss(t.seconds())
}

/// Holds full-frame footage full-frame on `seq`: the clips changed and the timeline spans (start, end) fixed.
fn guard_seq(s: &mut Session, seq: ItemId) -> Result<Vec<(Tick, Tick)>> {
    let Some(q) = s.project.sequence(seq) else { return Ok(vec![]) };
    let (fw, fh) = (f64::from(q.settings.width), f64::from(q.settings.height));
    let step = q.settings.frame_rate.frame_duration();
    let mut todo: Vec<(ClipId, Vec<Frame>, bool, Vec<(Tick, Tick)>)> = Vec::new();
    for c in q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()) {
        // the item's master clip effects count too (a green screen keyed and room-cropped on the master is deliberate)
        if !plain(&assembly_render::with_master(&s.project, c))
            || s.project.item(c.item).is_some_and(|i| i.effects.iter().any(|e| e.enabled && e.effect == "crop"))
        {
            continue;
        }
        let Some(src) = source_size(&s.project, q, c) else { continue };
        let frames = frames_of(q, c, src);
        let srcf = (f64::from(src.0), f64::from(src.1));
        let Some(fixes) = plan(&frames, srcf, fw, fh) else { continue };
        let new: Vec<Frame> = frames.iter().zip(&fixes).map(|(f, x)| fixed(f, *x, srcf, fw, fh)).collect();
        let mut spans: Vec<(Tick, Tick)> = Vec::new();
        for (i, x) in fixes.iter().enumerate() {
            if x.is_none() {
                continue;
            }
            let t0 = Tick(c.start.0 + i as i64 * step.0);
            let t1 = if fixes.len() == 1 { Tick(c.start.0 + c.duration.0) } else { Tick(t0.0 + step.0) };
            match spans.last_mut() {
                Some(l) if l.1 >= t0 => l.1 = t1,
                _ => spans.push((t0, t1)),
            }
        }
        let uniform = c.effect("motion").and_then(|e| e.param("uniform_scale")).and_then(|p| p.value.as_bool()).unwrap_or(true);
        todo.push((c.id, new, uniform, spans));
    }
    if todo.is_empty() {
        return Ok(vec![]);
    }
    let mut all = Vec::new();
    s.edit("Hold picture full-frame", |p, _| {
        for (id, frames, uniform, spans) in &todo {
            if let Some((_, c)) = p.sequence_mut(seq).and_then(|q| q.find_item_mut(*id)) {
                write(c, frames, *uniform);
            }
            crate::page_layout::rehash(p, seq, *id);
            all.extend(spans.iter().copied());
        }
        Ok(())
    })?;
    all.sort();
    Ok(all)
}

fn edges_guard(s: &mut Session, p: &Value) -> Result<Value> {
    let mut seqs: Vec<ItemId> =
        p.get("sequences").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(ItemId).collect()).unwrap_or_default();
    if let Some(a) = s.state.active_sequence
        && !seqs.contains(&a)
    {
        seqs.push(a);
    }
    // layout pages keyed to what plays under them follow a changed cut first (the guard then checks their framing)
    // pages placed in seconds keep their words; then layout pages keyed to what plays under them
    let words = crate::page_follow::follow(s);
    let pages = crate::page_layout::follow_cut(s);
    let pages = match (words, pages) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    };
    let mut spans = Vec::new();
    for q in seqs {
        spans.extend(guard_seq(s, q)?);
    }
    if spans.is_empty() {
        return Ok(pages.map_or_else(|| json!({}), |p| json!({"edges": p})));
    }
    let mut parts: Vec<String> = spans.iter().take(SPANS).map(|(a, b)| if at(*a) == at(*b) { at(*a) } else { format!("{}-{}", at(*a), at(*b)) }).collect();
    parts.dedup();
    if spans.len() > SPANS {
        parts.push(format!("+{} more", spans.len() - SPANS));
    }
    let edges = format!("edges: {} move held full-frame (it showed an edge)", parts.join(", "));
    Ok(json!({"edges": pages.map_or(edges.clone(), |p| format!("{p}; {edges}"))}))
}

// ------------------------------------------------------------------ the source's own black bars

/// Mean and peak luma of a run of pixels.
fn luma(img: &assembly_render::Image, x: usize, y: usize) -> f32 {
    let i = (y * img.w + x) * 4;
    let g = |k: usize| img.px.get(i + k).copied().unwrap_or(0.0).clamp(0.0, 1.0);
    0.2126 * g(0) + 0.7152 * g(1) + 0.0722 * g(2)
}

/// How many lines from one edge are black on this frame (`horizontal` = columns from the left / right).
fn black_lines(img: &assembly_render::Image, side: usize) -> usize {
    let (w, h) = (img.w, img.h);
    let (n, len) = if side.is_multiple_of(2) { (w, h) } else { (h, w) };
    let mut k = 0;
    while k < n / 3 {
        let line = match side {
            0 => k,
            2 => w - 1 - k,
            1 => k,
            _ => h - 1 - k,
        };
        let px = |j: usize| if side.is_multiple_of(2) { luma(img, line, j) } else { luma(img, j, line) };
        let (mut sum, mut peak) = (0.0f32, 0.0f32);
        for j in 0..len {
            let v = px(j);
            sum += v;
            peak = peak.max(v);
        }
        if sum / len.max(1) as f32 > 0.035 || peak > 0.12 {
            break;
        }
        k += 1;
    }
    k
}

/// The source's own black bars as a `source:` token (`black bars right 3%`), measured on a few frames (cached on
/// the item as [`META_BARS`]). A side counts when it is black on every sampled frame while the picture beside it is
/// not dark on at least one.
pub fn bars_token(s: &mut Session, item: ItemId) -> Option<String> {
    let it = s.project.item(item)?;
    if let Some(b) = it.metadata.get(META_BARS) {
        return (b != "none").then(|| b.clone());
    }
    let m = it.as_media()?;
    if !matches!(m.media, MediaRef::File { .. }) {
        return None;
    }
    let v = m.info.video.as_ref()?;
    let dur = m.info.duration.0.max(0);
    let scale = (320.0 / v.width.max(1) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let times: Vec<Tick> = if dur == 0 { vec![Tick(0)] } else { [0.15, 0.35, 0.55, 0.75, 0.9].iter().map(|f| Tick((dur as f64 * f) as i64)).collect() };
    let mut sides = [usize::MAX; 4];
    let mut lit = false;
    let mut size = (0usize, 0usize);
    for t in times {
        let Some(img) = assembly_render::render_item(&s.project, item, t, scale, &provider) else { continue };
        if img.w < 8 || img.h < 8 {
            continue;
        }
        size = (img.w, img.h);
        for (k, side) in sides.iter_mut().enumerate() {
            *side = (*side).min(black_lines(&img, k));
        }
        let (mut sum, mut n) = (0.0f32, 0usize);
        for y in (img.h / 4..img.h * 3 / 4).step_by(2) {
            for x in (img.w / 4..img.w * 3 / 4).step_by(2) {
                sum += luma(&img, x, y);
                n += 1;
            }
        }
        lit |= n > 0 && sum / n as f32 > 0.08;
    }
    if size.0 == 0 {
        return None;
    }
    let names = ["left", "top", "right", "bottom"];
    let parts: Vec<String> = sides
        .iter()
        .enumerate()
        .filter_map(|(k, &n)| {
            let len = if k % 2 == 0 { size.0 } else { size.1 };
            let pct = (n as f64 / len as f64 * 100.0).round();
            (lit && n != usize::MAX && pct >= 1.0).then(|| format!("{} {pct}%", names[k]))
        })
        .collect();
    let token = if parts.is_empty() { "none".to_string() } else { format!("black bars {}", parts.join(" ")) };
    let tk = token.clone();
    let _ = s.edit("Measure black bars", move |p, _| {
        if let Some(i) = p.item_mut(item) {
            i.metadata.insert(META_BARS.into(), tk);
        }
        Ok(())
    });
    (token != "none").then_some(token)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Hold Picture Full-Frame",
        menu: &[],
        shortcut: None,
        params: r#"{sequences?: [sequence ids] (the open one always)} -> {edges?: "edges: 0:12-0:15 move held full-frame (it showed an edge)"}: footage that covers the frame somewhere in a clip but shows an edge elsewhere (a push-in, a page transform, Motion keys) is held full-frame: position moved, scale raised a little, to the nearest covering values. Left alone: picture smaller than the frame all clip long (picture-in-picture, layouts), stretches that uncover over 10% of the frame (slides, wipes), rotation, distort/transform/keying effects, masks, alpha, crop windows inside the frame, sources with their own black bars. The CLI runs it after every build; nothing is said when every picture covers"#,
        enabled: has_seq,
        run: edges_guard,
        journal: true,
    }]
}

#[cfg(test)]
#[path = "edges_tests.rs"]
mod tests;
