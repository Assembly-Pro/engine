//! Footage measures from plain math (lane measure-20261202; no AI models), answered short so an
//! agent reads them cheaply instead of writing an ffmpeg / python script:
//!
//! - `media.beats`: tempo, beat and bar-start times, hits (biggest loudness jumps), the loudest stretch and section changes of music, plus
//!   cut points every N beats with a minimum shot length ([`crate::measure_beats`]).
//! - `media.motion`: spans of action, stillness and camera moves, with where on screen the action is
//!   ([`crate::measure_video::motion`]).
//! - `media.quality`: soft (blur / focus), shaky, dark, blown-out, black and frozen spans of the
//!   source, plus the audio's noise floor and mains hum. Black / frozen use `qc.sequence`'s rules.
//!
//! Each reads one of: `path` (a file, nothing imported), `item` (a media item, media seconds), or the
//! active sequence's clips (timeline seconds; `track` picks one track). `start`/`end` limit the
//! span, so only what is asked is decoded. Pictures are read small (160 / 480 px) and a few frames a
//! second. `analysis.run type=beats|motion|quality` runs the same measures over the sequence's clips
//! and adds what they find as clip markers ([`run_markers`]).

use std::sync::atomic::{AtomicBool, Ordering};

use assembly_media::{FrameRequest, MediaSource, SharedSource};
use assembly_project::{ItemId, Label, Marker, MarkerId, MarkerKind};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, str_p, u64_p};
use crate::measure_beats as mb;
use crate::measure_video::{self as mv, Luma};
use crate::{EngineError, Result, Session};

const BEATS: &str = "media.beats";
const MOTION: &str = "media.motion";
const QUALITY: &str = "media.quality";
/// Longest span one call reads (seconds).
const MAX_SECONDS: f64 = 4.0 * 3600.0;
/// Frame widths: motion frames, quality (sharpness) frames.
const MOTION_W: usize = 160;
const QUALITY_W: usize = 480;

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// One thing to measure: a source and the media span [a, b), and how media seconds map to the answer's.
pub(crate) struct Target {
    pub name: String,
    pub item: Option<ItemId>,
    pub src: SharedSource,
    pub a: f64,
    pub b: f64,
    /// Timeline seconds of `a` and the clip speed (None: answer in media seconds).
    pub timeline: Option<(f64, f64)>,
}

impl Target {
    fn out(&self, media_s: f64) -> f64 {
        match self.timeline {
            Some((start, speed)) => start + (media_s - self.a) / speed,
            None => media_s,
        }
    }
}

/// Clamp `start`/`end` (seconds) to [0, dur).
fn span(p: &Value, dur: f64) -> (f64, f64) {
    let a = f64_p(p, "start").unwrap_or(0.0).clamp(0.0, dur.max(0.0));
    let b = f64_p(p, "end").unwrap_or(dur).clamp(a, dur.max(a));
    (a, b.min(a + MAX_SECONDS))
}

/// What a call reads: `path`, `item`/`items`, or the active sequence's clips (`video`: video tracks, else audio).
pub(crate) fn targets(s: &Session, p: &Value, cmd: &str, video: bool) -> Result<Vec<Target>> {
    let check = |src: &SharedSource, name: &str| -> Result<()> {
        let info = src.info();
        if video && !info.has_video() {
            return Err(bad(cmd, format!("{name} has no picture")));
        }
        if !video && !info.has_audio() {
            return Err(bad(cmd, format!("{name} has no sound")));
        }
        Ok(())
    };
    if let Some(path) = str_p(p, "path").map(str::trim).filter(|x| !x.is_empty()) {
        let src = s.media.open_file(path, &*s.services).map_err(|e| bad(cmd, format!("can't open {path}: {e}")))?;
        let name = std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        check(&src, &name)?;
        let (a, b) = span(p, src.info().duration.seconds());
        return Ok(vec![Target { name, item: None, src, a, b, timeline: None }]);
    }
    let ids: Option<Vec<ItemId>> = p
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).map(ItemId).collect())
        .or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)]));
    if let Some(ids) = ids {
        let mut out = Vec::new();
        for i in ids {
            let (root, _, _) = crate::clip_ops::media_root(&s.project, i).ok_or_else(|| bad(cmd, format!("item {} is not footage", i.0)))?;
            let src = s.source(root).ok_or_else(|| bad(cmd, format!("item {} has no media to read", i.0)))?;
            let name = s.project.item(root).map(|it| it.name.clone()).unwrap_or_default();
            check(&src, &name)?;
            let (a, b) = span(p, src.info().duration.seconds());
            out.push(Target { name, item: Some(root), src, a, b, timeline: None });
        }
        return Ok(out);
    }
    let q = s.active_sequence().ok_or_else(|| bad(cmd, "give `path` or `item`, or open a sequence"))?;
    let (wa, wb) = (f64_p(p, "start").unwrap_or(0.0).max(0.0), f64_p(p, "end").unwrap_or(f64::INFINITY));
    let want_track = str_p(p, "track").map(str::to_ascii_uppercase);
    let (prefix, tracks) = if video { ("V", &q.video_tracks) } else { ("A", &q.audio_tracks) };
    let mut out: Vec<Target> = Vec::new();
    for (ti, t) in tracks.iter().enumerate() {
        if want_track.as_ref().is_some_and(|w| *w != format!("{prefix}{}", ti + 1)) {
            continue;
        }
        for it in t.items.iter().filter(|c| c.enabled) {
            let Some((root, m, _)) = crate::clip_ops::media_root(&s.project, it.item) else { continue };
            if !matches!(m.media, assembly_project::MediaRef::File { .. }) {
                continue;
            }
            let speed = if it.speed.abs() > 1e-9 { it.speed.abs() } else { 1.0 };
            let (cs, ce) = (it.start.seconds(), it.end().seconds());
            let (ta, tb) = (cs.max(wa), ce.min(wb));
            if tb - ta < 0.05 {
                continue;
            }
            let a = it.source_in.seconds().max(0.0) + (ta - cs) * speed;
            let b = a + (tb - ta) * speed;
            if out.iter().any(|o| o.item == Some(root) && (o.a - a).abs() < 1e-3 && (o.b - b).abs() < 1e-3) {
                continue;
            }
            let Some(src) = s.source(root) else { continue };
            if check(&src, &it.name).is_err() {
                continue;
            }
            out.push(Target { name: it.name.clone(), item: Some(root), src, a, b: b.min(a + MAX_SECONDS), timeline: Some((ta, speed)) });
        }
    }
    if out.is_empty() {
        return Err(bad(cmd, format!("no {} clips with footage in that span; give `path` or `item`", if video { "video" } else { "audio" })));
    }
    Ok(out)
}

