//! The `warn:` line (lane mid-checks, 2026-12-07): picture problems an agent can't see from text and a few stills,
//! measured on the rendered program after every build, `check` and export, on both sides of the A/B. Silent when
//! fine. One line, each item `<m:ss> <what> -> <how to look/fix>` (a "fix before you finish" head and a NOT FINISHED
//! check verdict were tried on 12-08: ~10% more cost, no better edits; dropped):
//!
//! ```text
//! warn: 0:00 black strip right edge 5% -> scale/position to cover frame; 0:05 cut to black x6 (0.5-0.8s) -> cut straight, or fade on purpose
//! ```
//!
//! Items (each cheap: a few small renders, under ~2 s on a 1-minute 1080p edit):
//! - **key colour left**: a footage clip that is keyed (a keyer effect, or footage stacked over other picture that
//!   renders partly see-through), rendered alone: the share of the pixels it keeps that are still the key's hue.
//! - **cuts to black**: program frames fully black for 0.4 s or more inside the edit, between spoken lines, not on a
//!   timeline transition, not at the start or end (a quick dip through black is a transition style).
//! - **black strip / bars**: a flat black band at one edge of the program frame while footage plays (bars on two
//!   opposite edges in only some shots too; bars kept through the whole edit are a look and stay silent).
//! - **text over a face**: a caption or a page's text box (its recorded snapshot) over a face the system face finder
//!   sees in the footage under it; and over the static object in front of the person (a mic, `source:`'s `in front`).
//! - **graphic over a face**: any other page / graphic drawn over a face that still shows (a glow, a shape, a card
//!   fading in or out), measured on the graphics rendered alone; even full-frame layers (grade, vignette, letterbox,
//!   grain, a full card that hides the picture) are left out ([`graphic_cover`]).
//! - **joins**: joins still rough in the sound (moved here from the readout's old `unsure:` line).
//!
//! Other lanes add items with [`push_warn`].
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use assembly_project::keyframe::ParamValue;
use assembly_project::{ItemId, ItemKind, MediaRef, Project, Sequence, TrackItem};
use assembly_time::Tick;
use serde_json::Value;

use crate::Session;
use crate::readout::mss;

/// Longest warn line; items past it are counted.
const LINE_MAX: usize = 300;
/// Program samples for black frames and edge strips: one every STEP seconds, at most MAX_SAMPLES, SMALL_W px wide.
const STEP: f64 = 0.4;
const MAX_SAMPLES: usize = 240;
const SMALL_W: f32 = 160.0;
/// Keyed clips: rendered alone at KEY_W px, at most KEY_SAMPLES times; more than KEY_SHARE of the kept pixels in the
/// key's hue (within KEY_HUE degrees) is colour left over.
const KEY_W: f32 = 480.0;
const KEY_SAMPLES: usize = 6;
const KEY_HUE: f32 = 30.0;
const KEY_SHARE: f64 = 0.004;
/// Text over faces: footage rendered at FACE_W px, at most FACE_SAMPLES moments with text on screen; a face counts
/// from FACE_MIN of the frame height, and is covered when text hides FACE_COVER of it.
const FACE_W: f32 = 360.0;
const FACE_SAMPLES: usize = 10;
const FACE_MIN: f32 = 0.06;
const FACE_COVER: f32 = 0.15;
/// Graphics over faces: a face-box pixel is covered when the graphics' cover there is GFX_COVER over the frame's even
/// floor; the face still shows while the graphics leave GFX_SEEN of it (frames blend in linear light: a face under a
/// 90% card still reads, B NEW2 r1's end card at 0:45). Each graphic's entrance and exit (one
/// frame in, one frame before its end) is looked at too: the EDGE_SAMPLES that draw the most (graphics alone first:
/// the footage is decoded and faces found only where text or a drawn graphic is on screen).
const GFX_COVER: f32 = 0.3;
const GFX_SEEN: f32 = 0.05;
const EDGE_SAMPLES: usize = 6;
/// Graphics covering less than this share of the frame (past its floor) can't cover a face: no face looked for.
const GFX_SOME: f32 = 0.005;
/// A black dip sits between spoken lines when words are heard within this many seconds on both sides; it is a cut
/// to black (not a quick dip through black, a transition style) when black holds DIP_MIN seconds or more.
const DIP_SPEECH: f64 = 2.0;
const DIP_MIN: f64 = 0.4;

/// One item for the warn line: `<m:ss> <what> -> <how>` at `at` seconds (items are sorted by time).
pub fn push_warn(items: &mut Vec<(f64, String)>, at: f64, what: &str, how: &str) {
    items.push((at, format!("{} {what} -> {how}", mss(at))));
}

/// The warn line of the open sequence (`warn: ...`), or None when nothing is wrong.
pub fn line(s: &mut Session) -> Option<String> {
    format_line(items(s))
}

/// Every automatic check of the open sequence: the warn line (picture items + the look check's mismatches) and the
/// look fact (`grain 0.6% coarse (heavy for 1080p)`); each None when fine.
pub fn checks(s: &mut Session) -> (Option<String>, Option<String>) {
    // every frame the checks render is one they ask for: decoders leave out the pictures on the way that nothing
    // references (each asked-for frame decodes exactly as it would otherwise; `with_catch_up`)
    let (mut all, mut look) = assembly_media::cancel::with_catch_up(Some(Tick::ZERO), || items_with(s, crate::look_check::report));
    // picture problems first, the look mismatches after them: a long line cut at `+N more` keeps the problems
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    look.warn.sort_by(|a, b| a.0.total_cmp(&b.0));
    all.extend(look.warn);
    (format_sorted(all), look.grain)
}

