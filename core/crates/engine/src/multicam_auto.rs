//! `multicam.autoSwitch`: an interview or podcast edit in one call.
//!
//! Takes a multi-camera source sequence (`clip.createMulticam`, cameras already synced) and builds
//! an ordinary, editable edit sequence from it: every camera on its own video track, cut at each
//! change of speaker, the camera of whoever is talking enabled and the others disabled (kept on the
//! timeline, so a shot is changed by enabling another camera's clip). When the speaker changes
//! faster than `minShot`, both cameras are shown side by side (each cropped to fill half the frame)
//! or picture in picture. Who talks when comes from a diarized transcript attached to one of the
//! cameras (`by: "transcript"`) or from each camera's own audio level (`by: "audio"`).
//!
//! The tracks stay in sync, so the usual transcript commands work on the result and cut every
//! camera together: `transcript.removePauses`, `transcript.removeFillers`, `sequence.cutList`.

use std::collections::BTreeMap;

use assembly_geom::Vec2;
use assembly_media::SharedSource;
use assembly_project::{ClipId, ItemId, MulticamAudio, ParamValue, Sequence, TrackItem};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, f64_p, str_p, u64_p};
use crate::{EngineError, Result, Session};

const CMD: &str = "multicam.autoSwitch";

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Auto Switch Cameras",
        menu: &[],
        shortcut: None,
        params: r#"{"sequence":multicam source id?,"by":"transcript"|"audio"?,"transcript":item?,"speakers":{"0":camera (1-based number or name),...} (by audio: the cameras that take part)?,"minShot":seconds=2?,"sideBySide":{"when":"quickExchange"|"never","layout":"split"|"pip"}?,"audio":"all"|camera?,"name":str?}"#,
        enabled: always,
        run: auto_switch,
        journal: true,
    }]
}

// ---------------------------------------------------------------- planning (pure)

/// One stretch of speech by the camera at index `cam` (sequence time).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub start: Tick,
    pub end: Tick,
    pub cam: usize,
}

/// What a shot shows: one camera, or two side by side (lower camera index first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    Cam(usize),
    Both(usize, usize),
}

/// Shots covering `0..total` from speech turns. A turn holds the picture until the next turn starts.
/// A run of two or more turns each shorter than `min_shot` (a quick back and forth) becomes one
/// side-by-side shot when `side`; otherwise (and for a lone short turn, a "yeah" or a laugh) the
/// short turns stay on the previous shot.
pub fn plan(turns: &[Turn], total: Tick, min_shot: Tick, side: bool) -> Vec<(Tick, Tick, Shot)> {
    // same-camera turns in a row are one turn
    let mut t: Vec<Turn> = Vec::new();
    for x in turns.iter().filter(|x| x.start < total) {
        match t.last_mut() {
            Some(l) if l.cam == x.cam => l.end = l.end.max(x.end),
            _ => t.push(*x),
        }
    }
    if t.is_empty() {
        return Vec::new();
    }
    // spans: each turn until the next one starts (the first from 0, the last to the end)
    let spans: Vec<(Tick, Tick, usize)> =
        (0..t.len()).map(|i| (if i == 0 { Tick::ZERO } else { t[i].start }, if i + 1 < t.len() { t[i + 1].start } else { total }, t[i].cam)).collect();
    let short = |i: usize| spans[i].1 - spans[i].0 < min_shot;
    let mut out: Vec<(Tick, Tick, Shot)> = Vec::new();
    let mut i = 0;
    while i < spans.len() {
        if !short(i) {
            out.push((spans[i].0, spans[i].1, Shot::Cam(spans[i].2)));
            i += 1;
            continue;
        }
        let mut k = i;
        while k + 1 < spans.len() && short(k + 1) {
            k += 1;
        }
        let (a, b) = (spans[i].0, spans[k].1);
        let mut cams: Vec<usize> = spans[i..=k].iter().map(|x| x.2).collect();
        cams.sort_unstable();
        cams.dedup();
        if side && k > i && cams.len() >= 2 && b - a >= min_shot {
            out.push((a, b, Shot::Both(cams[0], cams[1])));
        } else if let Some(last) = out.last_mut() {
            last.1 = b;
        } else {
            // nothing before: the next long turn's camera (or the first short one's)
            let cam = spans.get(k + 1).map(|x| x.2).unwrap_or(spans[i].2);
            out.push((a, b, Shot::Cam(cam)));
        }
        i = k + 1;
    }
    // neighbours showing the same thing are one shot
    let mut merged: Vec<(Tick, Tick, Shot)> = Vec::new();
    for s in out {
        match merged.last_mut() {
            Some(l) if l.2 == s.2 => l.1 = s.1,
            _ => merged.push(s),
        }
    }
    merged
}