/// Several answers: `{time, items:[...]}`; one: the answer with `time` alongside.
fn wrap(mut answers: Vec<Value>, timeline: bool) -> Value {
    let time = if timeline { "timeline seconds" } else { "media seconds" };
    if answers.len() == 1 {
        let mut v = answers.remove(0);
        v["time"] = json!(time);
        return v;
    }
    json!({"time": time, "items": answers})
}

fn head(t: &Target) -> Value {
    let mut v = json!({"name": t.name, "seconds": [r2(t.out(t.a)), r2(t.out(t.b))]});
    if let Some(i) = t.item {
        v["item"] = json!(i.0);
    }
    v
}

fn limit_p(p: &Value, def: u64) -> usize {
    u64_p(p, "limit").unwrap_or(def).clamp(1, 2000) as usize
}

/// A capped list: the first `limit`, and `more` = how many were left out.
fn capped(v: &mut Value, key: &str, list: Vec<Value>, limit: usize) {
    if list.len() > limit {
        v[format!("{key}More")] = json!(list.len() - limit);
    }
    v[key] = json!(list.into_iter().take(limit).collect::<Vec<_>>());
}

// ---------------------------------------------------------------------------------------- decoding

/// Mono samples of [a, b) at `sr`, in blocks, to `f`. False when stopped.
fn read_audio(src: &dyn MediaSource, a: f64, b: f64, sr: u32, cancel: &AtomicBool, mut f: impl FnMut(&[f32])) -> bool {
    let mut pos = (a * f64::from(sr)).round() as i64;
    let end = (b * f64::from(sr)).round() as i64;
    let block = i64::from(sr) * 20;
    while pos < end {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let n = (end - pos).min(block) as usize;
        let Ok(buf) = src.audio(pos, n, sr) else { break };
        let len = buf.channels.iter().map(Vec::len).min().unwrap_or(0);
        if len == 0 {
            break;
        }
        let k = buf.channels.len().max(1) as f32;
        let mono: Vec<f32> = (0..len).map(|i| buf.channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / k).collect();
        f(&mono);
        pos += len as i64;
    }
    true
}

/// One picture sample: media seconds, the small frame, the sharpness-size frame (quality only).
struct Shot {
    t: f64,
    small: Luma,
    big: Option<Luma>,
}

/// Frames of [a, b) at `fps`, read at `width` px, to `f`. Err: a frame could not be decoded.
fn read_frames(src: &dyn MediaSource, a: f64, b: f64, fps: f64, big: bool, cancel: &AtomicBool, mut f: impl FnMut(Shot)) -> std::result::Result<bool, String> {
    let Some(v) = src.info().video.clone() else { return Err("no picture".into()) };
    let want = if big { QUALITY_W } else { MOTION_W };
    let scale = (want as f32 * 2.0 / v.width.max(1) as f32).min(1.0);
    let n = (((b - a) * fps).floor() as usize).max(1);
    for k in 0..n {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let t = a + k as f64 / fps;
        let fr = src.video_frame(FrameRequest { time: Tick::from_seconds_f64(t), scale }).map_err(|e| format!("can't decode the frame at {t:.2}s: {e}"))?;
        // RGBA pictures are full range whatever their colour info says; Y'CbCr follows its range
        let rgb = matches!(fr.data, assembly_frame::PixelData::Rgba8(_) | assembly_frame::PixelData::RgbaF32(_));
        let limited = !rgb && fr.color.range == assembly_color::Range::Limited;
        let plane = fr.luma8();
        let (w, h) = (fr.width as usize, fr.height as usize);
        let Some(first) = Luma::from_plane(&plane, w, h, want, limited) else { continue };
        let (small, big) = if big { (first.resized(MOTION_W), Some(first)) } else { (first, None) };
        f(Shot { t, small, big });
    }
    Ok(true)
}

