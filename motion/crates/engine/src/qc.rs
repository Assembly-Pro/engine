//! `qc.motion`: built-in checks of a composition, so an agent reads a few lines of text instead of
//! exporting stills and looking. One line per finding: `layer @time: problem; fix hint`. A problem
//! seen at several checked times is reported once, at the first, with how many more times.
//!
//! Geometry (off-frame, title-safe, size, overlap, never visible) is evaluated on every frame (at
//! most [`DENSE`] samples) and only where the layer settles (the box it holds longest), so
//! entrances, exits, slide-ins and scale-ups are not reported; texts that overlap while one fades
//! (a crossfade) are not either. Pixel checks (contrast on settled text, blank and near-black
//! frames) render the frames in `times` (default: [`PIXEL_TIMES`] evenly spaced frames plus the comp
//! markers) at most [`PIXEL_WIDTH`] wide. With the default sampling, contrast is judged only on settled frames: not in
//! the first or last [`SETTLE_EDGE`] seconds of what plays, and not while the text or anything under it is still
//! fading or moving (a backdrop fading in is not a contrast problem).

use assembly_motion_geom::{Mat3, Rect, vec2};
use assembly_motion_project::{Comp, ItemId, Layer, LayerSource};
use assembly_motion_render::{EvalCtx, RenderOpts, Renderer};
use assembly_motion_time::Tick;
use serde_json::{Value, json};

use crate::Session;

/// Most frames the geometry checks evaluate.
const DENSE: i64 = 300;
/// Default number of frames the pixel checks render.
const PIXEL_TIMES: usize = 8;
const PIXEL_WIDTH: f64 = 640.0;
/// Safe zones, as fractions in from each edge `[left, top, right, bottom]`.
/// `title`: 10% in from each edge (the classic title-safe guide; 16:9 and square).
pub const TITLE_SAFE: [f64; 4] = [0.10; 4];
/// `short`: 9:16 short-form (TikTok, Reels, Shorts), clear of the app's own UI: top 14% (status and
/// search bar), bottom 25% (caption, handle, music line), right 14% (like/comment/share rail), left 6%.
/// A conservative union of the platforms' published safe-zone guides.
pub const SHORT_SAFE: [f64; 4] = [0.06, 0.14, 0.14, 0.25];
/// In `short`, a non-text layer smaller than this share of the frame is a key layer (logo, sticker,
/// plate) and must stay out of the platform UI too; bigger ones are backgrounds.
const KEY_LAYER_AREA: f64 = 0.25;
/// `compact` replies: at most this many findings, without fix hints.
pub const COMPACT_MAX: usize = 20;
/// Smallest text height that still reads on a phone: 1/40 of the short side (27 px at 1080).
const MIN_TEXT: f64 = 1.0 / 40.0;
/// WCAG large-text contrast.
const MIN_CONTRAST: f64 = 3.0;
/// A cue is "near" an animation event within this many seconds; closer than two frames is on time.
const CUE_WINDOW: f64 = 0.75;
/// Default sampling: contrast is not judged this close (seconds) to the start or end of what plays (entrances, exits).
pub const SETTLE_EDGE: f64 = 0.5;

/// A time to hit (a comp marker, or a sequence marker the host maps into comp time).
pub struct Cue {
    pub name: String,
    pub time: Tick,
}

/// The finished picture at a comp time as straight RGBA8, `w` x `h` (what the viewer sees: for an
/// embedded graphic, the program frame with the video under it). `None` = render the comp alone.
pub type Frame<'a> = &'a dyn Fn(Tick, u32, u32) -> Option<Vec<u8>>;

