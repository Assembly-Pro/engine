//! `qc.captions`: caption quality checks (spec 097 items 17-19). Nothing here changes the project.
//!
//! - **offscreen / safeZone**: a caption's laid-out box (the burn-in layout, `assembly_captions::burn`)
//!   runs off the frame, or into the chosen platform's interface (`assembly_project::safe_zone`).
//! - **contrast**: text colour against the picture under the caption box at the caption's midpoint
//!   (one small program render per caption, captions off), WCAG ratio; below 4.5:1 is a finding
//!   unless the caption has a solid enough background box (counted in) or an outline.
//! - **timing**: `overlap` (same track), `flicker` (a gap under 2 frames between captions), `short`
//!   (on screen under 0.7 s), `cps` (over 17 characters per second), `driftStart` / `driftEnd`
//!   (off the transcript words it came from by more than 0.25 s; the end may linger up to 1 s). A
//!   caption with spoken word timing of its own (`Caption::words`, not `untimed`) is checked against
//!   its first and last word; others match transcript words by their first/last word's text.
//!
//! A word-highlight caption made of one cue per word (same text, back to back) is checked as the one
//! caption the viewer sees. Each finding is one short JSON object:
//! `{id, t, kind, value, limit, edge?}` (caption id, start seconds, check, measured value, threshold).
use assembly_project::safe_zone::{SafeInsets, SafePlatform};
use assembly_project::{Caption, CaptionStyle};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq};
use crate::{EngineError, Result, Session};

const CMD: &str = "qc.captions";
/// A gap shorter than this many frames between two captions reads as a flicker.
const MIN_GAP_FRAMES: i64 = 2;
/// Shortest time a caption needs on screen to be read (a two-word social page still fits).
const MIN_SECS: f64 = 0.7;
/// Reading speed limit, characters (spaces included) per second (Netflix adult: 17-20).
const MAX_CPS: f64 = 17.0;
/// Caption start vs its first spoken word; the end may be early by DRIFT_TOL or late by LINGER.
const DRIFT_TOL: f64 = 0.25;
const LINGER: f64 = 1.0;
/// Spoken words further than this from the caption edge are not its words.
const DRIFT_WINDOW: f64 = 2.0;
/// WCAG AA for text.
const MIN_CONTRAST: f64 = 4.5;
/// Program renders for contrast are this wide, and at most this many per call.
const CONTRAST_WIDTH: f32 = 240.0;
const MAX_CONTRAST: usize = 120;
/// Text reads on any picture with an outline this thick (px at 1080 lines), or a thinner outline plus
/// a shadow, in a colour that itself contrasts with the text.
const OUTLINE_OK: f32 = 2.0;
const OUTLINE_WITH_SHADOW: f32 = 1.0;
const SHADOW_OK: f32 = 2.0;
/// Findings past this are counted in `more`.
const MAX_FINDINGS: usize = 60;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Finding {
    pub id: u64,
    pub t: f64,
    pub kind: &'static str,
    pub value: f64,
    pub limit: f64,
    pub edge: Option<&'static str>,
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

impl Finding {
    fn new(c: &Caption, kind: &'static str, value: f64, limit: f64) -> Self {
        Finding { id: c.id.0, t: r2(c.start.seconds()), kind, value: r2(value), limit: r2(limit), edge: None }
    }

    fn json(&self) -> Value {
        let mut v = json!({"id": self.id, "t": self.t, "kind": self.kind, "value": self.value, "limit": self.limit});
        if let Some(e) = self.edge {
            v["edge"] = json!(e);
        }
        v
    }
}

/// What the viewer sees as one caption: back-to-back cues with the same text (word highlight) merged.
pub(crate) struct Shown<'a> {
    pub first: &'a Caption,
    pub start: Tick,
    pub end: Tick,
    pub text: String,
}

/// `caps` sorted by start, merged into what shows.
pub(crate) fn shown<'a>(caps: &[&'a Caption]) -> Vec<Shown<'a>> {
    let mut out: Vec<Shown<'a>> = vec![];
    for c in caps {
        let text = assembly_project::plain_text(&c.text);
        if let Some(last) = out.last_mut()
            && last.text == text
            && c.start <= last.end
        {
            last.end = last.end.max(c.end());
            continue;
        }
        out.push(Shown { first: c, start: c.start, end: c.end(), text });
    }
    out
}