/// Runs of `true` (indices [i, j)), gaps of up to `bridge` false samples between two runs joined,
/// runs shorter than `min` dropped.
fn runs(flags: &[bool], bridge: usize, min: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        if !flags[i] {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < flags.len() && flags[j] {
            j += 1;
        }
        match out.last_mut() {
            Some(last) if i - last.1 <= bridge => last.1 = j,
            _ => out.push((i, j)),
        }
        i = j;
    }
    out.retain(|(a, b)| b - a >= min.max(1));
    out
}

// ------------------------------------------------------------------------------------------- beats

/// What `media.beats` found in one span (media seconds).
pub(crate) struct Beats {
    pub bpm: f64,
    pub confidence: f64,
    pub beats: Vec<f64>,
    /// Index into `beats` of the first bar start.
    pub first_bar: usize,
    pub bar_confidence: f64,
    /// (seconds, loudness jump dB), the biggest jumps, by time.
    pub hits: Vec<(f64, f64)>,
    /// The loudest stretch (seconds).
    pub loudest: Option<(f64, f64)>,
    /// (seconds, level change dB)
    pub sections: Vec<(f64, f64)>,
}

pub(crate) fn beats_of(src: &dyn MediaSource, a: f64, b: f64, cancel: &AtomicBool) -> std::result::Result<Option<Beats>, String> {
    let mut om = mb::OnsetMaker::new();
    if !read_audio(src, a, b, mb::SR, cancel, |x| om.push(x)) {
        return Err("stopped".into());
    }
    let on = om.finish();
    let Some((period, bpm, confidence)) = mb::tempo(&on.all) else { return Ok(None) };
    let frames = mb::track(&on.all, period);
    if frames.len() < 4 {
        return Ok(None);
    }
    let (phase, bar_confidence) = mb::bar_phase(&on, &frames);
    let bar_frames: Vec<usize> = frames.iter().skip(phase).step_by(4).copied().collect();
    let sections = mb::sections(&on, &bar_frames).into_iter().filter_map(|(j, db)| bar_frames.get(j).map(|f| (a + mb::seconds(*f as f64), db))).collect();
    let beats = frames.iter().map(|f| a + mb::seconds(*f as f64)).collect();
    let hit_frames = mb::hits(&on, 64);
    let loudest = mb::loudest(&on, &hit_frames).map(|(x, y)| (a + mb::seconds(x as f64), a + mb::seconds(y as f64)));
    let hits = hit_frames.into_iter().map(|(f, d)| (a + mb::seconds(f as f64), d)).collect();
    Ok(Some(Beats { bpm, confidence, beats, first_bar: phase, bar_confidence, hits, loudest, sections }))
}

fn beats_json(t: &Target, r: Option<Beats>, p: &Value) -> Value {
    let mut v = head(t);
    let Some(r) = r else {
        v["tempo"] = Value::Null;
        v["note"] = json!("no steady beat found (too short, silent, or speech)");
        return v;
    };
    let limit = limit_p(p, 32);
    v["tempo"] = json!((r.bpm * 10.0).round() / 10.0);
    v["confidence"] = json!(r2(r.confidence));
    if r.confidence < 0.2 {
        v["note"] = json!("weak pulse: speech, free time or ambient music; treat the beats as a guess");
    }
    v["meter"] = json!("4/4 (assumed)");
    v["beatSeconds"] = json!((60.0 / r.bpm * 1000.0).round() / 1000.0);
    v["beats"] = json!(r.beats.len());
    v["firstBeat"] = json!(r2(r.beats.first().map_or(0.0, |x| t.out(*x))));
    let bars: Vec<Value> = r.beats.iter().skip(r.first_bar).step_by(4).map(|x| json!(r2(t.out(*x)))).collect();
    v["barConfidence"] = json!(r2(r.bar_confidence));
    capped(&mut v, "bars", bars, limit);
    if bool_p(p, "beatTimes").unwrap_or(false) {
        capped(&mut v, "beatTimes", r.beats.iter().map(|x| json!(r2(t.out(*x)))).collect(), limit);
    }
    // the biggest jumps first, then shown by time
    let mut hits = r.hits.clone();
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let more = hits.len().saturating_sub(limit.min(16));
    hits.truncate(limit.min(16));
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    v["hits"] = json!(hits.iter().map(|(x, d)| json!([r2(t.out(*x)), d.round() as i64])).collect::<Vec<_>>());
    if more > 0 {
        v["hitsMore"] = json!(more);
    }
    if let Some((x, y)) = r.loudest {
        v["loudest"] = json!([r2(t.out(x)), r2(t.out(y))]);
    }
    let sections: Vec<Value> = r
        .sections
        .iter()
        .map(|(x, db)| {
            let what = if *db >= 3.0 {
                format!("louder +{db:.0} dB")
            } else if *db <= -3.0 {
                format!("quieter {db:.0} dB")
            } else {
                "new section".into()
            };
            json!([r2(t.out(*x)), what])
        })
        .collect();
    v["sections"] = json!(sections);
    if let Some(every) = u64_p(p, "every") {
        let min_shot = f64_p(p, "minShot").unwrap_or(0.0).clamp(0.0, 600.0);
        let (cuts, step) = mb::cuts(&r.beats, r.first_bar, every.clamp(1, 256) as usize, min_shot);
        v["cutEvery"] = json!(step);
        capped(&mut v, "cuts", cuts.iter().map(|x| json!(r2(t.out(*x)))).collect(), limit_p(p, 64));
    }
    v
}