/// One finding, with the numbers a host needs to merge a graphic's findings into one fix.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// Layer name (`A + B` for an overlap, `Composition` for whole-frame findings).
    pub who: String,
    /// `off`, `cut`, `safe`, `overflow`, `overlap`, `small`, `never`, `keys`, `cue`, `blank`, `black`, `contrast`.
    pub kind: &'static str,
    /// First checked time it was seen (comp time).
    pub time: Tick,
    /// `problem; fix hint`.
    pub msg: String,
    /// How many more checked frames showed it.
    pub more: usize,
    /// `off` / `cut` / `safe`: pixels to move in to clear the safe zone (largest seen); `contrast`: the worst ratio;
    /// `small`: the smallest text height that reads (px); else 0.
    pub amount: f64,
    /// `off` / `cut` / `safe`: the sides past the safe zone (`left/top`).
    pub sides: String,
    /// `contrast`: the text is lighter than what is behind it (a dark backdrop fixes it).
    pub light_text: bool,
}

impl Finding {
    /// `who @time: problem; fix (and N more checked frames)`.
    pub fn line(&self) -> String {
        let also = if self.more > 0 { format!(" (and {} more checked frames)", self.more) } else { String::new() };
        format!("{} @{:.2}s: {}{also}", self.who, self.time.seconds(), self.msg)
    }
}

#[derive(Default)]
struct Findings(Vec<Finding>);

impl Findings {
    fn add(&mut self, who: &str, kind: &'static str, t: Tick, msg: String) {
        self.add_with(who, kind, t, msg, 0.0, String::new(), false);
    }
    #[allow(clippy::too_many_arguments)]
    fn add_with(&mut self, who: &str, kind: &'static str, t: Tick, msg: String, amount: f64, sides: String, light_text: bool) {
        match self.0.iter_mut().find(|f| f.who == who && f.kind == kind) {
            Some(f) => {
                f.more += 1;
                // the worst case: the farthest out, the lowest contrast
                if (kind == "contrast" && amount < f.amount) || (kind != "contrast" && amount > f.amount) {
                    f.amount = amount;
                }
                for side in sides.split('/').filter(|x| !x.is_empty()) {
                    if !f.sides.split('/').any(|x| x == side) {
                        f.sides = if f.sides.is_empty() { side.to_string() } else { format!("{}/{side}", f.sides) };
                    }
                }
            }
            None => self.0.push(Finding { who: who.to_string(), kind, time: t, msg, more: 0, amount, sides, light_text }),
        }
    }
    fn sorted(mut self) -> Vec<Finding> {
        self.0.sort_by_key(|f| f.time);
        self.0
    }
}

fn hidden_by_design(comp: &Comp, l: &Layer) -> bool {
    !l.has_video() || l.switches.guide || l.switches.adjustment || l.environment || comp.layers.iter().any(|o| o.track_matte.is_some_and(|m| m.layer == l.id))
}

/// Drawn at `ctx.time`: active, not solo'd out, some opacity.
fn shown(ctx: &EvalCtx, l: &Layer) -> bool {
    let any_solo = ctx.comp.layers.iter().any(|o| o.switches.solo && o.has_video());
    l.is_active_at(ctx.time) && (!any_solo || l.switches.solo) && ctx.opacity(l) > 0.001
}

/// The layer's content box in comp pixels.
fn comp_box(ctx: &EvalCtx, l: &Layer) -> Option<Rect> {
    let b = assembly_motion_render::content_bounds(ctx, l)?;
    let r = ctx.layer_to_comp(l).0.map_rect(&Rect::new(b[0], b[1], b[2], b[3]));
    (r.x1 > r.x0 && r.y1 > r.y0 && [r.x0, r.y0, r.x1, r.y1].iter().all(|v| v.is_finite())).then_some(r)
}

fn area(r: &Rect) -> f64 {
    (r.x1 - r.x0).max(0.0) * (r.y1 - r.y0).max(0.0)
}

fn overlap(a: &Rect, b: &Rect) -> f64 {
    area(&Rect::new(a.x0.max(b.x0), a.y0.max(b.y0), a.x1.min(b.x1), a.y1.min(b.y1)))
}

/// Text height in comp pixels: the font size through the layer's scale.
fn text_px(ctx: &EvalCtx, l: &Layer) -> Option<f64> {
    let doc = assembly_motion_render::text::source_text(ctx, l)?;
    Some(doc.size * ctx.layer_to_comp(l).0.mean_scale())
}