fn format_line(mut items: Vec<(f64, String)>) -> Option<String> {
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    format_sorted(items)
}

/// The warn line of `items` in the order given.
fn format_sorted(mut items: Vec<(f64, String)>) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    // the same item said twice (two checks seeing one problem at one moment) is said once
    items.dedup_by(|a, b| a.1 == b.1);
    let mut l = "warn: ".to_string();
    let n = items.len();
    for (i, (_, it)) in items.iter().enumerate() {
        let more = format!("; +{} more", n - i);
        let sep = if i == 0 { "" } else { "; " };
        if l.chars().count() + sep.len() + it.chars().count() + if i + 1 < n { more.len() } else { 0 } > LINE_MAX && i > 0 {
            l.push_str(&more);
            return Some(l);
        }
        l.push_str(sep);
        l.push_str(it);
    }
    Some(l)
}

/// Every warn item of the open sequence.
pub fn items(s: &mut Session) -> Vec<(f64, String)> {
    items_with(s, |_| ()).0
}

/// [`items`], and `also` run while the program pass renders (the checks wait on decoders, not on the CPU).
fn items_with<R>(s: &mut Session, also: impl FnOnce(&Session) -> R) -> (Vec<(f64, String)>, R) {
    let Some(seq) = s.state.active_sequence else { return (Vec::new(), also(s)) };
    let Some(q) = s.project.sequence(seq).cloned() else { return (Vec::new(), also(s)) };
    let dur = q.duration().seconds();
    let mut out = Vec::new();
    if dur <= 0.0 {
        return (out, also(s));
    }
    let debug = std::env::var_os("ASSEMBLY_WARN_DEBUG").is_some();
    let t0 = std::time::Instant::now();
    // the program samples render on decoders of their own while the other checks run here; their items keep the
    // order they had one after another (program, key, faces, joins)
    let (times, jobs) = program_jobs(seq, &q);
    let (project, pool, services) = (s.project.clone(), s.media.lane_pool(), s.services.clone());
    let catch_up = assembly_media::cancel::catch_up();
    let program = move || assembly_media::cancel::with_catch_up(catch_up, || crate::qc::render_frames_on(&project, &pool, &services, &jobs));
    let mut rest = Vec::new();
    let mut timing = [0.0; 3];
    let others = |s: &mut Session| {
        key_left(s, seq, &q, &mut rest, debug);
        timing[0] = t0.elapsed().as_secs_f64();
        text_over_faces(s, seq, &q, &mut rest, debug);
        timing[1] = t0.elapsed().as_secs_f64();
        for at in crate::readout::rough_joins(s, seq, &q) {
            push_warn(&mut rest, at, "join cuts into sound", &format!("look at={:.1}, cut.join", at));
        }
        let r = also(s);
        timing[2] = t0.elapsed().as_secs_f64();
        r
    };
    let (frames, r) = if cfg!(target_arch = "wasm32") {
        let frames = program();
        (frames, others(s))
    } else {
        std::thread::scope(|sc| {
            let h = sc.spawn(program);
            let r = others(s);
            (h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)), r)
        })
    };
    let t1 = t0.elapsed().as_secs_f64();
    program_pass(s, seq, &q, &times, frames, &mut out, debug);
    out.extend(rest);
    if debug {
        eprintln!(
            "warn timing: key {:.2}s, faces {:.2}s, joins+look {:.2}s, program frames ready {t1:.2}s, total {:.2}s",
            timing[0],
            timing[1] - timing[0],
            timing[2] - timing[1],
            t0.elapsed().as_secs_f64()
        );
    }
    (out, r)
}

// ------------------------------------------------------------------ helpers

/// A clip of real footage (a media file or a nest; not a page, a graphic or a generator).
fn is_footage(p: &Project, c: &TrackItem) -> bool {
    let Some(it) = p.item(c.item) else { return false };
    if it.metadata.contains_key("capture.dir") {
        return false;
    }
    match &it.kind {
        ItemKind::Media(m) => matches!(m.media, MediaRef::File { .. }),
        ItemKind::Sequence(_) | ItemKind::Subclip { .. } => true,
        _ => false,
    }
}

fn on_at(c: &TrackItem, t: f64) -> bool {
    c.enabled && c.start.seconds() <= t && t < c.end().seconds()
}

/// Footage on screen at `t` (any enabled video track).
fn footage_at(p: &Project, q: &Sequence, t: f64) -> bool {
    q.video_tracks.iter().filter(|tr| tr.enabled).flat_map(|tr| tr.items.iter()).any(|c| on_at(c, t) && is_footage(p, c))
}

fn luma(p: &[u8]) -> f32 {
    0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
}

/// A render of `seq` of `project` (a changed copy of the session's) at `t`, `w` px wide, as a job for
/// [`crate::qc::render_each`] (which gives linear premultiplied RGBA).
fn copy_job(project: Arc<Project>, seq: ItemId, t: f64, w: f32) -> (Arc<Project>, crate::qc::FrameJob) {
    let sw = project.sequence(seq).map_or(1920, |q| q.settings.width).max(1) as f32;
    let opts = assembly_render::RenderOptions { scale: (w / sw).min(1.0), captions: false, ..Default::default() };
    (project, (seq, Tick::from_seconds_f64(t), opts))
}

/// A copy of the project whose sequence `seq` keeps only the video clips `keep` says.
fn only_clips(s: &Session, seq: ItemId, keep: impl Fn(&Project, &TrackItem) -> bool) -> Arc<Project> {
    let mut p = (*s.project).clone();
    let snapshot = s.project.clone();
    if let Some(q) = p.sequence_mut(seq) {
        for c in q.video_tracks.iter_mut().flat_map(|t| t.items.iter_mut()) {
            c.enabled = c.enabled && keep(&snapshot, c);
        }
        for t in q.caption_tracks.iter_mut() {
            t.enabled = false;
        }
    }
    Arc::new(p)
}