fn beats(s: &mut Session, p: &Value) -> Result<Value> {
    let ts = targets(s, p, BEATS, false)?;
    let stop = AtomicBool::new(false);
    let mut out = Vec::new();
    for t in &ts {
        let r = beats_of(&*t.src, t.a, t.b, &stop).map_err(EngineError::Other)?;
        out.push(beats_json(t, r, p));
    }
    Ok(wrap(out, ts.iter().any(|t| t.timeline.is_some())))
}

// ------------------------------------------------------------------------------------------ motion

/// Per-sample motion: (media seconds, camera move in frame widths per second, blocks agreeing,
/// share changed, grid cells).
pub(crate) struct MotionSample {
    pub t: f64,
    pub cam: f32,
    pub agree: f32,
    pub changed: f32,
    pub cells: Vec<f32>,
}

/// A span: (start, end media s, kind, level 0-100, box).
pub(crate) type Span = (f64, f64, &'static str, f64, Option<[f32; 4]>);

/// Changed share at or over this = action (a talking head changes under 2-3% of its frame; hands
/// stirring, pouring, chopping 4-40%); under STILL_CHANGE with the camera still = still.
const ACTION_CHANGE: f32 = 0.04;
/// Noise-free footage (screen recordings, graphics): at least 40% of its samples change nothing at
/// all, and then any change of NOISE_FREE or more is action (typing changes ~0.1% of the frame).
const NOISE_FREE: f32 = 0.0005;
const STILL_CHANGE: f32 = 0.005;
/// Camera move (frame widths per second) at or over this = a camera move (pan, tilt, walk).
const CAMERA_MOVE: f32 = 0.05;
const STILL_CAMERA: f32 = 0.01;

pub(crate) fn motion_samples(src: &dyn MediaSource, a: f64, b: f64, fps: f64, cancel: &AtomicBool) -> std::result::Result<Vec<MotionSample>, String> {
    let mut out = Vec::new();
    let mut prev: Option<Luma> = None;
    let done = read_frames(src, a, b, fps, false, cancel, |shot| {
        if let Some(pv) = &prev {
            let m = mv::motion(pv, &shot.small);
            let w = shot.small.w.max(1) as f32;
            out.push(MotionSample { t: shot.t, cam: m.dx.hypot(m.dy) / w * fps as f32, agree: m.agree, changed: m.changed, cells: m.cells });
        }
        prev = Some(shot.small);
    })?;
    if !done {
        return Err("stopped".into());
    }
    Ok(out)
}

/// The share of the frame that must change for action: [`ACTION_CHANGE`], or any change at all in
/// noise-free footage (a screen recording).
fn action_threshold(ms: &[MotionSample]) -> f32 {
    let zero = ms.iter().filter(|m| m.changed <= 0.0).count();
    if !ms.is_empty() && zero * 5 >= ms.len() * 2 { NOISE_FREE } else { ACTION_CHANGE }
}

/// Each sample's kind: action | camera | still | calm.
fn motion_kind(m: &MotionSample, action: f32) -> &'static str {
    if m.changed >= action {
        "action"
    } else if m.cam >= CAMERA_MOVE && m.agree >= 0.5 {
        "camera"
    } else if m.changed < STILL_CHANGE.min(action) && m.cam < STILL_CAMERA {
        "still"
    } else {
        "calm"
    }
}