/// A box to the pixel, so a layer at rest matches itself frame to frame.
fn box_key(r: &Rect) -> [i64; 4] {
    [r.x0, r.y0, r.x1, r.y1].map(|v| v.round() as i64)
}

/// WCAG relative luminance of an sRGB pixel.
fn luminance(p: &[u8]) -> f64 {
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.0722 * lin(p[2])
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Contrast of a text layer's glyphs against the pixels around them in `rgba` (`w` x `h`, comp
/// scaled by `k`) and whether the text is the lighter one: `None` when too few pixels are covered to judge.
fn contrast(ctx: &EvalCtx, l: &Layer, rgba: &[u8], w: u32, h: u32, k: f64) -> Option<(f64, bool)> {
    let paths: Vec<_> = assembly_motion_render::text::glyph_paths(ctx, l).into_iter().map(|g| g.0).collect();
    let m = Mat3::scale(vec2(k, k)) * ctx.layer_to_comp(l).0;
    let mask = assembly_motion_path::fill_coverage(&paths, &m, w, h, assembly_motion_path::FillRule::NonZero);
    let b = comp_box(ctx, l)?;
    let pad = (text_px(ctx, l).unwrap_or(0.0) * 0.25).max(4.0 / k);
    let clamp = |v: f64, hi: u32| ((v * k).max(0.0) as u32).min(hi);
    let (x0, y0, x1, y1) = (clamp(b.x0 - pad, w), clamp(b.y0 - pad, h), clamp(b.x1 + pad, w), clamp(b.y1 + pad, h));
    let (mut fg, mut bg) = (vec![], vec![]);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * w + x) as usize;
            let (Some(&c), Some(px)) = (mask.data.get(i), rgba.get(i * 4..i * 4 + 3)) else { continue };
            if c >= 0.9 {
                fg.push(luminance(px));
            } else if c < 0.02 {
                bg.push(luminance(px));
            }
        }
    }
    if fg.len() < 12 || bg.len() < 12 {
        return None;
    }
    let (a, b) = (median(fg), median(bg));
    Some(((a.max(b) + 0.05) / (a.min(b) + 0.05), a >= b))
}

fn edge_hint(r: &Rect, w: f64, h: f64, m: [f64; 4]) -> String {
    let mut sides = vec![];
    if r.x0 < m[0] * w {
        sides.push("left");
    }
    if r.x1 > w - m[2] * w {
        sides.push("right");
    }
    if r.y0 < m[1] * h {
        sides.push("top");
    }
    if r.y1 > h - m[3] * h {
        sides.push("bottom");
    }
    sides.join("/")
}

/// Pixels `r` must move in to sit inside margins `m` (the largest overshoot of any side; 0 = inside).
fn inward_px(r: &Rect, w: f64, h: f64, m: [f64; 4]) -> f64 {
    [m[0] * w - r.x0, r.x1 - (w - m[2] * w), m[1] * h - r.y0, r.y1 - (h - m[3] * h)].into_iter().fold(0.0, f64::max).ceil()
}

/// The safe zone `name` picks (`title` or `short`); none = `short` for a portrait frame, else `title`.
/// `None` for an unknown name.
pub fn safe_zone(name: Option<&str>, w: f64, h: f64) -> Option<(&'static str, [f64; 4])> {
    match name {
        None if h > w => Some(("short", SHORT_SAFE)),
        None | Some("title") => Some(("title", TITLE_SAFE)),
        Some("short") => Some(("short", SHORT_SAFE)),
        Some(_) => None,
    }
}

/// `compact`: at most [`COMPACT_MAX`] findings, each cut to `who @time: problem` (the fix hint after
/// the first "; " dropped; ask again without `compact` for the hints).
pub fn compact(lines: Vec<String>) -> Vec<String> {
    let more = lines.len().saturating_sub(COMPACT_MAX);
    let mut out: Vec<String> = lines.into_iter().take(COMPACT_MAX).map(|l| l.split_once("; ").map_or(l.clone(), |(a, _)| a.to_string())).collect();
    if more > 0 {
        out.push(format!("... and {more} more"));
    }
    out
}