/// Speech turns from per-camera loudness (dB per `win`, sequence time): in each window the camera
/// furthest above its own noise floor talks, when it is at least 10 dB above it; turns shorter
/// than 0.5 s are dropped (cross-talk, coughs).
pub fn turns_from_levels(levels: &[Vec<f32>], win: Tick) -> Vec<Turn> {
    let floors: Vec<f32> = levels
        .iter()
        .map(|l| {
            let mut v: Vec<f32> = l.iter().copied().filter(|x| *x > -119.0).collect();
            v.sort_by(|a, b| a.total_cmp(b));
            v.get(v.len() / 5).copied().unwrap_or(-120.0)
        })
        .collect();
    let n = levels.iter().map(Vec::len).max().unwrap_or(0);
    let mut turns: Vec<Turn> = Vec::new();
    for w in 0..n {
        let best = (0..levels.len())
            .filter_map(|c| levels[c].get(w).map(|x| (c, *x - floors[c])))
            .filter(|(_, d)| *d >= 10.0)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0);
        let Some(cam) = best else { continue };
        let (a, b) = (Tick(win.0 * w as i64), Tick(win.0 * (w as i64 + 1)));
        match turns.last_mut() {
            Some(l) if l.cam == cam => l.end = b,
            _ => turns.push(Turn { start: a, end: b, cam }),
        }
    }
    let min = Tick(TICKS_PER_SECOND / 2);
    turns.retain(|t| t.end - t.start >= min);
    let mut out: Vec<Turn> = Vec::new();
    for t in turns {
        match out.last_mut() {
            Some(l) if l.cam == t.cam => l.end = t.end,
            _ => out.push(t),
        }
    }
    out
}

// ---------------------------------------------------------------- the command

/// A camera of the source with a picture: index into `cameras`, name, video track index.
struct Cam {
    angle: usize,
    name: String,
    vtrack: usize,
}