/// Action / camera / still spans (calm is what is left). Action and camera spans of at least
/// 0.6 s, still spans of at least 1 s; gaps under 0.5 s inside one kind are bridged.
pub(crate) fn motion_spans(ms: &[MotionSample], fps: f64) -> Vec<Span> {
    let step = 1.0 / fps.max(0.1);
    let action = action_threshold(ms);
    let kinds: Vec<&str> = ms.iter().map(|m| motion_kind(m, action)).collect();
    let mut out: Vec<Span> = Vec::new();
    for (kind, min_s) in [("action", 0.6), ("camera", 0.6), ("still", 1.0)] {
        let flags: Vec<bool> = kinds.iter().map(|k| *k == kind).collect();
        let bridge = (0.5 * fps).floor() as usize;
        for (i, j) in runs(&flags, bridge, (min_s * fps).ceil() as usize) {
            let part = &ms[i..j];
            let level = part.iter().map(|m| f64::from(m.changed)).sum::<f64>() / part.len().max(1) as f64 * 100.0;
            let bx = (kind == "action")
                .then(|| {
                    let mut cells = vec![0f32; mv::GRID * mv::GRID];
                    for m in part {
                        for (c, x) in cells.iter_mut().zip(&m.cells) {
                            *c += x;
                        }
                    }
                    mv::activity_box(&cells)
                })
                .flatten()
                .filter(|b| b[2] * b[3] < 0.5);
            // a sample measures the move from the one before it: the span starts a step earlier
            out.push(((ms[i].t - step).max(0.0), ms[j - 1].t, kind, level, bx));
        }
    }
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    out
}

fn motion(s: &mut Session, p: &Value) -> Result<Value> {
    let ts = targets(s, p, MOTION, true)?;
    let fps = f64_p(p, "fps").unwrap_or(5.0).clamp(1.0, 15.0);
    let limit = limit_p(p, 40);
    let only = str_p(p, "kind").map(str::to_ascii_lowercase);
    let stop = AtomicBool::new(false);
    let mut out = Vec::new();
    for t in &ts {
        let ms = motion_samples(&*t.src, t.a, t.b, fps, &stop).map_err(EngineError::Other)?;
        let spans = motion_spans(&ms, fps);
        let total = (t.b - t.a).max(1e-9);
        let share = |k: &str| (spans.iter().filter(|x| x.2 == k).map(|x| x.1 - x.0).sum::<f64>() / total * 100.0).round().min(100.0) + 0.0;
        let mut v = head(t);
        v["fps"] = json!(fps);
        v["share"] = json!({"action": share("action"), "camera": share("camera"), "still": share("still")});
        let rows: Vec<Value> = spans
            .iter()
            .filter(|x| only.as_deref().is_none_or(|k| k == x.2))
            .map(|(a, b, k, level, bx)| {
                let mut r = vec![json!(r2(t.out(*a))), json!(r2(t.out(*b))), json!(k), json!((level * 10.0).round() / 10.0)];
                if let Some(bx) = bx {
                    r.push(json!(bx.iter().map(|x| r2(f64::from(*x))).collect::<Vec<_>>()));
                }
                Value::Array(r)
            })
            .collect();
        v["key"] = json!("spans: [start, end, action|camera|still, % of frame moving, box [x,y,w,h] 0-1 when the action is in one part]");
        capped(&mut v, "spans", rows, limit);
        out.push(v);
    }
    Ok(wrap(out, ts.iter().any(|t| t.timeline.is_some())))
}

// ----------------------------------------------------------------------------------------- quality

/// Soft: sharpness ratio under this share of the span's typical (75th percentile) one, or under
/// SOFT_ABS whatever the rest of the span looks like.
const SOFT_REL: f32 = 0.72;
const SOFT_ABS: f32 = 0.42;
/// Shaky: the camera's jitter (move minus its 1 s average) RMS over 1 s, in % of the frame width.
/// Hand-held phone footage runs 1-2.5%; a shaken camera 3% and more.
const SHAKY: f32 = 2.5;
/// Dark: mean level under DARK (0-255) or over DARK_CRUSHED of the frame near black; blown: over BLOWN of it near white.
const DARK: f32 = 45.0;
const DARK_CRUSHED: f32 = 0.5;
const BLOWN: f32 = 0.2;

/// Per-sample quality measures.
pub(crate) struct QualitySample {
    pub t: f64,
    pub sharp: Option<f32>,
    pub mean: f32,
    pub crushed: f32,
    pub blown: f32,
    pub black: bool,
    pub same: bool,
    /// Camera move from the sample before (px of the small frame, x and y); None across a dark or
    /// black frame (no move to measure).
    pub mv: Option<(f32, f32)>,
    pub width: f32,
}

pub(crate) fn quality_samples(src: &dyn MediaSource, a: f64, b: f64, fps: f64, cancel: &AtomicBool) -> std::result::Result<Vec<QualitySample>, String> {
    let mut out = Vec::new();
    let mut prev: Option<Shot> = None;
    let done = read_frames(src, a, b, fps, true, cancel, |shot| {
        let big = shot.big.as_ref().unwrap_or(&shot.small);
        let (mean, crushed, blown) = mv::exposure(&shot.small);
        let peak = shot.small.px.iter().copied().max().unwrap_or(0);
        let black = crate::qc::is_black(mean, peak);
        let lit = |l: &Luma| {
            let (m, c, b) = mv::exposure(l);
            m >= DARK && c < DARK_CRUSHED && b < BLOWN
        };
        let (same, mvec) = match &prev {
            Some(pv) => {
                let m = mv::motion(&pv.small, &shot.small);
                // frozen: qc.sequence's rule on the small frames (re-encoding noise averages out there)
                // a move only counts when most textured blocks agree it is the camera's
                (crate::qc::same_picture(&pv.small.px, &shot.small.px), (lit(&pv.small) && lit(&shot.small) && m.agree >= 0.5).then_some((m.dx, m.dy)))
            }
            None => (false, None),
        };
        out.push(QualitySample { t: shot.t, sharp: mv::sharpness(big).map(|x| x.1), mean, crushed, blown, black, same, mv: mvec, width: shot.small.w as f32 });
        prev = Some(shot);
    })?;
    if !done {
        return Err("stopped".into());
    }
    Ok(out)
}