/// Paragraph text whose box is too short: lines below the box are hidden. `(hidden, lines, first
/// hidden text, box height that fits every line)`.
fn overflow(doc: &assembly_motion_keyframe::TextDoc) -> Option<(usize, usize, String, f64)> {
    let b = doc.box_size.filter(|_| !doc.vertical)?;
    let lay = assembly_motion_text::layout_doc(doc);
    let lines = &lay.layout.lines;
    let hidden: Vec<_> = lines.iter().filter(|l| f64::from(l.baseline) > b[1] && !l.glyphs.is_empty()).collect();
    let first = hidden.first()?;
    let text: String = doc.text.get(first.range.clone()).unwrap_or("").chars().take(24).collect();
    let need = lines.iter().map(|l| f64::from(l.baseline + l.descent)).fold(0.0, f64::max).ceil();
    Some((hidden.len(), lines.len(), text, need))
}

/// The checks. `times` (comp time) replace the default sampling; `cues` add to the comp markers.
/// `span` = the comp time that actually plays (a host clip trimmed shorter than the comp); the default
/// sampling, the never-visible check and the cues stay inside it. `None` = the whole comp.
/// `safe` = the safe zone's name and margins ([`safe_zone`]).
pub fn motion(
    s: &Session,
    cid: ItemId,
    times: Option<&[Tick]>,
    cues: &[Cue],
    frame: Option<Frame>,
    span: Option<(Tick, Tick)>,
    safe: (&str, [f64; 4]),
) -> Vec<String> {
    motion_findings(s, cid, times, cues, frame, span, safe).iter().map(Finding::line).collect()
}