// ------------------------------------------------------------------ program pass: black dips, edge strips

/// A flat black band at each edge of a frame (top, bottom, left, right): its share of the width / height (0 when
/// none) and whether it ends on a straight edge (the picture right inside it has content along most of its length,
/// not the dark around a keyed subject or a vignette fading out).
pub(crate) fn edge_bands(rgba: &[u8], w: usize, h: usize) -> [(f64, bool); 4] {
    if w < 16 || h < 16 || rgba.len() < w * h * 4 {
        return [(0.0, false); 4];
    }
    let px = |x: usize, y: usize| luma(&rgba[(y * w + x) * 4..(y * w + x) * 4 + 3]);
    // (lines from the edge that are flat black, then whether the line inside has content along 70% of it)
    let band = |len: usize, across: usize, at: &dyn Fn(usize, usize) -> f32| -> (f64, bool) {
        let flat = |i: usize| {
            let (mut sum, mut hi) = (0.0f32, 0.0f32);
            for j in 0..across {
                let v = at(i, j);
                sum += v;
                hi = hi.max(v);
            }
            sum / across as f32 <= 5.0 && hi <= 16.0
        };
        let n = (0..len / 3).take_while(|i| flat(*i)).count();
        if n == 0 || n >= len / 3 {
            return (0.0, false);
        }
        let lit = (0..across).filter(|j| at(n, *j) > 8.0).count();
        (n as f64 / len as f64, lit as f64 >= 0.7 * across as f64)
    };
    [band(h, w, &|i, j| px(j, i)), band(h, w, &|i, j| px(j, h - 1 - i)), band(w, h, &|i, j| px(i, j)), band(w, h, &|i, j| px(w - 1 - i, j))]
}

/// A black program frame: mean level under 5, and 99% of it under 18 (0-255).
fn black_frame(rgba: &[u8]) -> bool {
    let mut l: Vec<u8> = rgba.chunks_exact(4).map(|p| luma(p) as u8).collect();
    if l.is_empty() {
        return false;
    }
    let mean = l.iter().map(|v| f32::from(*v)).sum::<f32>() / l.len() as f32;
    let k = (l.len() * 99 / 100).min(l.len() - 1);
    let p99 = *l.select_nth_unstable(k).1;
    mean < 5.0 && p99 < 18
}

/// The program pass's samples: one every STEP seconds (at most MAX_SAMPLES), SMALL_W px wide, captions on.
fn program_jobs(seq: ItemId, q: &Sequence) -> (Vec<f64>, Vec<crate::qc::FrameJob>) {
    let dur = q.duration().seconds();
    let step = STEP.max(dur / MAX_SAMPLES as f64);
    let n = ((dur / step).floor() as usize).max(1);
    let times: Vec<f64> = (0..n).map(|i| (i as f64 + 0.5) * step).filter(|t| *t < dur).collect();
    let opts = assembly_render::RenderOptions { scale: SMALL_W / q.settings.width.max(1) as f32, captions: true, ..Default::default() };
    let jobs = times.iter().map(|t| (seq, Tick::from_seconds_f64(*t), opts)).collect();
    (times, jobs)
}