fn auto_switch(s: &mut Session, p: &Value) -> Result<Value> {
    let src_id = source_sequence(s, p)?;
    let src = s.project.sequence(src_id).cloned().ok_or(EngineError::NoSequence)?;
    let mc = src.multicam.clone().ok_or_else(|| bad(CMD, "`sequence` is not a multi-camera source sequence (make one with clip.createMulticam)"))?;
    let rate = src.settings.frame_rate;
    let total = src.duration();
    let cams: Vec<Cam> = mc
        .cameras
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let vt = c.video_track?;
            Some(Cam { angle: i, name: c.name.clone(), vtrack: src.video_tracks.iter().position(|t| t.id == vt)? })
        })
        .collect();
    if cams.len() < 2 {
        return Err(bad(CMD, "the source needs at least two cameras with video"));
    }
    let min_shot = Tick::from_seconds_f64(f64_p(p, "minShot").unwrap_or(2.0).max(0.0));
    let (side, pip) = match p.get("sideBySide") {
        None | Some(Value::Null) => (true, false),
        Some(Value::Bool(b)) => (*b, false),
        Some(v) => {
            let when = str_p(v, "when").unwrap_or("quickExchange");
            let layout = str_p(v, "layout").unwrap_or("split");
            if !matches!(when, "quickExchange" | "never") {
                return Err(bad(CMD, format!("sideBySide.when `{when}`: quickExchange or never")));
            }
            if !matches!(layout, "split" | "pip") {
                return Err(bad(CMD, format!("sideBySide.layout `{layout}`: split or pip")));
            }
            (when == "quickExchange", layout == "pip")
        }
    };
    let transcript_cam = transcript_camera(s, p, &mc.cameras)?;
    let by = match str_p(p, "by") {
        Some("transcript") => "transcript",
        Some("audio") => "audio",
        Some(o) => return Err(bad(CMD, format!("by `{o}`: transcript or audio"))),
        None if transcript_cam.is_some() => "transcript",
        None => "audio",
    };
    let win = Tick(TICKS_PER_SECOND / 10);
    let mut mapping: BTreeMap<String, String> = BTreeMap::new();
    let turns: Vec<Turn> = if by == "transcript" {
        let (tcam, titem) =
            transcript_cam.ok_or_else(|| bad(CMD, "no camera has a transcript: attach one with transcript.set {item, file}, or use by: \"audio\""))?;
        let words = words_in_source(s, &src, &mc.cameras[tcam], titem);
        if words.is_empty() {
            return Err(bad(CMD, "the transcript has no words inside the multi-camera source"));
        }
        let speakers: Vec<u32> = {
            let mut v: Vec<u32> = words.iter().filter_map(|w| w.2).collect();
            v.sort_unstable();
            v.dedup();
            v
        };
        let map: BTreeMap<u32, usize> = match p.get("speakers").and_then(Value::as_object) {
            Some(o) => {
                let mut m = BTreeMap::new();
                for (k, v) in o {
                    let named = || s.project.transcripts.get(&titem)?.speakers.iter().position(|x| x.name.eq_ignore_ascii_case(k)).map(|i| i as u32);
                    let sp: u32 = k
                        .parse()
                        .ok()
                        .or_else(named)
                        .ok_or_else(|| bad(CMD, format!("speakers key `{k}`: a speaker index as in the transcript file (\"0\") or a speaker name")))?;
                    m.insert(sp, camera_p(v, &cams).ok_or_else(|| bad(CMD, format!("speakers.{k}: no camera {v} (cameras: {})", names(&cams))))?);
                }
                m
            }
            None => auto_map(s, &src, &mc.cameras, &cams, tcam, &speakers, &words, win),
        };
        for (sp, c) in &map {
            mapping.insert(sp.to_string(), cams[*c].name.clone());
        }
        let mut t: Vec<Turn> = Vec::new();
        for (a, b, sp) in &words {
            let Some(cam) = sp.and_then(|x| map.get(&x)).copied() else { continue };
            match t.last_mut() {
                Some(l) if l.cam == cam => l.end = *b,
                _ => t.push(Turn { start: *a, end: *b, cam }),
            }
        }
        t
    } else {
        // the cameras that take part: `speakers` values, else all (but camera 1 when it is the
        // only sound of three or more cameras: a program recording with the mix)
        let take: Vec<usize> = match p.get("speakers").and_then(Value::as_object) {
            Some(o) => o
                .values()
                .map(|v| camera_p(v, &cams).ok_or_else(|| bad(CMD, format!("speakers: no camera {v} (cameras: {})", names(&cams)))))
                .collect::<Result<_>>()?,
            None if cams.len() >= 3 && mc.audio == MulticamAudio::Camera1 => (1..cams.len()).collect(),
            None => (0..cams.len()).collect(),
        };
        for c in &take {
            mapping.insert(format!("camera {}", c + 1), cams[*c].name.clone());
        }
        let picked: Vec<Option<&assembly_project::Camera>> =
            cams.iter().enumerate().map(|(i, c)| if take.contains(&i) { mc.cameras.get(c.angle) } else { None }).collect();
        let levels = camera_levels(s, &src, &picked, win, total);
        if levels.iter().all(Vec::is_empty) {
            return Err(bad(CMD, "the cameras have no audio to switch by"));
        }
        turns_from_levels(&levels, win)
    };
    let snapped: Vec<Turn> = turns.iter().map(|t| Turn { start: rate.snap_nearest(t.start), end: rate.snap_nearest(t.end), cam: t.cam }).collect();
    let shots = plan(&snapped, total, min_shot, side);
    if shots.is_empty() {
        return Err(bad(CMD, "nobody speaks in the source (no turns found)"));
    }
    let audible: Vec<usize> = audio_tracks_on(p, &src, &mc, &cams)?;
    let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| {
        let base = s.project.item(src_id).map(|i| i.name.trim_end_matches(" Multicam").to_string()).unwrap_or_default();
        format!("{base} Edit")
    });
    let (w, h) = (src.settings.width as f64, src.settings.height as f64);
    let vtracks: Vec<usize> = cams.iter().map(|c| c.vtrack).collect();
    let label = s.project.item(src_id).map(|i| i.label).unwrap_or(assembly_project::Label::Forest);
    let bin = s.project.root.parent_of(src_id).filter(|b| b.0 != 0);
    let id = s.edit("Auto Switch Cameras", |pr, st| {
        let mut q: Sequence = src.clone();
        q.multicam = None;
        q.merged = None;
        for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
            t.id = assembly_project::TrackId(pr.alloc_id());
            for it in &mut t.items {
                it.id = ClipId(pr.alloc_id());
                it.link = None;
            }
        }
        for (i, t) in q.audio_tracks.iter_mut().enumerate() {
            t.muted = !audible.contains(&i);
        }
        for (ci, &vt) in vtracks.iter().enumerate() {
            let old = std::mem::take(&mut q.video_tracks[vt].items);
            let mut items = Vec::new();
            for it in &old {
                for &(a, b, shot) in &shots {
                    let (a, b) = (a.max(it.start), b.min(it.end()));
                    if b <= a {
                        continue;
                    }
                    let mut piece = slice(it, a, b, rate);
                    piece.id = ClipId(pr.alloc_id());
                    match shot {
                        Shot::Cam(c) => piece.enabled = c == ci,
                        Shot::Both(x, y) => {
                            piece.enabled = ci == x || ci == y;
                            if piece.enabled {
                                lay_out(&mut piece, ci == x, pip, (w, h));
                            }
                        }
                    }
                    items.push(piece);
                }
            }
            q.video_tracks[vt].items = items;
        }
        q.check().map_err(EngineError::Other)?;
        let id = pr.add_item(&name, label, assembly_project::ItemKind::Sequence(assembly_project::SharedSequence::new(q)), bin);
        st.active_sequence = Some(id);
        if !st.open_sequences.contains(&id) {
            st.open_sequences.push(id);
        }
        st.selection.clear();
        Ok(id)
    })?;
    // summary
    let total_s = total.0 as f64 / TICKS_PER_SECOND as f64;
    let mut per: Vec<f64> = vec![0.0; cams.len()];
    let (mut both_n, mut both_s) = (0usize, 0.0f64);
    for (a, b, shot) in &shots {
        let d = (*b - *a).0 as f64 / TICKS_PER_SECOND as f64;
        match shot {
            Shot::Cam(c) => per[*c] += d,
            Shot::Both(..) => {
                both_n += 1;
                both_s += d;
            }
        }
    }
    let pct = |x: f64| (x / total_s.max(1e-9) * 1000.0).round() / 10.0;
    let mut cameras = serde_json::Map::new();
    for (c, d) in cams.iter().zip(&per) {
        cameras.insert(c.name.clone(), json!(pct(*d)));
    }
    if both_n > 0 {
        cameras.insert("sideBySide".into(), json!(pct(both_s)));
    }
    let mut out = json!({
        "sequence": id.0,
        "name": name,
        "by": by,
        "shots": shots.len(),
        "switches": shots.len() - 1,
        "sideBySide": {"count": both_n, "seconds": (both_s * 10.0).round() / 10.0},
        "percent": cameras,
        "seconds": (total_s * 10.0).round() / 10.0,
    });
    if !mapping.is_empty() {
        out["speakers"] = json!(mapping);
    }
    Ok(out)
}