/// [`motion`], as structured findings (time order).
pub fn motion_findings(
    s: &Session,
    cid: ItemId,
    times: Option<&[Tick]>,
    cues: &[Cue],
    frame: Option<Frame>,
    span: Option<(Tick, Tick)>,
    safe: (&str, [f64; 4]),
) -> Vec<Finding> {
    let Some(comp) = s.project.comp(cid) else { return vec![] };
    let (from, to) = span.map_or((Tick::ZERO, comp.duration), |(a, b)| (a.max(Tick::ZERO), b.min(comp.duration)));
    if to <= from {
        return vec![];
    }
    let base = EvalCtx { footage: Some(s.footage.as_ref()), expr: s.expr.as_deref(), ..EvalCtx::new(&s.project, cid, comp, Tick::ZERO) };
    let fd = comp.frame_rate.frame_duration();
    let (w, h) = (f64::from(comp.width), f64::from(comp.height));
    let mut out = Findings::default();
    let checked: Vec<&Layer> = comp.layers.iter().filter(|l| !hidden_by_design(comp, l)).collect();

    // Geometry times: every frame (strided) or the given times.
    let grid: Vec<Tick> = {
        let (f0, f1) = ((from.0 + fd.0 - 1) / fd.0.max(1), (to.0 / fd.0.max(1)).max(1));
        let step = ((f1 - f0).max(1) + DENSE - 1) / DENSE;
        (f0..f1.max(f0 + 1)).step_by(step as usize).map(|f| Tick(f * fd.0)).collect()
    };
    let dense: Vec<Tick> = times.map_or_else(|| grid.clone(), <[Tick]>::to_vec);
    // Each layer's settled box: where it spends most of its shown frames. Entrances, exits and moves
    // pass through other boxes; geometry and contrast are judged only on the settled one.
    let settled: Vec<Option<[i64; 4]>> = checked
        .iter()
        .map(|l| {
            let mut n: std::collections::HashMap<[i64; 4], usize> = Default::default();
            for &t in &grid {
                let ctx = base.at(t);
                if let Some(b) = comp_box(&ctx, l).filter(|_| shown(&ctx, l)) {
                    *n.entry(box_key(&b)).or_default() += 1;
                }
            }
            n.into_iter().max_by_key(|(k, c)| (*c, std::cmp::Reverse(*k))).map(|(k, _)| k)
        })
        .collect();
    let at_rest = |i: usize, b: &Rect| settled.get(i).copied().flatten() == Some(box_key(b));
    let mut ever_seen = vec![false; checked.len()];
    let mut biggest = vec![0f64; checked.len()];
    for &t in &dense {
        let ctx = base.at(t);
        let next = base.at(t + fd);
        let mut texts: Vec<(&Layer, Rect, Option<String>)> = vec![];
        for (i, l) in checked.iter().enumerate() {
            if !shown(&ctx, l) {
                continue;
            }
            let b = comp_box(&ctx, l);
            if b.is_none_or(|b| overlap(&b, &Rect::new(0.0, 0.0, w, h)) > 0.0) {
                ever_seen[i] = true;
            }
            let doc = assembly_motion_render::text::source_text(&ctx, l);
            if let (Some(d), Some((n, of, from_text, need))) = (&doc, doc.as_ref().and_then(overflow)) {
                let (bx, by, bw) = (d.box_pos[0], d.box_pos[1], d.box_size.map_or(0.0, |b| b[0]));
                out.add(
                    &l.name,
                    "overflow",
                    t,
                    format!(
                        "text box too small: {n} of {of} lines hidden (from \"{from_text}\"); make it taller (layer.setText {{layer: {}, box: [{bx:.0}, {by:.0}, {bw:.0}, {need:.0}]}}) or the text smaller",
                        l.id.0
                    ),
                );
            }
            // Short-form: small non-text layers (logos, stickers, plates) must clear the platform UI too.
            let key = b.filter(|b| area(b) < KEY_LAYER_AREA * w * h && overlap(b, &Rect::new(0.0, 0.0, w, h)) >= area(b) - 0.5);
            if let Some(b) = key.filter(|_| safe.0 == "short" && !matches!(l.source, LayerSource::Text)) {
                let sides = edge_hint(&b, w, h, safe.1);
                if !sides.is_empty() && at_rest(i, &b) {
                    let msg = format!("layer is under the short-form app UI ({sides}); {}", short_hint());
                    out.add_with(&l.name, "safe", t, msg, inward_px(&b, w, h, safe.1), sides, false);
                }
            }
            let (Some(b), LayerSource::Text) = (b, &l.source) else { continue };
            biggest[i] = biggest[i].max(text_px(&ctx, l).unwrap_or(0.0));
            // Entering, leaving or moving (sliding in, scaling up): judged where it comes to rest.
            if !at_rest(i, &b) {
                continue;
            }
            let inside = overlap(&b, &Rect::new(0.0, 0.0, w, h));
            let (need, sides) = (inward_px(&b, w, h, safe.1), edge_hint(&b, w, h, safe.1));
            if inside <= 0.0 {
                out.add_with(&l.name, "off", t, "text is off-frame; move it into the picture".into(), need, sides, false);
            } else if inside < area(&b) - 0.5 {
                let msg = format!("text is cut off at the {} edge; move it in or make it smaller", edge_hint(&b, w, h, [0.0; 4]));
                out.add_with(&l.name, "cut", t, msg, need, sides, false);
            } else if !sides.is_empty() {
                let msg = if safe.0 == "short" {
                    format!("text is under the short-form app UI ({sides}); {}", short_hint())
                } else {
                    format!("text is outside title-safe ({sides}); keep it 10% in from the edges")
                };
                out.add_with(&l.name, "safe", t, msg, need, sides, false);
            }
            // Fading (a crossfade): two texts may share the place while one gives way to the other.
            if (ctx.opacity(l) - next.opacity(l)).abs() < 0.001 {
                texts.push((l, b, doc.map(|d| d.text)));
            }
        }
        for (i, (a, ab, at)) in texts.iter().enumerate() {
            for (b, bb, bt) in &texts[i + 1..] {
                // The same words twice is a design (a fill over its outline or shadow copy), not a collision.
                if at.is_some() && at == bt {
                    continue;
                }
                if overlap(ab, bb) > 0.15 * area(ab).min(area(bb)) {
                    out.add(&format!("{} + {}", a.name, b.name), "overlap", t, "texts overlap; move one or stagger their timing".into());
                }
            }
        }
    }
    let min_px = w.min(h) * MIN_TEXT;
    for (i, l) in checked.iter().enumerate() {
        if matches!(l.source, LayerSource::Text) && ever_seen[i] && biggest[i] > 0.0 && biggest[i] < min_px {
            let msg = format!("text is {:.0}px tall at most; use at least {min_px:.0}px so it reads on a phone", biggest[i]);
            out.add_with(&l.name, "small", l.in_point.max(from), msg, min_px.ceil(), String::new(), false);
        }
        // A layer that lives only in the part the host trimmed off is not a problem.
        let trimmed_away = (l.out_point <= from || l.in_point >= to) && l.out_point > Tick::ZERO && l.in_point < comp.duration;
        if times.is_none() && !ever_seen[i] && !trimmed_away {
            let why = if l.out_point <= Tick::ZERO || l.in_point >= comp.duration {
                "outside the composition's time; move its in/out points into 0-".to_string() + &format!("{:.2}s", comp.duration.seconds())
            } else {
                "never visible (opacity 0, or off-frame, the whole time); remove it or fix its opacity/position".to_string()
            };
            out.add(&l.name, "never", l.in_point.max(from), why);
        }
        // Keys outside the layer's time do nothing on screen.
        let mut outside = vec![];
        l.props.walk("", &mut |_, p| {
            for k in &p.keys {
                let at = l.comp_time(k.time);
                if at < l.in_point - fd || at > l.out_point + fd {
                    outside.push((at, p.name.clone()));
                }
            }
        });
        if let Some((at, prop)) = outside.first() {
            let n = outside.len();
            let msg = format!(
                "{n} keyframe(s) ({prop}{}) outside the layer's time {:.2}-{:.2}s never play; move the keys or extend the layer",
                if n > 1 { ", ..." } else { "" },
                l.in_point.seconds(),
                l.out_point.seconds()
            );
            out.add(&l.name, "keys", *at, msg);
        }
    }

    // Cues: comp markers plus the host's. An animation event = a layer in-point or a keyframe.
    let all_cues: Vec<(String, Tick)> = comp
        .markers
        .iter()
        .map(|m| (if m.comment.is_empty() { "marker".to_string() } else { m.comment.clone() }, m.time))
        .chain(cues.iter().map(|c| (c.name.clone(), c.time)))
        .filter(|c| c.1 >= from && c.1 < to)
        .collect();
    if !all_cues.is_empty() {
        let mut events: Vec<(Tick, &str)> = vec![];
        for l in &checked {
            if l.in_point > Tick::ZERO {
                events.push((l.in_point, &l.name));
            }
            // A move starts at a property's first key or at a key after a rest; the keys inside a move are not cue
            // events (dense keys would put one near every cue).
            l.props.walk("", &mut |_, p| {
                let starts = p.keys.iter().enumerate().filter(|(i, k)| {
                    i.checked_sub(1).is_none_or(|j| (k.time.0 - p.keys[j].time.0) as f64 > CUE_WINDOW * assembly_motion_time::TICKS_PER_SECOND as f64)
                });
                events.extend(starts.map(|(_, k)| (l.comp_time(k.time), l.name.as_str())));
            });
        }
        for (name, at) in &all_cues {
            let Some((t, who)) = events.iter().min_by_key(|(t, _)| (t.0 - at.0).abs()) else { continue };
            let d = (t.0 - at.0) as f64 / assembly_motion_time::TICKS_PER_SECOND as f64;
            if (t.0 - at.0).abs() > 2 * fd.0 && d.abs() <= CUE_WINDOW {
                let msg = format!(
                    "cue \"{name}\" at {:.2}s is missed by {:.2}s ({}); shift the keys/in-point onto the cue",
                    at.seconds(),
                    d.abs(),
                    if d > 0.0 { "late" } else { "early" }
                );
                out.add(who, "cue", *at, msg);
            }
        }
    }

    // Pixels: rendered frames.
    let pixel_times: Vec<Tick> = match times {
        Some(t) => t.to_vec(),
        None => {
            let n = PIXEL_TIMES as i64;
            let mut v: Vec<Tick> = (0..n).map(|i| comp.frame_rate.snap(Tick(from.0 + (to.0 - from.0) * (2 * i + 1) / (2 * n)))).collect();
            v.extend(all_cues.iter().map(|c| c.1));
            v.sort();
            v.dedup();
            v
        }
    };
    let k = (PIXEL_WIDTH / w).min(1.0);
    let (pw, ph) = (((w * k).round() as u32).max(1), ((h * k).round() as u32).max(1));
    for &t in &pixel_times {
        let ctx = base.at(t);
        let own = || {
            let mut r = Renderer::new(&s.project, s.footage.as_ref(), RenderOpts { scale: k, ..Default::default() });
            r.expr = s.expr.as_deref();
            let img = r.comp_frame(cid, t);
            (img.width == pw && img.height == ph).then(|| img.to_rgba8_over(comp.background))
        };
        let size = (pw * ph * 4) as usize;
        let Some(rgba) = frame.and_then(|f| f(t, pw, ph)).filter(|f| f.len() == size).or_else(own) else { continue };
        let lum: Vec<f64> = rgba.chunks_exact(4).map(luminance).collect();
        let mean = lum.iter().sum::<f64>() / lum.len().max(1) as f64;
        let peak = lum.iter().copied().fold(0.0, f64::max);
        if !checked.iter().any(|l| shown(&ctx, l)) {
            out.add("Composition", "blank", t, "nothing is visible; check layer in/out points and opacity".into());
        } else if mean < 0.005 && peak < 0.02 {
            out.add("Composition", "black", t, "the frame is near-black; check exposure, opacity or what's behind the graphic".into());
        }
        // Default sampling judges contrast on settled frames only: not at the very start or end of what plays (an
        // entrance or exit), and not while the text or anything drawn under or over it is fading or moving.
        let edge = Tick::from_seconds_f64(SETTLE_EDGE);
        if times.is_none() && (t < from + edge || t + edge > to) {
            continue;
        }
        let (before, after) = (base.at(t - fd), base.at(t + fd));
        let animating = |o: &Layer| {
            let (a, b) = (comp_box(&before, o).filter(|_| shown(&before, o)), comp_box(&after, o).filter(|_| shown(&after, o)));
            (before.opacity(o) - after.opacity(o)).abs() > 0.01 || a.map(|r| box_key(&r)) != b.map(|r| box_key(&r))
        };
        let settled_text = |(i, l): &(usize, &&Layer)| {
            matches!(l.source, LayerSource::Text) && shown(&ctx, l) && ctx.opacity(l) >= 0.9 && comp_box(&ctx, l).is_some_and(|b| at_rest(*i, &b))
        };
        for (_, l) in checked.iter().enumerate().filter(settled_text) {
            if times.is_none() {
                let Some(tb) = comp_box(&ctx, l) else { continue };
                let near = |o: &&&Layer| shown(&ctx, o) && comp_box(&ctx, o).is_none_or(|ob| overlap(&ob, &tb) > 0.0);
                if checked.iter().filter(near).any(|o| animating(o)) {
                    continue;
                }
            }
            if let Some((c, light)) = contrast(&ctx, l, &rgba, pw, ph, k).filter(|c| c.0 < MIN_CONTRAST) {
                let msg = format!(
                    "low contrast {c:.1}:1 against what's behind it (needs {MIN_CONTRAST}:1); add a backing plate, stroke or shadow, or change the color"
                );
                out.add_with(&l.name, "contrast", t, msg, c, String::new(), light);
            }
        }
    }
    out.sorted()
}