/// Lowercase letters and digits only, so "Hello," matches the spoken "hello".
fn norm(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Timing of one caption track: overlaps, flicker gaps, too short, too fast, and drift from the
/// transcript `words` (`(start, end, text)` in sequence time; empty = no drift check).
pub(crate) fn timing(track: &[&Caption], fd: Tick, words: &[(Tick, Tick, String)]) -> Vec<Finding> {
    let mut caps = track.to_vec();
    caps.sort_by_key(|c| c.start);
    let mut f = vec![];
    for w in caps.windows(2) {
        let [a, b] = w else { continue };
        if b.start < a.end() {
            f.push(Finding::new(b, "overlap", (a.end() - b.start).seconds(), 0.0));
        }
    }
    let blocks = shown(&caps);
    let min_gap = Tick(fd.0.saturating_mul(MIN_GAP_FRAMES));
    for w in blocks.windows(2) {
        let [a, b] = w else { continue };
        let gap = b.start - a.end;
        if gap > Tick::ZERO && gap < min_gap {
            f.push(Finding::new(b.first, "flicker", gap.seconds(), min_gap.seconds()));
        }
    }
    for b in &blocks {
        let dur = (b.end - b.start).seconds();
        if dur < MIN_SECS {
            f.push(Finding::new(b.first, "short", dur, MIN_SECS));
        }
        let chars = b.text.chars().filter(|c| *c != '\n').count() as f64;
        if dur > 0.0 && chars / dur > MAX_CPS {
            f.push(Finding::new(b.first, "cps", chars / dur, MAX_CPS));
        }
        // a caption with spoken word timing of its own (one cue, not estimated) is checked against
        // its own first/last word; others match the transcript by their first/last word's text
        let own = match (b.first.words.first(), b.first.words.last()) {
            (Some(w0), Some(wn)) if !b.first.untimed && b.end == b.first.end() => Some((b.first.start + w0.start, b.first.start + wn.end)),
            _ => None,
        };
        if own.is_none() && words.is_empty() {
            continue;
        }
        let toks: Vec<String> = b.text.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
        let nearest = |tok: Option<&String>, at: Tick, end: bool| {
            if let Some((s, e)) = own {
                return Some(if end { e } else { s });
            }
            let tok = tok?;
            words
                .iter()
                .map(|w| (if end { w.1 } else { w.0 }, &w.2))
                .filter(|(wt, wtext)| norm(wtext) == *tok && (wt.seconds() - at.seconds()).abs() <= DRIFT_WINDOW)
                .min_by_key(|(wt, _)| (wt.0 - at.0).abs())
                .map(|(wt, _)| wt)
        };
        if let Some(ws) = nearest(toks.first(), b.start, false) {
            let d = (b.start - ws).seconds();
            if d.abs() > DRIFT_TOL {
                f.push(Finding::new(b.first, "driftStart", d, DRIFT_TOL));
            }
        }
        if let Some(we) = nearest(toks.last(), b.end, true) {
            let d = (b.end - we).seconds();
            if d < -DRIFT_TOL {
                f.push(Finding::new(b.first, "driftEnd", d, -DRIFT_TOL));
            } else if d > LINGER {
                f.push(Finding::new(b.first, "driftEnd", d, LINGER));
            }
        }
    }
    f
}

/// The laid-out caption box `[x0, y0, x1, y1]` in a `w`x`h` frame as a viewer sees it: the pixels
/// the burn-in draws at 25%+ opacity (text, outline, box, the solid part of a shadow), not the soft
/// transparent margin of its bitmap, so a look placed inside a safe zone also passes the check. None
/// when nothing draws.
pub(crate) fn caption_box(c: &Caption, style: &CaptionStyle, w: u32, h: u32) -> Option<[f32; 4]> {
    let o = assembly_captions::burn::render_caption(c, style, w as usize, h as usize)?;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for (i, px) in o.px.chunks_exact(4).enumerate() {
        if px[3] >= 0.25 {
            let (x, y) = (i % o.w.max(1), i / o.w.max(1));
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    if x0 == usize::MAX {
        return Some([o.x as f32, o.y as f32, o.x as f32 + o.w as f32, o.y as f32 + o.h as f32]);
    }
    let (ox, oy) = (o.x as f32, o.y as f32);
    Some([ox + x0 as f32, oy + y0 as f32, ox + x1 as f32, oy + y1 as f32])
}

/// Off the frame, or into the platform's interface. Values are the box edge as a share of the frame
/// size; limits the frame edge (0 / 1) or the safe-zone edge.
pub(crate) fn placement(c: &Caption, b: [f32; 4], w: u32, h: u32, safe: SafeInsets) -> Vec<Finding> {
    let (fw, fh) = (w.max(1) as f64, h.max(1) as f64);
    let [x0, y0, x1, y1] = b.map(f64::from);
    let edges = [
        ("left", x0 / fw, f64::from(safe.left), false),
        ("top", y0 / fh, f64::from(safe.top), false),
        ("right", x1 / fw, 1.0 - f64::from(safe.right), true),
        ("bottom", y1 / fh, 1.0 - f64::from(safe.bottom), true),
    ];
    let mut f = vec![];
    // Half a pixel of slack: the box is rounded outwards.
    let eps = 0.5 / fw.max(fh);
    for (edge, v, limit, far) in edges {
        let (off, frame) = if far { (v > 1.0 + eps, 1.0) } else { (v < -eps, 0.0) };
        let unsafe_ = if far { v > limit + eps } else { v < limit - eps };
        let finding = if off {
            Finding { edge: Some(edge), ..Finding::new(c, "offscreen", v, frame) }
        } else if unsafe_ {
            Finding { edge: Some(edge), ..Finding::new(c, "safeZone", v, limit) }
        } else {
            continue;
        };
        f.push(finding);
    }
    f
}

fn lum_linear(r: f64, g: f64, b: f64) -> f64 {
    (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 1.0)
}

/// Relative luminance of an sRGB colour (alpha ignored).
pub(crate) fn lum(c: [u8; 4]) -> f64 {
    let l = |v: u8| f64::from(assembly_color::srgb_to_linear(f32::from(v) / 255.0));
    lum_linear(l(c[0]), l(c[1]), l(c[2]))
}

/// WCAG contrast ratio of two relative luminances.
pub(crate) fn ratio(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The caption has an edge that reads on any picture: a thick enough outline (or outline plus shadow)
/// in a colour contrasting with the text.
pub(crate) fn outlined(style: &CaptionStyle) -> bool {
    let t = lum(style.color);
    let outline = style.outline_color[3] >= 192 && ratio(t, lum(style.outline_color)) >= MIN_CONTRAST;
    let shadow = style.shadow_color[3] >= 128 && ratio(t, lum(style.shadow_color)) >= MIN_CONTRAST;
    outline && (style.outline >= OUTLINE_OK || style.outline >= OUTLINE_WITH_SHADOW && shadow && style.shadow >= SHADOW_OK)
}

/// Contrast of the caption text against `under`: the linear-light luminances of the picture pixels
/// under its box. A background box is counted in (it covers the picture by its alpha). The ratio is
/// against the median background, for the text colour and the highlight colour (the worse one).
pub(crate) fn contrast(style: &CaptionStyle, under: &mut [f64]) -> Option<f64> {
    if under.is_empty() {
        return None;
    }
    if style.background {
        let a = f64::from(style.background_color[3]) / 255.0;
        let bl = lum(style.background_color);
        under.iter_mut().for_each(|l| *l = a * bl + (1.0 - a) * *l);
    }
    under.sort_by(f64::total_cmp);
    let bg = *under.get(under.len() / 2)?;
    let text = ratio(lum(style.color), bg);
    Some(style.active_look().color.map_or(text, |h| text.min(ratio(lum(h), bg))))
}

/// The call's platform; None = each track's own safe zone (its platform, else its reserve, else all platforms).
fn platform_p(p: &Value) -> Result<Option<SafePlatform>> {
    match p.get("platform") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => SafePlatform::from_id(id).map(Some).ok_or_else(|| bad(CMD, "platform: tiktok|reels|shorts|all")),
        Some(_) => Err(bad(CMD, "platform: tiktok|reels|shorts|all")),
    }
}

fn qc_captions(s: &mut Session, p: &Value) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?;
    let (w, h) = (q.settings.width, q.settings.height);
    let platform = platform_p(p)?;
    let track_safe = |st: &CaptionStyle| match platform {
        Some(pl) => pl.insets(w, h),
        None => {
            let [x0, y0, x1, y1] = crate::caption_place::track_zone(st, w, h);
            let (fw, fh) = (w.max(1) as f32, h.max(1) as f32);
            SafeInsets { left: x0 / fw, top: y0 / fh, right: 1.0 - x1 / fw, bottom: 1.0 - y1 / fh }
        }
    };
    let at = |k: &str| {
        p.get(k)
            .filter(|v| !v.is_null())
            .map(|v| v.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(Tick::from_seconds_f64).ok_or_else(|| bad(CMD, format!("{k}: seconds"))))
    };
    let from = at("from").transpose()?.unwrap_or(Tick::ZERO);
    let to = at("to").transpose()?.unwrap_or(Tick(i64::MAX));
    if to <= from {
        return Err(bad(CMD, "the range is empty: from must be before to"));
    }
    let check_contrast = match p.get("contrast") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "contrast: true or false"))?,
    };
    let fd = q.settings.frame_rate.frame_duration();
    let words = crate::qc::timeline_words(s, q);
    let mut f: Vec<Finding> = vec![];
    let mut skipped: Vec<String> = vec![];
    if words.is_empty() {
        skipped.push("driftStart/driftEnd: no transcript".into());
    }
    // (caption, effective style, show midpoint) for the contrast renders.
    let mut look: Vec<(Caption, CaptionStyle, Tick, [f32; 4])> = vec![];
    for t in q.caption_tracks.iter().filter(|t| t.enabled) {
        let caps: Vec<&Caption> = t.captions.iter().filter(|c| c.end() > from && c.start < to).collect();
        let safe = track_safe(&t.style);
        f.extend(timing(&caps, fd, &words));
        let mut sorted = caps.clone();
        sorted.sort_by_key(|c| c.start);
        for b in shown(&sorted) {
            // Styled (baked) captions are pictures: nothing to lay out.
            if !b.first.media.is_empty() {
                continue;
            }
            let style = b.first.style.apply(&t.style);
            let Some(bx) = caption_box(b.first, &t.style, w, h) else { continue };
            f.extend(placement(b.first, bx, w, h, safe));
            if check_contrast && !outlined(&style) {
                look.push((b.first.clone(), style, Tick(b.start.0 + (b.end.0 - b.start.0) / 2), bx));
            }
        }
    }
    if look.len() > MAX_CONTRAST {
        skipped.push(format!("contrast: {} captions not checked; pass from/to", look.len() - MAX_CONTRAST));
        look.truncate(MAX_CONTRAST);
    }
    if !look.is_empty() {
        let scale = (CONTRAST_WIDTH / w.max(1) as f32).min(1.0);
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let opts = assembly_render::RenderOptions { scale, captions: false, ..Default::default() };
        for (c, style, mid, bx) in look {
            let img = assembly_render::render_sequence(&s.project, seq_id, mid, opts, &provider);
            let (iw, ih) = (img.w as f32, img.h as f32);
            let k = iw / w.max(1) as f32;
            let [x0, y0, x1, y1] = bx.map(|v| v * k);
            let (x0, x1) = (x0.max(0.0).floor() as usize, x1.min(iw).ceil() as usize);
            let (y0, y1) = (y0.max(0.0).floor() as usize, y1.min(ih).ceil() as usize);
            let mut under = Vec::with_capacity(x1.saturating_sub(x0) * y1.saturating_sub(y0));
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * img.w + x) * 4;
                    if let Some(px) = img.px.get(i..i + 3) {
                        under.push(lum_linear(f64::from(px[0]), f64::from(px[1]), f64::from(px[2])));
                    }
                }
            }
            if let Some(r) = contrast(&style, &mut under).filter(|r| *r < MIN_CONTRAST) {
                f.push(Finding::new(&c, "contrast", r, MIN_CONTRAST));
            }
        }
    }
    f.sort_by(|a, b| a.t.total_cmp(&b.t));
    let more = f.len().saturating_sub(MAX_FINDINGS);
    let mut out =
        json!({"findings": f.iter().take(MAX_FINDINGS).map(Finding::json).collect::<Vec<_>>(), "platform": platform.map_or("track", SafePlatform::id)});
    if more > 0 {
        out["more"] = json!(more);
    }
    if !skipped.is_empty() {
        out["skipped"] = json!(skipped);
    }
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Check Captions",
        menu: &[],
        shortcut: None,
        params: "{platform?: tiktok|reels|shorts|all (safe zone; default each track's own: its platform, else its reserve / captions.position safe, else all; 9:16 only, square/landscape use 6%/10% margins), from? seconds, to? seconds, contrast?: bool (default true)} checks the active sequence's captions; findings: [{id (caption), t (start s), kind, value, limit, edge?}]: offscreen/safeZone (value = box edge as share of frame, edge left|top|right|bottom), contrast (WCAG ratio < 4.5 vs the picture under it; box and outline count), overlap (s), flicker (gap s < 2 frames), short (s < 0.7), cps (chars/s > 17), driftStart/driftEnd (s vs transcript words; end may linger 1 s); `more` = findings past 60; `skipped` names checks that could not run",
        enabled: has_seq,
        run: qc_captions,
        journal: false,
    }]
}