fn names(cams: &[Cam]) -> String {
    cams.iter().enumerate().map(|(i, c)| format!("{} = {}", i + 1, c.name)).collect::<Vec<_>>().join(", ")
}

/// A camera given as a 1-based number (cameras with video, in order) or a name (case-insensitive).
fn camera_p(v: &Value, cams: &[Cam]) -> Option<usize> {
    if let Some(n) = v.as_u64() {
        return (n as usize).checked_sub(1).filter(|i| *i < cams.len());
    }
    let n = v.as_str()?.to_lowercase();
    cams.iter().position(|c| c.name.to_lowercase() == n).or_else(|| cams.iter().position(|c| c.name.to_lowercase().contains(&n)))
}

/// `sequence`, else the active sequence when it is a multi-camera source, else the newest one.
fn source_sequence(s: &Session, p: &Value) -> Result<ItemId> {
    if let Some(id) = u64_p(p, "sequence") {
        return Ok(ItemId(id));
    }
    if let Some(a) = s.state.active_sequence.filter(|a| s.project.sequence(*a).is_some_and(|q| q.multicam.is_some())) {
        return Ok(a);
    }
    s.project
        .sequences()
        .filter(|i| s.project.sequence(i.id).is_some_and(|q| q.multicam.is_some()))
        .map(|i| i.id)
        .max_by_key(|i| i.0)
        .ok_or_else(|| bad(CMD, "no multi-camera source sequence: make one with clip.createMulticam {items, method: \"audio\"}"))
}