fn short_hint() -> String {
    let p = |f: f64| (f * 100.0).round();
    format!(
        "keep it {}% from the top, {}% from the bottom, {}% from the right, {}% from the left",
        p(SHORT_SAFE[1]),
        p(SHORT_SAFE[3]),
        p(SHORT_SAFE[2]),
        p(SHORT_SAFE[0])
    )
}

/// `layout`: what is on screen, in text, so an agent can check placement and timing without a look:
/// one line per time, `@t: Name [x,y wxh] o% "text"; ...` for every drawn layer, top first (comp pixels,
/// opacity after parents; texts shortened). Guides, adjustment layers and mattes are left out.
pub fn layout(s: &Session, cid: ItemId, times: &[Tick]) -> Vec<String> {
    let Some(comp) = s.project.comp(cid) else { return vec![] };
    let base = EvalCtx { footage: Some(s.footage.as_ref()), expr: s.expr.as_deref(), ..EvalCtx::new(&s.project, cid, comp, Tick::ZERO) };
    times
        .iter()
        .map(|&t| {
            let ctx = base.at(t);
            let parts: Vec<String> = comp
                .layers
                .iter()
                .filter(|l| !hidden_by_design(comp, l) && shown(&ctx, l))
                .map(|l| {
                    let b = comp_box(&ctx, l).map_or("[no box]".to_string(), |r| format!("[{:.0},{:.0} {:.0}x{:.0}]", r.x0, r.y0, r.x1 - r.x0, r.y1 - r.y0));
                    let mut part = format!("{} {b} {:.0}%", l.name, ctx.opacity(l) * 100.0);
                    if let Some(d) = assembly_motion_render::text::source_text(&ctx, l) {
                        let short: String = d.text.replace(['\r', '\n'], " ").chars().take(24).collect();
                        part += &format!(" \"{short}{}\"", if d.text.chars().count() > 24 { "..." } else { "" });
                    }
                    part
                })
                .collect();
            format!("@{:.2}s: {}", t.seconds(), if parts.is_empty() { "nothing visible".to_string() } else { parts.join("; ") })
        })
        .collect()
}