/// Black dips and edge strips in the program samples (`frames`, rendered at `times`, [`program_jobs`]).
fn program_pass(s: &mut Session, seq: ItemId, q: &Sequence, times: &[f64], frames: Vec<(usize, usize, Vec<u8>)>, out: &mut Vec<(f64, String)>, debug: bool) {
    let dur = q.duration().seconds();
    let step = STEP.max(dur / MAX_SAMPLES as f64);
    let black: Vec<bool> = frames.iter().map(|(_, _, px)| black_frame(px)).collect();
    // ---- dips to black
    let words: Vec<(f64, f64)> = {
        let mut w = crate::transcript::sequence_words(s);
        if w.is_empty() {
            w = crate::transcript::nested_words(s);
        }
        w.into_iter().map(|w| (w.start.seconds(), w.end.seconds())).collect()
    };
    let transitions: Vec<(f64, f64)> = q.video_tracks.iter().flat_map(|t| t.transitions.iter()).map(|tr| (tr.start.seconds(), tr.end().seconds())).collect();
    let fd = q.settings.frame_rate.frame_duration().seconds().max(1.0 / 120.0);
    let fine = assembly_render::RenderOptions { scale: 64.0 / q.settings.width.max(1) as f32, captions: true, ..Default::default() };
    // the first black frame from `from` on (frame by frame, at most up to `to`), or `to`
    let first = |s: &Session, from: f64, to: f64, want: bool| -> f64 {
        let ts: Vec<f64> = (0..).map(|k| from + k as f64 * fd).take_while(|t| *t < to).take(12).collect();
        let jobs: Vec<crate::qc::FrameJob> = ts.iter().map(|t| (seq, Tick::from_seconds_f64(*t), fine)).collect();
        let got = crate::qc::render_frames(s, &jobs);
        ts.iter().zip(&got).find(|(_, (_, _, px))| black_frame(px) == want).map_or(to, |(t, _)| *t)
    };
    let mut dips: Vec<(f64, f64)> = Vec::new();
    let mut i = 0;
    while i < black.len() {
        if !black[i] {
            i += 1;
            continue;
        }
        let a = i;
        while i < black.len() && black[i] {
            i += 1;
        }
        let b = i - 1;
        if a == 0 || i == black.len() {
            continue; // from the start or to the end: an opening or a fade out
        }
        let (Some(pa), Some(ta), Some(tb), Some(na)) = (times.get(a - 1), times.get(a), times.get(b), times.get(i)) else { continue };
        // the black hold to the frame: a quick dip through black (a few frames) is a transition style, a hold is a gap
        let (t0, t1) = (first(s, *pa, *ta, true), first(s, *tb, *na, false));
        if t1 - t0 < DIP_MIN {
            continue;
        }
        let mid = (t0 + t1) / 2.0;
        if transitions.iter().any(|(x, y)| *x < t1 && t0 < *y) {
            continue; // a transition on the timeline: a fade made on purpose
        }
        let gap = !q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).any(|c| on_at(c, mid));
        if gap && crate::readout::guidance_in_engine() {
            continue; // an empty stretch of timeline: the readout's `missing: black` says it
        }
        // empty timeline between two different nested sequences (a reel of separate pieces, e.g. shorts on a
        // review timeline): black between pieces, not a cut inside one
        let nest = |c: &TrackItem| s.project.sequence(c.item).map(|_| c.item);
        let clips = || q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).filter(|c| c.enabled);
        let before = clips().filter(|c| c.end().seconds() <= mid).max_by(|a, b| a.end().cmp(&b.end())).and_then(nest);
        let after = clips().filter(|c| c.start.seconds() >= mid).min_by(|a, b| a.start.cmp(&b.start)).and_then(nest);
        if gap && before.is_some() && after.is_some() && before != after {
            continue;
        }
        let between = words.is_empty()
            || (words.iter().any(|w| w.1 <= t0 + step && t0 - w.1 <= DIP_SPEECH) && words.iter().any(|w| w.0 >= t1 - step && w.0 - t1 <= DIP_SPEECH));
        if between {
            dips.push((t0, t1 - t0));
        }
    }
    if let Some((t, _)) = dips.first() {
        let (lo, hi) = dips.iter().fold((f64::MAX, 0.0f64), |(lo, hi), d| (lo.min(d.1), hi.max(d.1)));
        let what = if dips.len() == 1 { format!("cut to black {lo:.1}s") } else { format!("cut to black x{} ({lo:.1}-{hi:.1}s)", dips.len()) };
        push_warn(out, *t, &what, "cut straight, or fade on purpose");
    }
    // ---- edge strips and bars, while footage plays (not on black frames)
    let mut bands: Vec<(f64, [(f64, bool); 4])> = Vec::new();
    for ((t, (w, h, px)), blk) in times.iter().zip(&frames).zip(&black) {
        if *blk || !footage_at(&s.project, q, *t) {
            continue;
        }
        bands.push((*t, edge_bands(px, *w, *h)));
    }
    if debug {
        let blacks: Vec<String> = times.iter().zip(&black).filter(|(_, b)| **b).map(|(t, _)| format!("{t:.2}")).collect();
        eprintln!("warn program: {} samples, black at [{}]", times.len(), blacks.join(","));
        for (t, b) in bands.iter().filter(|(_, b)| b.iter().any(|x| x.0 > 0.0)) {
            eprintln!("warn bands @{t:.2}: top {:?} bottom {:?} left {:?} right {:?}", b[0], b[1], b[2], b[3]);
        }
    }
    if bands.is_empty() {
        return;
    }
    const MIN: f64 = 0.01;
    // bars on two opposite edges (alike within 1.5% of the frame, one ending on a straight edge; dark grading alone is
    // not bars): a letterbox look when kept through the edit
    let pair = |b: &[(f64, bool); 4], i: usize| b[i].0 >= MIN && b[i + 1].0 >= MIN && (b[i].0 - b[i + 1].0).abs() <= 0.015 && (b[i].1 || b[i + 1].1);
    for (i, side) in [(0usize, "bars top+bottom"), (2, "bars left+right")] {
        let with: Vec<f64> = bands.iter().filter(|(_, b)| pair(b, i)).map(|(t, _)| *t).collect();
        // kept through the edit: counted on the flat bands alone (a dark shot hides where a bar ends)
        let throughout = bands.iter().filter(|(_, b)| b[i].0 >= MIN && b[i + 1].0 >= MIN && (b[i].0 - b[i + 1].0).abs() <= 0.015).count();
        if with.len() >= 2 && (throughout as f64) < 0.8 * bands.len() as f64 {
            push_warn(out, with[0], &format!("{side} in {} of {} shots sampled", with.len(), bands.len()), "scale to fill, or bars throughout");
        }
    }
    // one edge only, ending on a straight edge: a strip the picture doesn't cover
    for (i, side) in ["top", "bottom", "left", "right"].iter().enumerate() {
        let opposite = i ^ 1;
        let with: Vec<(f64, f64)> = bands.iter().filter(|(_, b)| b[i].0 >= MIN && b[i].1 && b[opposite].0 < MIN).map(|(t, b)| (*t, b[i].0)).collect();
        if let Some((t, share)) = with.first().filter(|_| with.len() >= 2) {
            let most = with.iter().map(|x| x.1).fold(*share, f64::max);
            push_warn(out, *t, &format!("black strip {side} edge {:.0}%", (most * 100.0).max(1.0)), "scale/position to cover frame");
        }
    }
    // a source's own black bars (`source:` black bars ...) showing in the program, uneven ones too (bundle-11): the
    // top footage clip there has them and the frame has a black band on one of those sides
    let mut named: Vec<ItemId> = Vec::new();
    for (t, b) in &bands {
        let top = q.video_tracks.iter().rev().filter(|tr| tr.enabled).flat_map(|tr| tr.items.iter()).find(|c| on_at(c, *t) && is_footage(&s.project, c));
        let Some(c) = top else { continue };
        let Some(it) = s.project.item(c.item) else { continue };
        let Some(bars) = it.metadata.get(crate::edges::META_BARS).filter(|b| b.starts_with("black bars")) else { continue };
        let shown = [(2usize, "left"), (0, "top"), (3, "right"), (1, "bottom")].iter().any(|(i, side)| b[*i].0 >= MIN && bars.contains(side));
        if !shown || named.contains(&c.item) {
            continue;
        }
        named.push(c.item);
        // the zoom that fills the frame: the picture left between the bars on the tighter axis
        let pct = |side: &str| bars.split(side).nth(1).and_then(|r| r.trim().split('%').next()?.trim().parse::<f64>().ok()).unwrap_or(0.0) / 100.0;
        let left = 1.0 - pct("left") - pct("right");
        let tall = 1.0 - pct("top") - pct("bottom");
        let zoom = 1.0 / left.min(tall).max(0.1);
        let name: String = it.name.chars().take(16).collect();
        push_warn(out, *t, &format!("\"{name}…\" shows its own {bars}"), &format!("scale {zoom:.1}x to fill, crop, or another shot"));
    }
}