/// The typical sharpness (75th percentile of the frames that are not dark), or None.
fn typical_sharpness(qs: &[QualitySample]) -> Option<f32> {
    let mut v: Vec<f32> = qs.iter().filter(|q| !q.black && q.mean >= DARK).filter_map(|q| q.sharp).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    v.get(v.len() * 3 / 4).copied()
}

/// Shake per sample: RMS of the camera's jitter (its move minus the ±0.5 s average move) over
/// ±0.5 s, in % of the frame width. Moves across dark frames are left out.
fn shake(qs: &[QualitySample], fps: f64) -> Vec<f32> {
    let n = qs.len();
    let h = ((fps / 2.0).round() as usize).max(1);
    let avg = |i: usize| {
        let (a, b) = (i.saturating_sub(h), (i + h + 1).min(n));
        let ms: Vec<(f32, f32)> = qs[a..b].iter().filter_map(|q| q.mv).collect();
        let k = ms.len().max(1) as f32;
        (ms.iter().map(|m| m.0).sum::<f32>() / k, ms.iter().map(|m| m.1).sum::<f32>() / k)
    };
    let jitter: Vec<f32> = (0..n)
        .map(|i| {
            let Some((mx, my)) = qs[i].mv else { return 0.0 };
            let (ax, ay) = avg(i);
            let (x, y) = (mx - ax, my - ay);
            (x * x + y * y) / (qs[i].width.max(1.0) / 100.0).powi(2)
        })
        .collect();
    (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(h), (i + h + 1).min(n));
            (jitter[a..b].iter().sum::<f32>() / (b - a).max(1) as f32).sqrt()
        })
        .collect()
}

/// Issue spans: (start, end, kind, detail), by time.
pub(crate) fn quality_spans(qs: &[QualitySample], fps: f64) -> Vec<(f64, f64, &'static str, String)> {
    let step = 1.0 / fps.max(0.1);
    let typical = typical_sharpness(qs);
    let sh = shake(qs, fps);
    let dark = |q: &QualitySample| q.mean < DARK || q.crushed >= DARK_CRUSHED;
    let mut out = Vec::new();
    let mut add = |flags: Vec<bool>, min_s: f64, kind: &'static str, detail: &dyn Fn(&[usize]) -> String| {
        // a frozen flag means "same as the sample before": the frozen picture starts one sample earlier
        let early = if kind == "frozen" { 1 } else { 0 };
        for (i, j) in runs(&flags, 1, ((min_s * fps).ceil() as usize).saturating_sub(early).max(1)) {
            let idx: Vec<usize> = (i..j).collect();
            out.push((qs[i.saturating_sub(early)].t, qs[j - 1].t + step, kind, detail(&idx)));
        }
    };
    // frozen: identical to the frame before for qc's FROZEN_FOR seconds
    add(qs.iter().map(|q| q.same && !q.black).collect(), crate::qc::FROZEN_FOR, "frozen", &|_| "the picture does not change".into());
    add(qs.iter().map(|q| q.black).collect(), 0.0, "black", &|_| "black frames".into());
    add(qs.iter().map(|q| !q.black && dark(q)).collect(), 1.0, "dark", &|ix| {
        let m = ix.iter().map(|i| qs[*i].mean).sum::<f32>() / ix.len().max(1) as f32;
        let c = ix.iter().map(|i| qs[*i].crushed).sum::<f32>() / ix.len().max(1) as f32;
        format!("level {:.0}/255, {:.0}% crushed", m, c * 100.0)
    });
    add(qs.iter().map(|q| q.blown >= BLOWN).collect(), 1.0, "blown", &|ix| {
        let c = ix.iter().map(|i| qs[*i].blown).sum::<f32>() / ix.len().max(1) as f32;
        format!("{:.0}% blown out", c * 100.0)
    });
    if let Some(typ) = typical {
        let soft = |q: &QualitySample| !q.black && !dark(q) && q.sharp.is_some_and(|x| x < typ * SOFT_REL || x < SOFT_ABS);
        add(qs.iter().map(soft).collect(), 0.5, "soft", &|ix| {
            let m = ix.iter().filter_map(|i| qs[*i].sharp).sum::<f32>() / ix.len().max(1) as f32;
            format!("sharpness {m:.2} (span typical {typ:.2})")
        });
    }
    add(sh.iter().zip(qs).map(|(x, q)| *x >= SHAKY && !q.black).collect(), 1.0, "shaky", &|ix| {
        let m = ix.iter().map(|i| sh[*i]).sum::<f32>() / ix.len().max(1) as f32;
        format!("jitter {m:.1}% of the width")
    });
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    out
}