/// `layout: true` without `times`: three moments spread over `from`-`to`.
pub fn layout_times(from: Tick, to: Tick) -> Vec<Tick> {
    (1..=3).map(|i| Tick(from.0 + (to.0 - from.0) * (2 * i - 1) / 6)).collect()
}

/// `qc.motion {comp?, times?, cues?}`.
pub(crate) fn run(s: &mut Session, p: &Value) -> crate::Result<Value> {
    let cid = crate::commands::comp_id(s, p)?;
    let secs = |v: &Value| v.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(Tick::from_seconds_f64);
    let times: Option<Vec<Tick>> = match p.get("times") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_array()
                .filter(|a| !a.is_empty() && a.len() <= 256)
                .and_then(|a| a.iter().map(secs).collect())
                .ok_or_else(|| crate::commands::bad("qc.motion", "times: 1-256 comp times in seconds"))?,
        ),
    };
    let cues: Vec<Cue> = p
        .get("cues")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(256)
        .filter_map(|c| Some(Cue { name: c["name"].as_str().unwrap_or("cue").to_string(), time: secs(&c["time"])? }))
        .collect();
    let comp = s.project.comp(cid).ok_or_else(|| crate::commands::bad("qc.motion", "no such composition"))?;
    let safe = safe_zone(p.get("safe").and_then(Value::as_str), f64::from(comp.width), f64::from(comp.height))
        .ok_or_else(|| crate::commands::bad("qc.motion", "safe: \"title\" (10% in from each edge) or \"short\" (9:16 app UI)"))?;
    let mut findings = motion(s, cid, times.as_deref(), &cues, None, None, safe);
    if p.get("compact").and_then(Value::as_bool) == Some(true) {
        findings = compact(findings);
    }
    let mut out = json!({"findings": findings, "safe": safe.0});
    if p.get("layout").and_then(Value::as_bool) == Some(true) {
        let at = times.unwrap_or_else(|| layout_times(Tick::ZERO, s.project.comp(cid).map_or(Tick::ZERO, |c| c.duration)));
        out["layout"] = json!(layout(s, cid, &at));
    }
    Ok(out)
}