// ------------------------------------------------------------------ key colour left

/// The key colour of a keyer effect on the clip or its master clip: Some(hue) for a keyer (its colour's hue, green
/// when it has none), None when the clip has no keyer.
fn keyer_hue(p: &Project, c: &TrackItem) -> Option<f32> {
    let master = p.item(c.item).map(|i| i.effects.as_slice()).unwrap_or_default();
    let fx = c.effects.iter().chain(master.iter()).filter(|e| e.enabled).find(|e| e.effect.contains("key") && !e.effect.contains("luma"))?;
    let col = ["key_color", "color", "keyColor"].iter().find_map(|k| match fx.params.get(*k).map(|p| &p.value) {
        Some(ParamValue::Color(c)) => Some(*c),
        _ => None,
    });
    Some(col.and_then(|c| hue(c[0], c[1], c[2])).unwrap_or(120.0))
}

/// Hue in degrees of an RGB colour, None when grey.
fn hue(r: f32, g: f32, b: f32) -> Option<f32> {
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let c = hi - lo;
    if c <= 1e-6 {
        return None;
    }
    let h = if hi == r {
        60.0 * (((g - b) / c).rem_euclid(6.0))
    } else if hi == g {
        60.0 * ((b - r) / c + 2.0)
    } else {
        60.0 * ((r - g) / c + 4.0)
    };
    Some(h)
}

/// Key colour a keyed clip still shows, as a share of the pixels it keeps (alpha over half): every pixel left at
/// least faintly visible (alpha 3%+) whose own colour is the key's hue counts by its alpha (a half-keyed smudge
/// counts half). (share, kept share of the frame).
pub(crate) fn key_residue(px: &[f32], key_hue: f32) -> (f64, f64) {
    let (mut kept, mut left, mut all) = (0usize, 0f64, 0usize);
    for p in px.chunks_exact(4) {
        all += 1;
        let a = p[3];
        if a >= 0.5 {
            kept += 1;
        }
        if a < 0.03 {
            continue;
        }
        let c = |v: f32| assembly_color::linear_to_srgb_u8((v / a).clamp(0.0, 1.0));
        let (r, g, b) = (c(p[0]), c(p[1]), c(p[2]));
        let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
        let chroma = hi - lo;
        if chroma < 6 || f32::from(chroma) < 0.35 * f32::from(hi) {
            continue;
        }
        if let Some(h) = hue(f32::from(r), f32::from(g), f32::from(b)) {
            let d = (h - key_hue).abs();
            if d.min(360.0 - d) <= KEY_HUE {
                left += f64::from(a.min(1.0));
            }
        }
    }
    (if kept == 0 { 0.0 } else { left / kept as f64 }, kept as f64 / all.max(1) as f64)
}