/// The camera whose media has a transcript (`transcript` names the item): (camera index, media item).
fn transcript_camera(s: &Session, p: &Value, cameras: &[assembly_project::Camera]) -> Result<Option<(usize, ItemId)>> {
    let media = |i: ItemId| crate::transcript::media_item(s, i);
    if let Some(t) = u64_p(p, "transcript").map(ItemId) {
        let m = media(t).ok_or_else(|| bad(CMD, "`transcript`: not a media item"))?;
        let c = cameras
            .iter()
            .position(|c| c.source.and_then(media) == Some(m))
            .ok_or_else(|| bad(CMD, "`transcript`: that item is not one of the cameras (include it in clip.createMulticam)"))?;
        if !s.project.transcripts.contains_key(&m) {
            return Err(bad(CMD, "`transcript`: that item has no transcript (transcript.set {item, file})"));
        }
        return Ok(Some((c, m)));
    }
    Ok(cameras.iter().enumerate().find_map(|(i, c)| c.source.and_then(media).filter(|m| s.project.transcripts.contains_key(m)).map(|m| (i, m))))
}

/// The first clip of camera `cam` in the source (an audio clip first): its track item.
fn camera_clip<'a>(src: &'a Sequence, cam: &assembly_project::Camera, audio_first: bool) -> Option<&'a TrackItem> {
    let a = || cam.audio_tracks.iter().find_map(|t| src.audio_tracks.iter().find(|x| x.id == *t)).and_then(|t| t.items.first());
    let v = || cam.video_track.and_then(|t| src.video_tracks.iter().find(|x| x.id == t)).and_then(|t| t.items.first());
    if audio_first { a().or_else(v) } else { v().or_else(a) }
}