/// The sound's noise floor and level (dBFS) and mains hum: `{noiseFloorDb, levelDb, hum}`.
pub(crate) fn audio_quality(src: &dyn MediaSource, a: f64, b: f64, cancel: &AtomicBool) -> Option<Value> {
    const SR: u32 = 8000;
    let mut x: Vec<f32> = Vec::new();
    let cap = (SR as usize) * 3600;
    read_audio(src, a, b, SR, cancel, |m| {
        if x.len() < cap {
            x.extend_from_slice(m);
        }
    });
    let win = (SR / 20) as usize;
    let mut db: Vec<f32> =
        x.chunks(win).filter(|c| c.len() == win).map(|c| 10.0 * (c.iter().map(|v| v * v).sum::<f32>() / win as f32 + 1e-12).log10()).collect();
    if db.len() < 20 {
        return None;
    }
    let mut sorted = db.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[sorted.len() / 10];
    let level = sorted[sorted.len() * 95 / 100];
    // hum: in the quietest seconds, 50/60 Hz (or their 2nd harmonic) well above the bins beside them
    let sec = SR as usize;
    let mut quiet: Vec<(f32, usize)> = x
        .chunks(sec)
        .enumerate()
        .filter(|(_, c)| c.len() == sec)
        .map(|(i, c)| (10.0 * (c.iter().map(|v| v * v).sum::<f32>() / sec as f32 + 1e-12).log10(), i))
        .collect();
    quiet.sort_by(|p, q| p.0.total_cmp(&q.0));
    quiet.truncate((quiet.len() / 5).max(3).min(quiet.len()));
    let goertzel = |c: &[f32], f: f32| {
        let w = 2.0 * std::f32::consts::PI * f / SR as f32;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0f32, 0f32);
        for v in c {
            let s0 = v + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(1e-20)
    };
    let mut hum: Option<(u32, f32)> = None;
    for base in [50u32, 60] {
        let mut ratios = Vec::new();
        for (_, i) in &quiet {
            let Some(c) = x.get(i * sec..(i + 1) * sec) else { continue };
            let mut best = f32::MIN;
            for f in [base, base * 2, base * 3] {
                let ff = f as f32;
                let on = goertzel(c, ff);
                let side = (goertzel(c, ff - 7.0) + goertzel(c, ff + 7.0) + goertzel(c, ff - 4.0) + goertzel(c, ff + 4.0)) / 4.0;
                best = best.max(10.0 * (on / side).log10());
            }
            ratios.push(best);
        }
        ratios.sort_by(f32::total_cmp);
        let med = ratios.get(ratios.len() / 2).copied().unwrap_or(0.0);
        if med >= 12.0 && hum.is_none_or(|h| med > h.1) {
            hum = Some((base, med));
        }
    }
    db.clear();
    Some(json!({"noiseFloorDb": floor.round(), "levelDb": level.round(), "hum": hum.map(|(f, r)| format!("{f} Hz, {r:.0} dB above the bins beside it"))}))
}

fn quality(s: &mut Session, p: &Value) -> Result<Value> {
    let ts = targets(s, p, QUALITY, true)?;
    let fps = f64_p(p, "fps").unwrap_or(5.0).clamp(1.0, 15.0);
    let limit = limit_p(p, 40);
    let sound = bool_p(p, "audio").unwrap_or(true);
    let stop = AtomicBool::new(false);
    let mut out = Vec::new();
    for t in &ts {
        let qs = quality_samples(&*t.src, t.a, t.b, fps, &stop).map_err(EngineError::Other)?;
        let spans = quality_spans(&qs, fps);
        let mut v = head(t);
        v["fps"] = json!(fps);
        let mut counts = serde_json::Map::new();
        for x in &spans {
            let e = counts.entry(x.2).or_insert(json!(0.0));
            *e = json!(r2(e.as_f64().unwrap_or(0.0) + x.1 - x.0));
        }
        v["issueSeconds"] = Value::Object(counts);
        v["sharpness"] = json!(typical_sharpness(&qs).map(|x| r2(f64::from(x))));
        let mut sh = shake(&qs, fps);
        sh.sort_by(f32::total_cmp);
        v["shake"] = json!(sh.get(sh.len() / 2).map(|x| r2(f64::from(*x))));
        let rows: Vec<Value> = spans.iter().map(|(a, b, k, d)| json!([r2(t.out(*a)), r2(t.out(*b)), k, d])).collect();
        v["key"] = json!(
            "issues: [start, end, soft|shaky|dark|blown|black|frozen, detail]; sharpness = typical detail ratio (sharp ~0.55-0.75, soft under ~0.45); shake = typical camera jitter, % of the width (tripod 0, hand-held 1-2.5): compare takes"
        );
        capped(&mut v, "issues", rows, limit);
        if sound && t.src.info().has_audio() {
            v["audio"] = audio_quality(&*t.src, t.a, t.b, &stop).unwrap_or(Value::Null);
        }
        out.push(v);
    }
    Ok(wrap(out, ts.iter().any(|t| t.timeline.is_some())))
}