fn key_left(s: &mut Session, seq: ItemId, q: &Sequence, out: &mut Vec<(f64, String)>, debug: bool) {
    let p = s.project.clone();
    // keyed candidates: (track index, clip, key hue, known keyer); footage over other picture may be keyed by its file
    let mut cands: Vec<(usize, &TrackItem, f32, bool)> = Vec::new();
    for (ti, t) in q.video_tracks.iter().enumerate().filter(|(_, t)| t.enabled) {
        for c in t.items.iter().filter(|c| c.enabled && is_footage(&p, c)) {
            if let Some(h) = keyer_hue(&p, c) {
                cands.push((ti, c, h, true));
            } else if q.video_tracks[..ti]
                .iter()
                .filter(|u| u.enabled)
                .flat_map(|u| u.items.iter())
                .any(|u| u.enabled && u.start < c.end() && c.start < u.end())
            {
                cands.push((ti, c, 120.0, false));
            }
        }
    }
    if cands.is_empty() {
        return;
    }
    // the longest candidates first, one sample each (its middle), at most KEY_SAMPLES
    cands.sort_by_key(|c| std::cmp::Reverse(c.1.end() - c.1.start));
    let mut hits: Vec<(f64, f64)> = Vec::new();
    // each candidate rendered alone, side by side (each is a seek of its own)
    let mid = |c: &TrackItem| (c.start.seconds() + c.end().seconds()) / 2.0;
    let jobs: Vec<_> = cands.iter().take(KEY_SAMPLES).map(|(_, c, _, _)| copy_job(only_clips(s, seq, |_, x| x.id == c.id), seq, mid(c), KEY_W)).collect();
    let residues = crate::qc::render_each(s, &jobs, |img| (img.w, img.h, img.px));
    for ((_, c, h, known), (_, _, px)) in cands.iter().take(KEY_SAMPLES).zip(residues) {
        let (id, t) = (c.id, mid(c));
        let (share, kept) = key_residue(&px, *h);
        if debug {
            eprintln!("warn key @{t:.2} clip {}: key hue {h:.0}, keyed {known}, kept {kept:.3}, left {share:.4}", id.0);
        }
        // a file keyed elsewhere shows as see-through; a clip that fills the frame is not keyed at all
        if !known && kept > 0.95 {
            continue;
        }
        if share > KEY_SHARE {
            hits.push((t, share));
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((t, _)) = hits.first() {
        let worst = hits.iter().map(|h| h.1).fold(0.0, f64::max);
        let more = if hits.len() > 1 { format!(", {} shots", hits.len()) } else { String::new() };
        push_warn(out, *t, &format!("key colour left round subject ({:.1}%{more})", worst * 100.0), "refine key, despill edges");
    }
}

// ------------------------------------------------------------------ text over faces

/// A page's recorded snapshot (`capture.json`): its size, frame rate, start and per-frame text boxes (page px).
struct Snap {
    w: f32,
    h: f32,
    fps: f64,
    t0: f64,
    frames: Vec<Vec<[f32; 4]>>,
}

fn read_snap(dir: &str) -> Option<Snap> {
    let t = std::fs::read_to_string(Path::new(dir).join("capture.json")).ok()?;
    let v: Value = serde_json::from_str(&t).ok()?;
    let frames = v["frames"]
        .as_array()?
        .iter()
        .map(|f| {
            f["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|it| it["k"] == "text" && it["op"].as_f64().unwrap_or(1.0) >= 0.35)
                .filter(|it| !it["text"].as_str().unwrap_or("").trim().is_empty())
                .filter_map(|it| {
                    let m: Vec<f32> = it["m"].as_array()?.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect();
                    let [a, _, _, d, e, f] = m.as_slice() else { return None };
                    let size = it["font"]["size"].as_f64().unwrap_or(0.0) as f32;
                    let (x, y, tw) = (it["x"].as_f64()? as f32, it["y"].as_f64()? as f32, it["tw"].as_f64()? as f32);
                    // y is the baseline: the glyphs stand ~0.8 em above it
                    Some([e + a * x, f + d * (y - 0.8 * size), e + a * (x + tw), f + d * (y + 0.05 * size)])
                })
                .collect()
        })
        .collect();
    Some(Snap {
        w: v["W"].as_f64()? as f32,
        h: v["H"].as_f64()? as f32,
        fps: v["fps"].as_f64().unwrap_or(30.0).max(1.0),
        t0: v["t0"].as_f64().unwrap_or(0.0),
        frames,
    })
}

/// Caption boxes laid out so far, by (caption track, caption): laying one out draws it.
type Boxes = std::cell::RefCell<HashMap<(usize, usize), Option<[f32; 4]>>>;

/// Text boxes on screen at `t` (shares of the frame, x0 y0 x1 y1) with what they are: captions and pages' text.
fn text_at(s: &Session, q: &Sequence, snaps: &HashMap<String, Snap>, boxes: &Boxes, t: f64) -> Vec<([f32; 4], &'static str)> {
    let (w, h) = (q.settings.width.max(1), q.settings.height.max(1));
    let mut out = Vec::new();
    for (ti, tr) in q.caption_tracks.iter().enumerate().filter(|(_, tr)| tr.enabled) {
        for (ci, c) in tr.captions.iter().enumerate().filter(|(_, c)| c.media.is_empty() && c.start.seconds() <= t && t < c.end().seconds()) {
            let b = *boxes.borrow_mut().entry((ti, ci)).or_insert_with(|| crate::qc_captions::caption_box(c, &tr.style, w, h));
            if let Some(b) = b {
                out.push(([b[0] / w as f32, b[1] / h as f32, b[2] / w as f32, b[3] / h as f32], "captions"));
            }
        }
    }
    for c in q.video_tracks.iter().filter(|tr| tr.enabled).flat_map(|tr| tr.items.iter()).filter(|c| on_at(c, t)) {
        let Some(dir) = s.project.item(c.item).and_then(|i| i.metadata.get("capture.dir")) else { continue };
        let Some(sn) = snaps.get(dir) else { continue };
        let page_t = t - (c.start.seconds() - c.source_in.seconds());
        let k = ((page_t - sn.t0) * sn.fps).round().max(0.0) as usize;
        if let Some(boxes) = sn.frames.get(k.min(sn.frames.len().saturating_sub(1))) {
            out.extend(boxes.iter().map(|b| ([b[0] / sn.w, b[1] / sn.h, b[2] / sn.w, b[3] / sn.h], "text")));
        }
    }
    out
}

fn text_over_faces(s: &mut Session, seq: ItemId, q: &Sequence, out: &mut Vec<(f64, String)>, debug: bool) {
    if !assembly_media::faces::has_face_finder() {
        return;
    }
    // the pages on the sequence, read once
    let mut snaps: HashMap<String, Snap> = HashMap::new();
    for c in q.video_tracks.iter().filter(|tr| tr.enabled).flat_map(|tr| tr.items.iter()).filter(|c| c.enabled) {
        if let Some(dir) = s.project.item(c.item).and_then(|i| i.metadata.get("capture.dir"))
            && !snaps.contains_key(dir)
            && let Some(sn) = read_snap(dir)
        {
            snaps.insert(dir.clone(), sn);
        }
    }
    let boxes = Boxes::default();
    // moments with text or a graphic and footage on screen: twice a second, then at most FACE_SAMPLES spread over them
    let dur = q.duration().seconds();
    // graphics drawn over footage (a track above footage playing with it; a backdrop under keyed footage is not)
    let tracks: Vec<(usize, &TrackItem)> = q
        .video_tracks
        .iter()
        .enumerate()
        .filter(|(_, tr)| tr.enabled)
        .flat_map(|(i, tr)| tr.items.iter().map(move |c| (i, c)))
        .filter(|(_, c)| c.enabled)
        .collect();
    let graphics: Vec<&TrackItem> = tracks
        .iter()
        .filter(|(i, c)| !is_footage(&s.project, c) && tracks.iter().any(|(j, f)| j < i && is_footage(&s.project, f) && f.start < c.end() && c.start < f.end()))
        .map(|(_, c)| *c)
        .collect();
    let over: std::collections::HashSet<_> = graphics.iter().map(|c| c.id).collect();
    let graphic_at = |t: f64| graphics.iter().any(|c| on_at(c, t));
    let moments: Vec<f64> = (0..(dur * 2.0) as usize)
        .map(|i| i as f64 * 0.5 + 0.25)
        .filter(|t| footage_at(&s.project, q, *t) && (graphic_at(*t) || !text_at(s, q, &snaps, &boxes, *t).is_empty()))
        .collect();
    if moments.is_empty() {
        return;
    }
    // text over the static object in front of the person (a mic; source_facts.rs, cached per file, no render)
    let (fw, fh) = (q.settings.width.max(1) as f32, q.settings.height.max(1) as f32);
    let mut front: Vec<(f64, &'static str)> = Vec::new();
    for t in &moments {
        let Some(o) = crate::caption_place::front_at(s, q, q.settings.frame_rate.snap(Tick::from_seconds_f64(*t))) else { continue };
        let o = [o[0] / fw, o[1] / fh, o[2] / fw, o[3] / fh];
        let area = (o[2] - o[0]) * (o[3] - o[1]);
        if let Some((_, what)) = text_at(s, q, &snaps, &boxes, *t).into_iter().find(|(b, _)| {
            let (ix, iy) = ((b[2].min(o[2]) - b[0].max(o[0])).max(0.0), (b[3].min(o[3]) - b[1].max(o[1])).max(0.0));
            area > 0.0 && ix * iy >= FACE_COVER * area
        }) {
            front.push((*t, what));
        }
    }
    for what in ["text", "captions"] {
        let these: Vec<f64> = front.iter().filter(|h| h.1 == what).map(|h| h.0).collect();
        if let Some(t) = these.first() {
            let more = if these.len() > 1 { format!(" ({} times)", these.len()) } else { String::new() };
            push_warn(out, *t, &format!("{what} over the object in front of the speaker{more}"), "move it clear of it");
        }
    }
    let pick = moments.len().div_ceil(FACE_SAMPLES).max(1);
    // a graphic's entrance and exit (a card fading in or out over the face): graphics that don't run through the edit
    let fd = q.settings.frame_rate.frame_duration().seconds();
    let mut edges: Vec<f64> = graphics
        .iter()
        .filter(|c| c.end().seconds() - c.start.seconds() < 0.9 * dur)
        .flat_map(|c| [c.start.seconds() + fd, c.end().seconds() - fd])
        .filter(|t| *t > 0.0 && *t < dur && footage_at(&s.project, q, *t))
        .collect();
    edges.sort_by(f64::total_cmp);
    edges.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    let footage = only_clips(s, seq, is_footage);
    let drawn = (!graphics.is_empty()).then(|| only_clips(s, seq, |_, c| over.contains(&c.id)));
    // pass 1, graphics alone (cheap: no footage decoded): what is on screen at each moment. Left out: moments a card
    // hides the whole picture (no face shows, no text over one) and moments with neither text nor anything drawn over
    // part of the picture. Edges are kept only when something is drawn, the EDGE_SAMPLES largest drawings.
    struct Look {
        t: f64,
        texts: Vec<([f32; 4], &'static str)>,
        drawn: Option<(usize, usize, Vec<f32>)>,
        some: f32,
    }
    // the graphics renders, side by side: the sampled moments, then the edges, where something is drawn
    let sampled: Vec<f64> = moments.iter().step_by(pick).copied().collect();
    let drawn_at = |t: f64| drawn.is_some() && graphic_at(t);
    let gjobs: Vec<_> =
        drawn.iter().flat_map(|d| sampled.iter().chain(&edges).filter(|t| drawn_at(**t)).map(|t| copy_job(d.clone(), seq, *t, FACE_W))).collect();
    let mut gpx = crate::qc::render_each(s, &gjobs, |img| (img.w, img.h, img.px)).into_iter();
    let look_at = |t: f64, px: Option<(usize, usize, Vec<f32>)>| -> Option<Look> {
        let texts = text_at(s, q, &snaps, &boxes, t);
        let p5 = px.as_ref().map_or(0.0, |(_, _, p)| {
            let mut a: Vec<f32> = p.chunks_exact(4).map(|x| x[3]).collect();
            let k = a.len() / 20;
            if a.is_empty() { 0.0 } else { *a.select_nth_unstable_by(k, f32::total_cmp).1 }
        });
        let hidden = p5 > 1.0 - GFX_SEEN;
        let some = px.as_ref().and_then(|(gw, gh, gpx)| graphic_cover(gpx, *gw, *gh, [0.0, 0.0, 1.0, 1.0])).unwrap_or(0.0);
        if debug {
            eprintln!("warn faces @{t:.2}: {} texts, drawn {some:.3}, alpha p5 {p5:.3}, hides all {hidden}", texts.len());
        }
        (!hidden && (!texts.is_empty() || some >= GFX_SOME)).then_some(Look { t, texts, drawn: px, some })
    };
    let mut looks: Vec<Look> = sampled.iter().filter_map(|t| look_at(*t, drawn_at(*t).then(|| gpx.next()).flatten())).collect();
    let mut at_edges: Vec<Look> =
        edges.into_iter().filter_map(|t| look_at(t, drawn_at(t).then(|| gpx.next()).flatten())).filter(|l| l.some >= GFX_SOME).collect();
    at_edges.sort_by(|a, b| b.some.total_cmp(&a.some));
    looks.extend(at_edges.into_iter().take(EDGE_SAMPLES));
    // pass 2: the faces in the footage there (rendered side by side), and what covers them
    let fjobs: Vec<_> = looks.iter().map(|l| copy_job(footage.clone(), seq, l.t, FACE_W)).collect();
    let pics = crate::qc::render_each(s, &fjobs, |img| {
        let rgba: Vec<u8> = img.px.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|i| assembly_color::linear_to_srgb_u8(p[i])).into_iter().chain([255])).collect();
        (img.w, img.h, rgba)
    });
    let mut hits: Vec<(f64, &'static str)> = Vec::new();
    for (Look { t, texts, drawn, .. }, (w, h, rgba)) in looks.iter().zip(pics) {
        let faces: Vec<[f32; 4]> =
            assembly_media::faces::find_faces(&rgba, w as u32, h as u32).unwrap_or_default().into_iter().filter(|f| f[3] >= FACE_MIN).collect();
        let mut hit = faces.iter().find_map(|f| {
            let fb = [f[0], f[1], f[0] + f[2], f[1] + f[3]];
            let area = f[2] * f[3];
            texts.iter().find_map(|(b, what)| {
                let (ix, iy) = ((b[2].min(fb[2]) - b[0].max(fb[0])).max(0.0), (b[3].min(fb[3]) - b[1].max(fb[1])).max(0.0));
                (ix * iy >= FACE_COVER * area).then_some(*what)
            })
        });
        // graphics hiding every face (a card): nothing over a face; no text over one: any other graphic drawn over it
        let cover: Vec<Option<f32>> = drawn.as_ref().map(|(gw, gh, gpx)| faces.iter().map(|f| graphic_cover(gpx, *gw, *gh, *f)).collect()).unwrap_or_default();
        if !cover.is_empty() && cover.iter().all(Option::is_none) {
            hit = None;
        } else if hit.is_none() && cover.iter().flatten().any(|c| *c >= FACE_COVER) {
            hit = Some("graphic");
        }
        if debug {
            eprintln!("warn faces @{t:.2}: faces {faces:?} texts {:?} graphic cover {cover:?} -> {hit:?}", texts.iter().map(|x| x.0).collect::<Vec<_>>());
        }
        if let Some(what) = hit {
            hits.push((*t, what));
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    for what in ["text", "captions", "graphic"] {
        let these: Vec<f64> = hits.iter().filter(|h| h.1 == what).map(|h| h.0).collect();
        if let Some(t) = these.first() {
            let more = if these.len() > 1 { format!(" ({} times)", these.len()) } else { String::new() };
            push_warn(out, *t, &format!("{what} over a face{more}"), "move it clear of the face");
        }
    }
}

/// How much of a face box (`[x, y, w, h]`, shares of the frame) the graphics rendered alone (`px`, w x h linear
/// premultiplied RGBA) cover: the share of its pixels where their cover passes the frame's even floor (the median over
/// the frame) by GFX_COVER. Near-black cover is shade (a vignette, letterbox, a dark card) and counts as none; None
/// when the graphics hide the box anyway (mean alpha over 1 - GFX_SEEN: a card over the face is a cut to a card, not a
/// face covered).
pub(crate) fn graphic_cover(px: &[f32], w: usize, h: usize, face: [f32; 4]) -> Option<f32> {
    if w == 0 || h == 0 || px.len() < w * h * 4 {
        return None;
    }
    let alpha: Vec<f32> = px.chunks_exact(4).take(w * h).map(|p| p[3].clamp(0.0, 1.0)).collect();
    let lit: Vec<f32> = px
        .chunks_exact(4)
        .take(w * h)
        .map(|p| {
            let a = p[3].clamp(0.0, 1.0);
            let hi = p[0].max(p[1]).max(p[2]);
            if a < 0.01 || assembly_color::linear_to_srgb_u8((hi / a).clamp(0.0, 1.0)) < 40 { 0.0 } else { a }
        })
        .collect();
    let px_of = |v: f32, n: usize| ((v.clamp(0.0, 1.0) * n as f32) as usize).min(n);
    let (x0, x1, y0, y1) = (px_of(face[0], w), px_of(face[0] + face[2], w), px_of(face[1], h), px_of(face[1] + face[3], h));
    let n = (x1.saturating_sub(x0) * y1.saturating_sub(y0)).max(1);
    let inside = || (y0..y1).flat_map(|y| (x0..x1).map(move |x| y * w + x));
    if inside().map(|i| alpha[i]).sum::<f32>() / n as f32 > 1.0 - GFX_SEEN {
        return None;
    }
    let floor = {
        let mut v = lit.clone();
        let k = v.len() / 2;
        *v.select_nth_unstable_by(k, f32::total_cmp).1
    };
    let covered = inside().filter(|i| lit[*i] - floor >= GFX_COVER).count();
    Some(covered as f32 / n as f32)
}

#[cfg(test)]
#[path = "warn_tests.rs"]
mod tests;