/// Transcript words of `item` in source-sequence time: (start, end, speaker).
fn words_in_source(s: &Session, src: &Sequence, cam: &assembly_project::Camera, item: ItemId) -> Vec<(Tick, Tick, Option<u32>)> {
    let Some(tr) = s.project.transcripts.get(&item) else { return Vec::new() };
    let Some(it) = camera_clip(src, cam, true) else { return Vec::new() };
    let speed = if it.speed > 0.0 { it.speed } else { 1.0 };
    let to = |m: Tick| it.start + Tick(((m - it.source_in).0 as f64 / speed).round() as i64);
    tr.words.iter().map(|w| (to(w.start), to(w.end), w.speaker)).filter(|(a, b, _)| *b > it.start && *a < it.end()).collect()
}

/// Loudness of each camera's own audio per `win` of source-sequence time (dB, -120 = nothing; empty: no audio),
/// in `cams` order. Each camera is its own file, decoded side by side (decoding is most of a multicam's time).
fn camera_levels(s: &Session, src: &Sequence, cams: &[Option<&assembly_project::Camera>], win: Tick, total: Tick) -> Vec<Vec<f32>> {
    let jobs: Vec<Option<(SharedSource, &TrackItem)>> = cams
        .iter()
        .map(|cam| {
            let it = camera_clip(src, (*cam)?, true)?;
            let source = s.source(it.item)?;
            source.info().has_audio().then_some((source, it))
        })
        .collect();
    std::thread::scope(|sc| {
        let runs: Vec<_> = jobs.iter().map(|j| j.as_ref().map(|(source, it)| sc.spawn(move || levels_of(source, it, win, total)))).collect();
        // a camera whose thread failed is measured again here
        runs.into_iter()
            .zip(&jobs)
            .map(|(r, j)| match (r, j) {
                (Some(r), Some((source, it))) => r.join().unwrap_or_else(|_| levels_of(source, it, win, total)),
                _ => Vec::new(),
            })
            .collect()
    })
}

/// One camera's levels (`camera_levels`), from its source and its clip in the source sequence.
fn levels_of(source: &SharedSource, it: &TrackItem, win: Tick, total: Tick) -> Vec<f32> {
    const SR: u32 = 8000;
    let n = (total.0 / win.0.max(1)) as usize + 1;
    let mut out = vec![-120.0f32; n];
    let per = (win.0 as f64 / TICKS_PER_SECOND as f64 * SR as f64).round() as usize;
    let chunk = per * 600; // a minute
    let start = it.source_in.to_units_floor(SR as i64);
    let len = it.duration.to_units_floor(SR as i64).max(0) as usize;
    let first_w = (it.start.0 / win.0.max(1)) as usize;
    let mut done = 0usize;
    while done < len {
        let take = chunk.min(len - done);
        let Ok(buf) = source.audio(start + done as i64, take, SR) else { break };
        let chans: Vec<&[f32]> = buf.channels.iter().map(|c| c.as_slice()).collect();
        let mono = assembly_audio_dsp::sync::mixdown(&chans);
        for (k, w) in mono.chunks(per).enumerate() {
            let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len().max(1) as f32).sqrt();
            let i = first_w + done / per + k;
            if let Some(o) = out.get_mut(i) {
                *o = if rms > 1e-6 { 20.0 * rms.log10() } else { -120.0 };
            }
        }
        done += take;
    }
    out
}