// ------------------------------------------------------------------------- analysis.run markers

/// The `analysis.run` types this module answers (`analysis_view::GROUPS` plug-in ids).
pub(crate) const ENGINE_PLUGINS: [&str; 3] = ["engine.beats", "engine.motion", "engine.quality"];

/// Markers (media time, on the media item) for one target: bar starts and section changes (beats),
/// action / camera / still spans (motion), issue spans (quality).
pub(crate) fn run_markers(kind: &str, t: &Target, cancel: &AtomicBool) -> std::result::Result<Vec<Marker>, String> {
    let mk = |start: f64, end: f64, name: String, comment: String, color: Label| Marker {
        id: MarkerId(0),
        start: Tick::from_seconds_f64(start),
        duration: Tick::from_seconds_f64((end - start).max(0.0)),
        name,
        comment: format!("{comment} · Built in (local.engine)"),
        kind: MarkerKind::Comment,
        color,
    };
    let mut out = Vec::new();
    match kind {
        "engine.beats" => {
            if let Some(r) = beats_of(&*t.src, t.a, t.b, cancel)? {
                for (k, x) in r.beats.iter().skip(r.first_bar).step_by(4).enumerate() {
                    out.push(mk(*x, *x, format!("Bar {}", k + 1), format!("beat bar {}, {:.0} BPM", k + 1, r.bpm), Label::Cerulean));
                }
                for (x, db) in &r.sections {
                    out.push(mk(*x, *x, "Section".into(), format!("beat section change, {db:+.0} dB"), Label::Violet));
                }
            }
        }
        "engine.motion" => {
            let fps = 5.0;
            let ms = motion_samples(&*t.src, t.a, t.b, fps, cancel)?;
            for (a, b, k, level, _) in motion_spans(&ms, fps) {
                let (name, color) = match k {
                    "action" => ("Action", Label::Rose),
                    "camera" => ("Camera move", Label::Caribbean),
                    _ => ("Still", Label::Lavender),
                };
                out.push(mk(a, b, name.into(), format!("motion {k}, {level:.0}% of the frame moving"), color));
            }
        }
        "engine.quality" => {
            let fps = 5.0;
            let qs = quality_samples(&*t.src, t.a, t.b, fps, cancel)?;
            for (a, b, k, d) in quality_spans(&qs, fps) {
                let name = match k {
                    "soft" => "Soft focus",
                    "shaky" => "Shaky",
                    "dark" => "Dark",
                    "blown" => "Blown out",
                    "black" => "Black",
                    _ => "Frozen",
                };
                out.push(mk(a, b, name.into(), format!("quality {k}: {d}"), Label::Magenta));
            }
        }
        _ => return Err(format!("unknown engine analysis {kind}")),
    }
    Ok(out)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: BEATS,
            label: "Music Beats (tempo, beat, rhythm)",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str? | "item":id? (else the active sequence's audio clips; "track":"A2"),"start":s?,"end":s?,"every":int? (cut points every N beats),"minShot":s?,"beatTimes":bool=false,"limit":int=32} -> {tempo BPM,confidence,beatSeconds,firstBeat,bars:[s] (bar starts / downbeats),hits:[[s,dB]] (the biggest jumps in loudness: crash, drop, hit after a pause),loudest:[s,s] (the loudest stretch),sections:[[s,"louder +6 dB"]],cuts?:[s],cutEvery?}: music beat / tempo / rhythm for cutting a montage on the beat; read-only, plain DSP"#,
            enabled: always,
            run: beats,
            journal: false,
        },
        CommandSpec {
            id: MOTION,
            label: "Motion and Action Spans (activity)",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str? | "item":id? (else the active sequence's video clips; "track":"V1"),"start":s?,"end":s?,"fps":5,"kind":"action|camera|still"?,"limit":int=40} -> {share:{action,camera,still} %,spans:[[start,end,kind,% moving,box?]]}: on-screen motion / action / activity spans (don't cut mid-action), camera moves vs subject moves, still spans, where on screen the action is (screen recordings: zoom to it); read-only"#,
            enabled: always,
            run: motion,
            journal: false,
        },
        CommandSpec {
            id: QUALITY,
            label: "Footage Quality (blur, shake, exposure, noise)",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str? | "item":id? (else the active sequence's video clips; "track":"V1"),"start":s?,"end":s?,"fps":5,"audio":bool=true,"limit":int=40} -> {issues:[[start,end,soft|shaky|dark|blown|black|frozen,detail]],issueSeconds,sharpness,audio:{noiseFloorDb,levelDb,hum}}: source footage quality to pick good takes: blur / out of focus, shake / shaky camera, exposure (dark, blown), black and frozen spans, audio noise floor and mains hum; read-only"#,
            enabled: always,
            run: quality,
            journal: false,
        },
    ]
}