/// Speakers mapped to cameras with no `speakers` given: by each camera's own audio (the camera
/// whose microphone is loudest while that speaker talks), else in order. The transcript's own
/// camera (a program recording, say) is only used when no other camera is left.
#[allow(clippy::too_many_arguments)]
fn auto_map(
    s: &Session,
    src: &Sequence,
    cameras: &[assembly_project::Camera],
    cams: &[Cam],
    tcam: usize,
    speakers: &[u32],
    words: &[(Tick, Tick, Option<u32>)],
    win: Tick,
) -> BTreeMap<u32, usize> {
    let cands: Vec<usize> = (0..cams.len()).filter(|c| cams[*c].angle != tcam).collect();
    let cands = if cands.len() >= speakers.len().min(2) { cands } else { (0..cams.len()).collect() };
    let total = src.duration();
    let picked: Vec<Option<&assembly_project::Camera>> = cands.iter().map(|c| cameras.get(cams[*c].angle)).collect();
    let levels = camera_levels(s, src, &picked, win, total);
    let mut map = BTreeMap::new();
    if levels.iter().any(Vec::is_empty) {
        for (i, sp) in speakers.iter().enumerate() {
            map.insert(*sp, cands[i % cands.len()]);
        }
        return map;
    }
    let med: Vec<f32> = levels
        .iter()
        .map(|l| {
            let mut v = l.clone();
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() / 2]
        })
        .collect();
    // score[speaker][candidate] = mean level above the median while the speaker talks
    let mut scores: Vec<(f32, u32, usize)> = Vec::new();
    for sp in speakers {
        for (ci, l) in levels.iter().enumerate() {
            let (mut sum, mut n) = (0.0f32, 0usize);
            for (a, b, _) in words.iter().filter(|w| w.2 == Some(*sp)) {
                let mid = (a.0 + b.0) / 2 / win.0.max(1);
                if let Some(x) = l.get(mid as usize) {
                    sum += *x - med[ci];
                    n += 1;
                }
            }
            scores.push((if n > 0 { sum / n as f32 } else { f32::MIN }, *sp, ci));
        }
    }
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut used: Vec<usize> = Vec::new();
    for (_, sp, ci) in scores {
        if map.contains_key(&sp) || (used.contains(&ci) && used.len() < cands.len()) {
            continue;
        }
        map.insert(sp, cands[ci]);
        used.push(ci);
    }
    map
}

/// Indices of the audio tracks left audible: `audio` "all" or one camera; default the source's
/// own audio setting (Camera 1, all cameras; audio-only sources always).
fn audio_tracks_on(p: &Value, src: &Sequence, mc: &assembly_project::MulticamSource, cams: &[Cam]) -> Result<Vec<usize>> {
    let ids = match p.get("audio") {
        None | Some(Value::Null) => {
            let mut m = mc.clone();
            if m.audio == MulticamAudio::SwitchAudio {
                m.audio = MulticamAudio::AllCameras;
            }
            m.audible_tracks(None)
        }
        Some(Value::String(a)) if a == "all" => src.audio_tracks.iter().map(|t| t.id).collect(),
        Some(v) => {
            let c = camera_p(v, cams)
                .map(|c| cams[c].angle)
                .or_else(|| v.as_str().and_then(|n| mc.cameras.iter().position(|c| c.name.eq_ignore_ascii_case(n))))
                .ok_or_else(|| bad(CMD, format!("audio: \"all\" or a camera ({})", names(cams))))?;
            mc.cameras[c].audio_tracks.clone()
        }
    };
    Ok(src.audio_tracks.iter().enumerate().filter(|(_, t)| ids.contains(&t.id)).map(|(i, _)| i).collect())
}

/// `it` cut to the sequence span `a..b`.
fn slice(it: &TrackItem, a: Tick, b: Tick, _rate: FrameRate) -> TrackItem {
    let mut x = it.clone();
    let off = a - it.start;
    x.start = a;
    x.duration = b - a;
    x.source_in = it.source_in + Tick((off.0 as f64 * it.speed.abs()).round() as i64);
    x
}

/// Side-by-side framing: `split` crops each camera to the middle half and puts the first on the
/// left, the second on the right; `pip` keeps the first full frame and puts the second small in
/// the lower right corner.
pub(crate) fn lay_out(it: &mut TrackItem, first: bool, pip: bool, (w, h): (f64, f64)) {
    let set_motion = |it: &mut TrackItem, pos: Vec2, scale: Option<f64>| {
        if let Some(m) = it.effects.iter_mut().find(|e| e.effect == "motion") {
            if let Some(p) = m.param_mut("position") {
                p.value = ParamValue::Vec2(pos);
            }
            if let (Some(sc), Some(p)) = (scale, m.param_mut("scale")) {
                p.value = ParamValue::Float(sc);
            }
        }
    };
    if pip {
        if !first {
            let sc = 30.0;
            let (pw, ph) = (w * sc / 100.0, h * sc / 100.0);
            let m = w * 0.04;
            set_motion(it, Vec2 { x: w - m - pw / 2.0, y: h - m - ph / 2.0 }, Some(sc));
        }
        return;
    }
    let Some(def) = assembly_project::effect::find_effect("crop") else { return };
    let mut crop = def.instance();
    for k in ["left", "right"] {
        if let Some(p) = crop.param_mut(k) {
            p.value = ParamValue::Float(25.0);
        }
    }
    it.effects.push(crop);
    set_motion(it, Vec2 { x: if first { w * 0.25 } else { w * 0.75 }, y: h / 2.0 }, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f64) -> Tick {
        Tick::from_seconds_f64(x)
    }
    fn turn(a: f64, b: f64, cam: usize) -> Turn {
        Turn { start: s(a), end: s(b), cam }
    }

    #[test]
    fn long_turns_cut_at_each_speaker_change() {
        let shots = plan(&[turn(1.0, 10.0, 0), turn(11.0, 30.0, 1), turn(31.0, 40.0, 0)], s(45.0), s(2.0), true);
        assert_eq!(shots, vec![(s(0.0), s(11.0), Shot::Cam(0)), (s(11.0), s(31.0), Shot::Cam(1)), (s(31.0), s(45.0), Shot::Cam(0))]);
    }

    #[test]
    fn a_lone_short_reply_does_not_cut() {
        // B says "yeah" for half a second in the middle of A's answer
        let shots = plan(&[turn(0.0, 10.0, 0), turn(10.2, 10.7, 1), turn(11.0, 20.0, 0)], s(20.0), s(2.0), true);
        assert_eq!(shots, vec![(s(0.0), s(20.0), Shot::Cam(0))]);
    }

    #[test]
    fn quick_exchange_goes_side_by_side() {
        let t = [turn(0.0, 10.0, 0), turn(10.0, 11.0, 1), turn(11.0, 12.0, 0), turn(12.0, 13.0, 1), turn(13.5, 30.0, 0)];
        let shots = plan(&t, s(30.0), s(2.0), true);
        assert_eq!(shots, vec![(s(0.0), s(10.0), Shot::Cam(0)), (s(10.0), s(13.5), Shot::Both(0, 1)), (s(13.5), s(30.0), Shot::Cam(0))]);
        // never: the exchange stays on the previous shot
        let shots = plan(&t, s(30.0), s(2.0), false);
        assert_eq!(shots, vec![(s(0.0), s(30.0), Shot::Cam(0))]);
    }

    #[test]
    fn levels_pick_the_loudest_microphone() {
        let win = Tick(TICKS_PER_SECOND / 10);
        // camera 0 talks for 3 s, then camera 1 for 3 s; a 0.2 s blip on camera 0 is ignored
        let mut a = vec![-60.0f32; 60];
        let mut b = vec![-60.0f32; 60];
        a[..30].iter_mut().for_each(|x| *x = -20.0);
        b[30..].iter_mut().for_each(|x| *x = -20.0);
        a[45] = -15.0;
        a[46] = -15.0;
        // the noise floors are the quiet part
        a.extend(vec![-60.0; 60]);
        b.extend(vec![-60.0; 60]);
        let t = turns_from_levels(&[a, b], win);
        assert_eq!(
            t,
            vec![
                Turn { start: Tick::ZERO, end: Tick(3 * TICKS_PER_SECOND), cam: 0 },
                Turn { start: Tick(3 * TICKS_PER_SECOND), end: Tick(6 * TICKS_PER_SECOND), cam: 1 }
            ]
        );
    }
}
