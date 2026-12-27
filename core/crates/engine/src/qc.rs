//! Cheap looking for agents (token-efficiency lane "stills-qc"):
//!
//! - `file.exportStills`: many program stills plus one contact sheet in one call; returns paths
//!   only (files in `<project folder>/Stills`, its own folder), or with `inline` the sheet as one PNG
//!   for the in-app Chat and nothing written.
//! - `qc.motion`: The motion engine's composition checks (`assembly_motion_engine::qc`) on a native motion
//!   graphic, measured against the program frame it sits on and timed against sequence markers.
//! - `qc.sequence`: timeline checks (black and frozen frames, gaps, overlapping clips, audio clipping,
//!   true peak, silence and integrated loudness against a platform target, overlapping captions,
//!   captions drifting from the spoken words, speech with no caption, cuts in the middle of a word, and on a tall
//!   frame the speaker's face cut off or outside the crop, from the system's face finder: checks in words, so an
//!   agent opens a picture only when `qc.review` names a frame under `look`).
//!
//! - `qc.fix`: makes the concrete fixes the checks found (`[id]` before a finding: face position, fill or zoom a
//!   letterboxed clip, caption place/size/timing/missing words, a mid-word cut moved to the word edge, limiter,
//!   loudness) in ONE undo step, then re-checks and says what is left ("fixed 3, 0 left; no still needed").
//!
//! Every finding is one line: `[fix id] who @time: problem; fix hint` (the id only when qc.fix can make it). Findings
//! a viewer would not notice (a face touching the edge, one uncaptioned word, a hint) are `optional`: counted, listed
//! with `all`. Only `qc.fix` changes the project.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_motion_engine as ec;
use assembly_project::{ItemId, Sequence, TrackItem};
use assembly_time::{TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq, str_p};
use crate::{EngineError, Result, Session};

const STILLS: &str = "file.exportStills";
const MAX_STILLS: usize = 64;
/// Default still width: enough to judge framing and text, few image tokens.
pub(crate) const STILL_WIDTH: u32 = 480;
const MAX_LINES: usize = 80;
/// Contact sheet: cells `CELL` px on the long side, the sheet at most `SHEET_WIDTH` wide (an image
/// costs the AI about w*h/750 tokens: a 6-cell 16:9 sheet is ~970x370 px, ~480 tokens).
const CELL: u32 = 320;
const SHEET_WIDTH: u32 = 1280;
const SHEET_GAP: u32 = 4;
/// Mixing the whole range's audio is the slow part of qc.sequence: longer ranges skip it.
const MAX_AUDIO_SECS: f64 = 20.0 * 60.0;
/// Program samples for black frames, and their width.
const BLACK_SAMPLES: i64 = 240;
const BLACK_WIDTH: f32 = 96.0;
/// Audio windows: 0.1 s; silence = RMS under -60 dBFS for 2 s or more; clipping = a sample at 0 dBFS.
const WINDOW: f64 = 0.1;
const SILENT_RMS: f32 = 0.001;
const SILENT_FOR: f64 = 2.0;
/// A video clip shorter than this many frames is a flash frame (`shortClipFrames` changes it; 0 = off).
pub(crate) const SHORT_CLIP_FRAMES: f64 = 6.0;
const CLIP_PEAK: f32 = 0.999;
/// A cut inside a word by more than this (each side) is mid-word.
const WORD_TOL: Tick = Tick(TICKS_PER_SECOND * 3 / 100);
/// Frozen picture: program samples on movie footage that repeat bit-for-bit (every byte within this)
/// for at least FROZEN_FOR seconds. Real footage always moves a little; a stuck decoder does not.
const FROZEN_DIFF: u8 = 2;
pub(crate) const FROZEN_FOR: f64 = 2.0;
/// The limiter qc points at, as the call that adds it (then `mixer.setInsert {strip: "Mix", slot, params: {max: -1}}`).
const LIMITER: &str = "mixer.addInsert {strip: \"Mix\", effect: \"hard_limiter\"} (Maximum Amplitude `max`, default -0.1 dB; set -1 for -1 dBTP)";
/// A caption starting further than this from its first spoken word is drifting; words further than
/// DRIFT_WINDOW away are not its word.
const DRIFT_TOL: f64 = 0.25;
const DRIFT_WINDOW: f64 = 2.0;
/// A caption further off its word than this is a must-fix (closer: optional).
const DRIFT_MUST: f64 = 0.5;
/// Speech with no caption on a captioned edit: words closer than this are one stretch; a stretch is reported
/// from this length (or two words) on, at most UNCAPTIONED_LINES lines.
const UNCAPTIONED_JOIN: f64 = 1.0;
const UNCAPTIONED_MIN: f64 = 0.3;
const UNCAPTIONED_LINES: usize = 5;
/// Framing on a tall frame (the system's face finder, no model of our own): faces render at this width, count
/// from this height (share of the frame), and a face centre further out than FACE_EDGE from the middle is near
/// the edge. At most FRAMING_SAMPLES shots are looked at (the middle of each footage clip on top).
const FACE_RENDER_W: f32 = 360.0;
const MIN_FACE_H: f32 = 0.04;
const FACE_EDGE: f32 = 0.35;
/// Less than this share of the face off frame is a sliver: optional polish, not a problem.
const FACE_SLIVER: f32 = 0.15;
const FRAMING_SAMPLES: usize = 24;
const FRAMING_LINES: usize = 6;
/// Integrated loudness targets (LUFS) and how far off is fine (LU). `online` covers
/// YouTube/TikTok/Reels (-14) down to Spotify/Apple podcasts (-16). Checked only when `loudness` is given.
const LOUDNESS: [(&str, f64, f64); 4] = [("online", -14.0, 2.0), ("youtube", -14.0, 1.0), ("podcast", -16.0, 1.0), ("broadcast", -23.0, 1.0)];
/// Platforms want the true peak at or under -1 dBTP.
const MAX_TRUE_PEAK: f64 = -1.0;

/// Run mixed audio through the default export's output ceiling (its true-peak limiter), made on first use.
pub(crate) fn export_ceiling(lim: &mut Option<assembly_audio_dsp::effects::Limiter>, chans: &mut [Vec<f32>], sr: i64) {
    // the limiter as a PCM (WAV) export runs it: the ceiling less its true-peak margin (AAC runs lower still)
    let pcm = assembly_export::ExportSettings { format: assembly_export::Format::Wav, ..Default::default() };
    let Some(dbtp) = pcm.limiter_ceiling_dbtp() else { return };
    let l = lim.get_or_insert_with(|| assembly_export::ceiling_limiter(sr.clamp(1, u32::MAX as i64) as u32, chans.len().max(1), dbtp));
    let mut refs: Vec<&mut [f32]> = chans.iter_mut().map(Vec::as_mut_slice).collect();
    assembly_audio_dsp::AudioEffect::process(l, &mut refs);
}

fn secs(t: Tick) -> f64 {
    t.seconds()
}

/// Decoders a long list of frames is split over (`render_times`).
const RENDER_LANES: usize = 3;
/// Fewer frames than this per lane stay on one decoder (opening a file again costs more than it saves).
const FRAMES_PER_LANE: usize = 12;

/// A frame to render: the sequence, the time and the options.
pub(crate) type FrameJob = (ItemId, Tick, assembly_render::RenderOptions);

/// The frames `jobs` asks for, in order, each as (width, height, RGBA over black): the same pictures one
/// decoder gives, split into contiguous runs rendered side by side, the first on the session's shared sources
/// and the others on private ones (`MediaPool::private_pool`: own decoders), because one file's decoder serves
/// one request at a time and stills or a sparse sample of a long timeline are mostly seeks.
pub(crate) fn render_frames(s: &Session, jobs: &[FrameJob]) -> Vec<(usize, usize, Vec<u8>)> {
    render_frames_on(&s.project, &s.media, &s.services, jobs)
}

/// [`render_frames`] of `project` with `pool` as the shared sources (from any thread).
pub(crate) fn render_frames_on(
    project: &Arc<assembly_project::Project>,
    pool: &Arc<crate::media_pool::MediaPool>,
    services: &Arc<dyn crate::Services>,
    jobs: &[FrameJob],
) -> Vec<(usize, usize, Vec<u8>)> {
    let one = |p: &dyn assembly_render::SourceProvider, (seq, t, opts): &FrameJob| {
        let img = assembly_render::render_sequence(project, *seq, *t, *opts, p);
        (img.w, img.h, img.over_black_rgba8())
    };
    let shared = pool.provider(project.clone(), services.clone());
    let lanes = (jobs.len() / FRAMES_PER_LANE).clamp(1, RENDER_LANES);
    if lanes == 1 {
        return jobs.iter().map(|j| one(&shared, j)).collect();
    }
    let per = jobs.len().div_ceil(lanes);
    let private: Vec<_> = (1..lanes).map(|_| pool.lane_pool().provider(project.clone(), services.clone())).collect();
    // the caller's catch-up hint (thread-local) holds on the other lanes too
    let catch_up = assembly_media::cancel::catch_up();
    let mut runs: Vec<Option<Vec<(usize, usize, Vec<u8>)>>> = std::thread::scope(|sc| {
        let one = &one;
        let rest: Vec<_> = jobs
            .chunks(per)
            .skip(1)
            .zip(&private)
            .map(|(run, p)| sc.spawn(move || assembly_media::cancel::with_catch_up(catch_up, || run.iter().map(|j| one(p, j)).collect::<Vec<_>>())))
            .collect();
        let mut out = vec![Some(jobs.chunks(per).next().unwrap_or_default().iter().map(|j| one(&shared, j)).collect())];
        out.extend(rest.into_iter().map(|r| r.join().ok()));
        out
    });
    // a lane that failed is rendered again here, on the shared sources
    let mut all = Vec::with_capacity(jobs.len());
    for (k, run) in jobs.chunks(per).enumerate() {
        match runs.get_mut(k).and_then(Option::take) {
            Some(frames) => all.extend(frames),
            None => all.extend(run.iter().map(|j| one(&shared, j))),
        }
    }
    all
}

/// A render of each of `jobs` (a project copy, then the sequence, time and options), handed to `f` on the decoder lane
/// that made it; in order. Like [`render_frames`], but every job is mostly a seek of its own (moments spread over a
/// timeline), so they are spread over up to RENDER_LANES decoders from two jobs on.
pub(crate) fn render_each<T: Send>(s: &Session, jobs: &[(Arc<assembly_project::Project>, FrameJob)], f: impl Fn(assembly_render::Image) -> T + Sync) -> Vec<T> {
    let services = &s.services;
    let render = |pool: &Arc<crate::media_pool::MediaPool>, (project, (seq, t, opts)): &(Arc<assembly_project::Project>, FrameJob)| {
        f(assembly_render::render_sequence(project, *seq, *t, *opts, &pool.provider(project.clone(), services.clone())))
    };
    let lanes = if cfg!(target_arch = "wasm32") { 1 } else { jobs.len().clamp(1, RENDER_LANES) };
    if lanes == 1 {
        return jobs.iter().map(|j| render(&s.media, j)).collect();
    }
    let per = jobs.len().div_ceil(lanes);
    let pools: Vec<_> = (0..lanes).map(|k| if k == 0 { s.media.clone() } else { s.media.lane_pool() }).collect();
    let catch_up = assembly_media::cancel::catch_up();
    let render = &render;
    std::thread::scope(|sc| {
        let runs: Vec<_> = jobs
            .chunks(per)
            .zip(&pools)
            .map(|(run, pool)| sc.spawn(move || assembly_media::cancel::with_catch_up(catch_up, || run.iter().map(|j| render(pool, j)).collect::<Vec<_>>())))
            .collect();
        runs.into_iter().flat_map(|r| r.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    })
}

pub(crate) fn seconds_list(p: &Value, key: &str, cmd: &str) -> Result<Option<Vec<Tick>>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 256)
            .and_then(|a| a.iter().map(|x| x.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(Tick::from_seconds_f64)).collect())
            .map(Some)
            .ok_or_else(|| bad(cmd, format!("{key}: 1-256 times in seconds"))),
    }
}

fn lines_out(mut v: Vec<(Tick, String)>) -> Value {
    v.sort_by_key(|f| f.0);
    let more = v.len().saturating_sub(MAX_LINES);
    let mut out: Vec<String> = v.into_iter().take(MAX_LINES).map(|f| f.1).collect();
    if more > 0 {
        out.push(format!("... and {more} more findings; check a shorter range (from/to)"));
    }
    json!({"findings": out})
}

// ------------------------------------------------------------------ file.exportStills

/// The folder stills go to: `<project folder>/Stills`, the command's own folder (it may overwrite
/// its own earlier stills there, nothing else; the project folder is an approved root). `dir`
/// picks another folder (relative to the project folder, or absolute), made if missing, but only
/// inside an approved folder (the project folder, Settings > Project & Media, the CLI's working
/// folder): the same bounds as imports, so the in-app Chat still can't write anywhere else.
pub(crate) fn stills_dir(s: &Session, dir: Option<&str>) -> Result<PathBuf> {
    let roots = crate::media_import::approved_roots(s);
    let project = crate::media_import::project_folder(s);
    let project = project.as_deref();
    let d = match dir {
        None => project.ok_or_else(|| bad(STILLS, "save the project first, or pass inline: true"))?.join("Stills"),
        Some(d) if Path::new(d).is_absolute() => PathBuf::from(d),
        Some(d) => project.ok_or_else(|| bad(STILLS, "dir: a relative folder needs a saved project; give an absolute path"))?.join(d),
    };
    if d.components().any(|c| c == std::path::Component::ParentDir) {
        return Err(bad(STILLS, format!("{}: `..` is not allowed in dir", d.display())));
    }
    // The nearest folder that exists must already be inside an approved folder before anything is made.
    let existing = d.ancestors().find(|a| a.exists()).unwrap_or(&d);
    crate::media_import::resolve_any(&existing.to_string_lossy(), &roots).map_err(|e| bad(STILLS, e))?;
    std::fs::create_dir_all(&d).map_err(|e| bad(STILLS, format!("{}: {e}", d.display())))?;
    let dir = crate::media_import::resolve_any(&d.to_string_lossy(), &roots).map_err(|e| bad(STILLS, e))?;
    if !dir.is_dir() {
        return Err(bad(STILLS, format!("{}: not a folder", dir.display())));
    }
    Ok(dir)
}

/// A still's file name from `pattern`: `{s}` the time in seconds (`{s:05.1f}`: zero-padded width
/// and decimals, as in Python; `{s}` alone is `{s:.2f}`), `{i}` its number in time order (`{i:03}`),
/// `{seq}` the sequence's row (with `sequences`) and `{name}` the `name` prefix. One plain .png name.
pub(crate) fn still_name(pattern: &str, name: &str, t: f64, i: usize, seq: usize) -> Result<String> {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}').ok_or_else(|| bad(STILLS, "pattern: unclosed {"))? + open;
        let (key, spec) = rest[open + 1..close].split_once(':').unwrap_or((&rest[open + 1..close], ""));
        let spec = spec.strip_suffix('f').unwrap_or(spec);
        let zero = spec.starts_with('0');
        let (width, prec) = spec.split_once('.').unwrap_or((spec, ""));
        let num = |x: &str, d: usize| {
            if x.is_empty() { Ok(d) } else { x.parse::<usize>().ok().filter(|n| *n <= 32).ok_or_else(|| bad(STILLS, format!("pattern: bad format `{spec}`"))) }
        };
        let (w, p) = (num(width, 0)?, num(prec, 2)?);
        let int = |v: usize| if zero { format!("{v:0w$}") } else { format!("{v:w$}") };
        out.push_str(&match key {
            "s" if zero => format!("{t:0w$.p$}"),
            "s" => format!("{t:w$.p$}"),
            "i" => int(i),
            "seq" => int(seq),
            "name" => name.to_string(),
            _ => return Err(bad(STILLS, format!("pattern: unknown {{{key}}}; use {{s}}, {{i}}, {{seq}} or {{name}}"))),
        });
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    if out.is_empty() || out.contains(['/', '\\']) || out.starts_with('.') || !out.to_lowercase().ends_with(".png") {
        return Err(bad(STILLS, format!("pattern: `{out}` must be a plain file name ending in .png")));
    }
    Ok(out)
}

pub(crate) fn write_png(s: &Session, path: &Path, rgba: Vec<u8>, w: u32, h: u32) -> Result<()> {
    write_png_sig(s, path, rgba, w, h, None)
}

/// The PNG text key that holds what a still's picture is made of (`file.exportStills {changed}`).
const SIG_KEY: &str = "assembly:picture";

/// `write_png` with the picture signature in a `tEXt` chunk right after the header.
fn write_png_sig(s: &Session, path: &Path, rgba: Vec<u8>, w: u32, h: u32, sig: Option<&str>) -> Result<()> {
    // Never through a link or onto a folder.
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(bad(STILLS, format!("{} exists and is not a plain file", path.display())));
    }
    let mut bytes = assembly_export::encode_still(assembly_export::Format::PngSequence, rgba, w, h).map_err(|e| EngineError::Other(e.to_string()))?;
    if let Some(sig) = sig.filter(|_| bytes.len() > 33) {
        let mut data = format!("{SIG_KEY}\0{sig}").into_bytes();
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        let mut body = b"tEXt".to_vec();
        body.append(&mut data);
        chunk.extend_from_slice(&body);
        chunk.extend_from_slice(&crc32(&body).to_be_bytes());
        // 8-byte signature + IHDR (4 length + 4 type + 13 data + 4 crc) = 33
        bytes.splice(33..33, chunk);
    }
    let name = path.to_string_lossy();
    s.services.write_file(&name, &bytes).map_err(|e| EngineError::Other(format!("{name}: {e}")))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for b in bytes {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// The picture signature a still was written with (`None`: no file, or not written by `file.exportStills`).
fn still_sig(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 33 + 8 + 64];
    let n = std::io::Read::read(&mut f, &mut head).ok()?;
    let chunk = head.get(33..n)?;
    let len = u32::from_be_bytes(chunk.get(0..4)?.try_into().ok()?) as usize;
    if chunk.get(4..8)? != b"tEXt" {
        return None;
    }
    let text = std::str::from_utf8(chunk.get(8..8 + len)?).ok()?;
    text.strip_prefix(SIG_KEY)?.strip_prefix('\0').map(str::to_string)
}

/// The frame settings and the captions on screen at `t` (each track's look plus the captions showing then, with
/// their timing): a caption moved elsewhere on the timeline leaves this still alone.
fn frame_sig(p: &assembly_project::Project, seq: ItemId, t: Tick) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some(q) = p.sequence(seq) else { return 0 };
    let mut parts = vec![serde_json::to_string(&q.settings).unwrap_or_default()];
    for tr in q.caption_tracks.iter().filter(|tr| tr.enabled) {
        let mut look = serde_json::to_value(tr).unwrap_or_default();
        if let Some(o) = look.as_object_mut() {
            o.remove("captions");
        }
        parts.push(look.to_string());
        parts.extend(tr.captions.iter().filter(|c| c.start <= t && t < c.start + c.duration).map(|c| serde_json::to_string(c).unwrap_or_default()));
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// `"7 PNGs, each 1920x1080 (read back from the files): t010.0.png ... t1850.0.png in <dir>"`: the
/// files as written, so nobody opens them to check names and sizes.
fn files_line(dir: &Path, paths: &[PathBuf]) -> String {
    let size = |p: &PathBuf| -> Option<(u32, u32)> {
        let mut head = [0u8; 24];
        std::io::Read::read_exact(&mut std::fs::File::open(p).ok()?, &mut head).ok()?;
        Some((u32::from_be_bytes(head[16..20].try_into().ok()?), u32::from_be_bytes(head[20..24].try_into().ok()?)))
    };
    let sizes: Vec<Option<(u32, u32)>> = paths.iter().map(size).collect();
    let names: Vec<String> = paths.iter().map(|p| p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())).collect();
    let shown = if names.len() <= 8 { names.join(", ") } else { format!("{}, ... {}", names[..4].join(", "), names[names.len() - 2..].join(", ")) };
    let each = match sizes.first() {
        Some(Some((w, h))) if sizes.iter().all(|x| *x == Some((*w, *h))) => format!("each {w}x{h}"),
        _ => format!("sizes {}", sizes.iter().map(|x| x.map_or("missing".into(), |(w, h)| format!("{w}x{h}"))).collect::<Vec<_>>().join(" ")),
    };
    format!("{} PNGs on disk, {each}: {shown} in {}", paths.len(), dir.display())
}

/// `cutlist: dir` of `file.exportStills`: `cutlist.json` + `deliverable.json` (the facts: length, size, fps,
/// project) in `dir` (absolute, or relative to the project folder).
pub(crate) fn write_cutlist(s: &Session, seq: ItemId, dir: &str) -> Result<String> {
    let d = Path::new(dir);
    let d = if d.is_absolute() {
        d.to_path_buf()
    } else {
        let base = s
            .path
            .as_deref()
            .and_then(|p| Path::new(p).parent())
            .ok_or_else(|| bad(STILLS, "cutlist: a relative folder needs a saved project; give an absolute path"))?;
        base.join(d)
    };
    let list = crate::cut_check::cut_list(&s.project, seq).ok_or_else(|| bad(STILLS, format!("{} is not a sequence", seq.0)))?;
    crate::edit_apply::write_out(s, &d, seq, &list).map_err(|e| bad(STILLS, format!("cutlist: {e}")))?;
    let sbs = list.to_json()["segments"].as_array().map_or(0, |a| a.iter().filter(|x| x.get("layout").is_some()).count());
    let layout = if sbs > 0 { format!(", {sbs} in side-by-side shots") } else { String::new() };
    Ok(format!(
        "wrote {} + deliverable.json: {} pieces{layout}, {:.3} s, {}x{} @{}",
        d.join("cutlist.json").display(),
        list.segs.len(),
        list.duration,
        list.size.0,
        list.size.1,
        list.fps
    ))
}

/// The sequence markers `markers` picks: true = every one, text = those whose name or comment has it.
pub(crate) fn picked_markers<'a>(q: &'a Sequence, p: &Value, cmd: &str) -> Result<Vec<&'a assembly_project::Marker>> {
    match p.get("markers") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(vec![]),
        Some(Value::Bool(true)) => Ok(q.markers.iter().collect()),
        Some(Value::String(f)) => {
            let f = f.to_lowercase();
            Ok(q.markers.iter().filter(|m| m.name.to_lowercase().contains(&f) || m.comment.to_lowercase().contains(&f)).collect())
        }
        Some(_) => Err(bad(cmd, "markers: true (every sequence marker) or text to match marker names")),
    }
}

/// The stills requests remembered for one sequence (one per output folder, newest last).
pub(crate) fn remembered(s: &Session, seq: ItemId) -> Vec<Value> {
    s.project.agent_stills.get(&seq).and_then(|t| serde_json::from_str::<Vec<Value>>(t).ok()).unwrap_or_default()
}

/// A remembered request's rank: the most stills, then the biggest (width, at most the sequence's).
fn stills_rank(s: &Session, r: &Value) -> (usize, u64) {
    let seq = r.get("sequences").and_then(|v| v.get(0)).and_then(Value::as_u64).map(ItemId);
    let sw = seq.and_then(|id| s.project.sequence(id)).map_or(u64::MAX, |q| u64::from(q.settings.width));
    let size = r.get("size").and_then(Value::as_u64).unwrap_or(u64::from(STILL_WIDTH)).min(sw);
    (r.get("times").and_then(Value::as_array).map_or(0, Vec::len), size)
}

/// The delivered stills among `reqs`: the most, then the biggest, then the newest (not a one-frame check).
pub(crate) fn delivered(s: &Session, reqs: Vec<Value>) -> Option<Value> {
    reqs.into_iter().enumerate().max_by_key(|(i, r)| (stills_rank(s, r), *i)).map(|(_, r)| r)
}

/// The stills requests `again` and the project note use for `seq`: its own; else, when the edit was rebuilt
/// (a newer sequence of the same name, or the old one is gone), the newest such sequence's, aimed at `seq`.
pub(crate) fn stills_memory(s: &Session, seq: ItemId) -> Vec<Value> {
    let own = remembered(s, seq);
    if !own.is_empty() {
        return own;
    }
    let name = s.project.item(seq).map(|i| i.name.as_str());
    let from = s.project.agent_stills.keys().rev().find(|id| s.project.sequence(**id).is_none() || s.project.item(**id).map(|i| i.name.as_str()) == name);
    let one = |r: &Value| r.get("sequences").and_then(Value::as_array).is_none_or(|a| a.len() <= 1);
    from.map_or_else(Vec::new, |id| remembered(s, *id))
        .into_iter()
        .filter(one)
        .map(|mut r| {
            r["sequences"] = json!([seq.0]);
            r
        })
        .collect()
}

/// `again: true`: a remembered request of this sequence (`sequences[0]`, else the active one, else its rebuilt
/// predecessor's; else the only sequence with one), the one written to `dir` when given, else the delivered
/// one, with the given keys over it; given `times` are added.
fn stills_request(s: &Session, p: &Value) -> Result<Value> {
    if p.get("again").is_none_or(|v| v == &json!(false)) {
        return Ok(p.clone());
    }
    if p.get("again") != Some(&json!(true)) {
        return Err(bad(STILLS, "again: true (redo the last stills of this sequence)"));
    }
    let want = p.get("sequences").and_then(|v| v.get(0)).and_then(Value::as_u64).map(ItemId).or(s.state.active_sequence);
    let memory = &s.project.agent_stills;
    let mut all = want.map_or_else(Vec::new, |id| stills_memory(s, id));
    if all.is_empty() {
        all = match memory.keys().next() {
            Some(id) if memory.len() == 1 => remembered(s, *id),
            None => return Err(bad(STILLS, "again: no earlier file.exportStills in this project; pass times")),
            _ => {
                let ids: Vec<u64> = memory.keys().map(|k| k.0).collect();
                return Err(bad(STILLS, format!("again: this sequence has no earlier stills; pass sequences: [id] (remembered: {ids:?})")));
            }
        };
    }
    if let Some(d) = str_p(p, "dir") {
        all.retain(|r| r.get("dir").and_then(Value::as_str) == Some(d));
    }
    let mut req = delivered(s, all).ok_or_else(|| bad(STILLS, "again: no earlier stills were written to that dir"))?;
    for (k, v) in p.as_object().into_iter().flatten().filter(|(k, _)| k.as_str() != "again") {
        match (k.as_str(), req.get_mut("times").and_then(Value::as_array_mut), v.as_array()) {
            ("times", Some(old), Some(new)) => old.extend(new.iter().cloned()),
            _ => req[k] = v.clone(),
        }
    }
    Ok(req)
}

/// Remember a written stills request for `again` (no undo step): one per output folder per sequence (a smaller
/// check in the same folder never replaces bigger stills), at most 4, the delivered one always kept. A project
/// that was saved and unchanged is saved again, so the memory survives a session that never passes --save.
fn remember_stills(s: &mut Session, seqs: &[ItemId], p: &Value) {
    let mut req = p.clone();
    if let Some(o) = req.as_object_mut() {
        o.remove("again");
        o.insert("sequences".into(), json!(seqs.iter().map(|i| i.0).collect::<Vec<_>>()));
    }
    let mut all = remembered(s, seqs[0]);
    let size = stills_rank(s, &req).1;
    all.retain(|r| r.get("dir") != req.get("dir") || stills_rank(s, r).1 > size);
    all.push(req);
    while all.len() > 4 {
        let best = delivered(s, all.clone()).and_then(|b| all.iter().position(|r| *r == b));
        all.remove(usize::from(best == Some(0)));
    }
    let text = Value::Array(all).to_string();
    if s.project.agent_stills.get(&seqs[0]) == Some(&text) {
        return;
    }
    let clean = !s.is_dirty();
    Arc::make_mut(&mut s.project).agent_stills.insert(seqs[0], text);
    if clean && s.path.is_some() {
        let _ = s.execute("file.save", json!({}));
    }
}

/// `file.exportStills` params; any other key fails (a `width` that silently gave 480 px stills cost a hunt).
const STILLS_KEYS: [&str; 15] =
    ["times", "markers", "sequences", "size", "sheet", "stills", "inline", "name", "dir", "pattern", "again", "changed", "pastEnd", "cutlist", "cell"];

fn export_stills(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(k) = p.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !STILLS_KEYS.contains(&k.as_str())) {
        let w = s.state.active_sequence.and_then(|id| s.project.sequence(id)).map_or(1920, |q| q.settings.width);
        return Err(bad(STILLS, format!("`{k}` is not a param; size: still width px (default 480, full {w}); pattern: file names like \"t{{s:05.1f}}.png\"")));
    }
    let req = stills_request(s, p)?;

    let p = &req;
    let active = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    // `sequences`: the same moments of several sequences on one sheet (one row each), so checking
    // three shorts is one look instead of three.
    let seqs: Vec<ItemId> = match p.get("sequences") {
        None => vec![active],
        Some(v) => v
            .as_array()
            .filter(|a| (1..=16).contains(&a.len()))
            .and_then(|a| a.iter().map(|x| x.as_u64().map(ItemId)).collect::<Option<Vec<_>>>())
            .ok_or_else(|| bad(STILLS, "sequences: 1-16 sequence ids"))?,
    };
    let q = s.project.sequence(seqs[0]).ok_or_else(|| bad(STILLS, format!("{} is not a sequence", seqs[0].0)))?;
    let mut times = seconds_list(p, "times", STILLS)?.unwrap_or_default();
    // more markers than stills fit: an even spread of them (the given times always stay)
    let mut marks: Vec<Tick> = picked_markers(q, p, STILLS)?.iter().map(|m| m.start).filter(|t| !times.contains(t)).collect();
    marks.sort();
    marks.dedup();
    let room = (MAX_STILLS / seqs.len()).saturating_sub(times.len());
    let spread = (marks.len() > room && room > 0)
        .then(|| format!("{} markers, {room} stills: an even spread of them (markers: \"text\" or times picks others)", marks.len()));
    if spread.is_some() {
        let n = marks.len();
        marks = (0..room).map(|i| marks[i * n / room]).collect();
    }
    times.extend(marks);
    times.sort();
    times.dedup();
    if times.is_empty() || times.len() * seqs.len() > MAX_STILLS {
        return Err(bad(STILLS, format!("give 1-{MAX_STILLS} stills in all (times or markers, times every sequence)")));
    }
    // Times past the end (the edit got shorter since the times were picked) are skipped with a
    // warning instead of failing the whole call.
    let mut shortest = None;
    for &id in &seqs {
        let sq = s.project.sequence(id).ok_or_else(|| bad(STILLS, format!("{} is not a sequence", id.0)))?;
        shortest = Some(shortest.map_or(sq.duration(), |l: Tick| l.min(sq.duration())));
    }
    let length = shortest.unwrap_or(Tick::ZERO);
    // `pastEnd: "last"`: a time past the end (the cut got shorter than the asked times) is the last frame,
    // still under its own name, so a fixed set of deliverable stills is always complete.
    let last_frame = match p.get("pastEnd") {
        None | Some(Value::Null) => false,
        Some(v) => match v.as_str() {
            Some("skip") => false,
            Some("last") => true,
            _ => return Err(bad(STILLS, "pastEnd: \"skip\" (default: no still) or \"last\" (the last frame, under that time's name)")),
        },
    };
    let changed_only = match p.get("changed") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| bad(STILLS, "changed: true (only stills whose picture changed since they were written) or false"))?,
    };
    let past: Vec<Tick> = times.iter().copied().filter(|t| *t >= length).collect();
    if !last_frame {
        times.retain(|t| *t < length);
    }
    if times.is_empty() || length <= Tick::ZERO {
        return Err(bad(STILLS, format!("every time is past the end of the sequence ({:.2}s); pastEnd: \"last\" writes its last frame", secs(length))));
    }
    let mut shots = vec![];
    for &id in &seqs {
        shots.extend(times.iter().map(|t| (id, *t)));
    }
    let sw = q.settings.width.max(1);
    let inline = p.get("inline").and_then(Value::as_bool).unwrap_or(false);
    // a size wider than the sequence is the sequence's own width (said in `sized`), not an error: a script asking
    // every sequence for the same still size must not stop at the first small one
    let mut sized = None;
    let width = match p.get("size") {
        None => STILL_WIDTH.min(sw),
        Some(v) => match v.as_u64().filter(|w| *w >= 16) {
            Some(w) if w > u64::from(sw) => {
                sized = Some(format!("size {w} is wider than the sequence; stills are its full width, {sw} px"));
                sw
            }
            Some(w) => w as u32,
            None => return Err(bad(STILLS, format!("size: still width in pixels, 16-{sw}"))),
        },
    };
    let cell = match p.get("cell") {
        None | Some(Value::Null) => CELL,
        Some(v) => v
            .as_u64()
            .filter(|c| (64..=1024).contains(c))
            .map(|c| c as u32)
            .ok_or_else(|| bad(STILLS, "cell: sheet cell size in pixels (long side), 64-1024"))?,
    };
    let dir = if inline { None } else { Some(stills_dir(s, str_p(p, "dir"))?) };
    // `stills: false`: only the contact sheet is written (one file, one look), not each still.
    let each = match p.get("stills") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| bad(STILLS, "stills: true or false (false = only the contact sheet)"))?,
    };
    let name = crate::keyboard::sanitize(str_p(p, "name").unwrap_or_else(|| s.project.item(seqs[0]).map_or("Sequence", |i| i.name.as_str())));
    // Every still's file, named (and checked for clashes) before anything is rendered.
    let mut paths = vec![];
    if let Some(dir) = dir.as_ref().filter(|_| each) {
        let mut seen = std::collections::HashSet::new();
        for (k, &(_, t)) in shots.iter().enumerate() {
            let (row, i) = (k / times.len() + 1, k % times.len() + 1);
            let path = dir.join(match str_p(p, "pattern") {
                Some(pat) => still_name(pat, &name, secs(t), i, row)?,
                None if seqs.len() == 1 => format!("{name}-{:08.2}s.png", secs(t)),
                None => format!("{name}-{row}-{:08.2}s.png", secs(t)),
            });
            if !seen.insert(path.clone()) {
                return Err(bad(STILLS, format!("pattern: two stills would both be {}; add {{s}}, {{i}} or {{seq}}", path.display())));
            }
            paths.push(path);
        }
    }
    // Every still fits the first sequence's frame at `width`, so a 9:16 short next to a 16:9 episode
    // stays the same height instead of stretching every cell (and the sheet) to its full size.
    let sizes: Vec<(u32, u32)> =
        seqs.iter().map(|id| s.project.sequence(*id).map_or((1, 1), |q| (q.settings.width.max(1), q.settings.height.max(1)))).collect();
    let aspect = sizes.first().map_or(1.0, |&(w, h)| h as f32 / w as f32);
    let (bw, bh) = (width as f32, width as f32 * aspect);
    // The sheet's cell box: `cell` on the long side, smaller when a row of cells would pass SHEET_WIDTH.
    let (cols, cbox) = sheet_grid(times.len(), seqs.len(), aspect, cell);
    let mut stills = vec![];
    let mut cells = vec![];
    let mut kept = vec![];
    let mut sig_items = std::collections::HashMap::new();
    // what to render (in shot order), then every frame at once (`render_frames`), then the files
    let mut todo: Vec<(usize, f64, String, FrameJob)> = vec![];
    for (k, (row, &(seq_id, t))) in shots.iter().enumerate().map(|(i, x)| (i / times.len(), x)).enumerate() {
        let (sw_i, sh_i) = sizes.get(row).copied().unwrap_or((1, 1));
        // A sheet-only call renders straight at cell size (cheapest); stills render at `width`.
        let (fw, fh) = if (each && !inline) || (inline && shots.len() == 1) { (bw, bh) } else { cbox };
        let scale = (fw / sw_i as f32).min(fh / sh_i as f32);
        let opts = assembly_render::RenderOptions { scale, captions: true, ..Default::default() };
        // The frame the playhead, the Program monitor and an export show at `t` (the one that starts at or
        // before it): a time between two frames would otherwise render a moment no exported frame has.
        // Past the end (pastEnd: "last"): the sequence's last frame.
        let at = s.project.sequence(seq_id).map_or(t, |q| {
            let r = q.settings.frame_rate;
            if t >= q.duration() { r.snap(q.duration() - r.frame_duration()) } else { r.snap(t) }
        });
        // What the picture is made of, stored in the PNG: `changed: true` skips a still whose file already
        // shows this picture.
        let sig = format!(
            "{:016x}",
            crate::edit_apply::picture_sig(&s.project, seq_id, at, &mut sig_items)
                ^ frame_sig(&s.project, seq_id, at).rotate_left(17)
                ^ u64::from(fw as u32).rotate_left(41)
        );
        let path = paths.get(k);
        if changed_only && path.is_some_and(|f| still_sig(f).as_deref() == Some(sig.as_str())) {
            kept.push(secs(t));
            continue;
        }
        todo.push((k, secs(t), sig, (seq_id, at, opts)));
    }
    let jobs: Vec<FrameJob> = todo.iter().map(|x| x.3).collect();
    for ((k, t, sig, _), (w, h, rgba)) in todo.iter().zip(render_frames(s, &jobs)) {
        let (w, h) = (w as u32, h as u32);
        if let Some(path) = paths.get(*k) {
            write_png_sig(s, path, rgba.clone(), w, h, Some(sig))?;
            stills.push(json!({"time": t, "path": path}));
        }
        cells.push((rgba, w, h, *t));
    }
    let mut out = json!({"size": cells.first().map(|c| [c.1, c.2])});
    if !kept.is_empty() {
        let list: Vec<String> = kept.iter().map(|t| format!("{t:.1}")).collect();
        out["unchanged"] = json!(format!("{} kept (picture unchanged): {}", kept.len(), list.join(", ")));
    }
    if let Some(w) = seqs.iter().find_map(|q| crate::relink::offline_warning(s, *q)) {
        out["warning"] = json!(w);
    }
    if let Some(m) = spread {
        out["markers"] = json!(m);
    }
    if let Some(n) = sized {
        out["sized"] = json!(n);
    }
    if !past.is_empty() {
        let list: Vec<String> = past.iter().map(|t| format!("{:.2}", secs(*t))).collect();
        out[if last_frame { "pastEnd" } else { "skipped" }] = json!(if last_frame {
            format!("{}s: past the end ({:.2}s), the last frame under that name", list.join("s, "), secs(length))
        } else {
            format!("{}s: past the end of the sequence ({:.2}s), no still (pastEnd: \"last\" writes the last frame)", list.join("s, "), secs(length))
        });
    }
    if let Some(d) = dir.as_ref().filter(|_| each && !paths.is_empty()) {
        out["files"] = json!(files_line(d, &paths));
    }
    if dir.is_some() && each {
        out["stills"] = json!(stills);
        out["note"] = json!("stills written, not shown; qc.review describes them in text, and the sheet is the one image to look at if needed");
    } else {
        out["times"] = json!(times.iter().map(|t| secs(*t)).collect::<Vec<_>>());
    }
    let sheet = inline || !each || p.get("sheet").and_then(Value::as_bool).unwrap_or(true);
    if changed_only && !kept.is_empty() && cells.len() > 1 && sheet && each {
        out["sheetOf"] = json!("the changed stills only");
    }
    if inline && cells.len() == 1 {
        let (rgba, w, h, _) = cells.swap_remove(0);
        out["image"] = inline_png(rgba, w, h)?;
    } else if sheet && (cells.len() > 1 || (!each && !cells.is_empty())) {
        let (sheet, w, h) = contact_sheet(&cells, cols, cbox);
        let order = if seqs.len() > 1 { "one row per sequence (in `sequences` order), in time order" } else { "row by row, in time order" };
        out["sheet"] = json!({"grid": [cols, (cells.len() as u32).div_ceil(cols)], "order": order, "px": [w, h]});
        match &dir {
            Some(dir) => {
                let path = dir.join(format!("{name}-sheet.png"));
                write_png(s, &path, sheet, w, h)?;
                out["sheet"]["path"] = json!(path);
            }
            None => out["image"] = inline_png(sheet, w, h)?,
        }
    }
    // `cutlist`: the cut list and the deliverable's facts written next to the stills, same call
    if let Some(d) = str_p(p, "cutlist") {
        out["cutlist"] = json!(write_cutlist(s, seqs[0], d)?);
    }
    // qc.review's own sheet is a check, not a deliverable: `again` must not redo it
    if !inline && p.get("name").and_then(Value::as_str) != Some("review") {
        remember_stills(s, &seqs, p);
    }
    Ok(out)
}

/// Columns and cell box `(w, h)` of a contact sheet: `cell` px on the cell's long side; a
/// single-sequence sheet wraps into balanced rows no wider than SHEET_WIDTH; several sequences
/// keep one row each (cells shrink to fit).
pub(crate) fn sheet_grid(n: usize, rows_of_seqs: usize, aspect: f32, cell: u32) -> (u32, (f32, f32)) {
    let cell = cell as f32;
    let (mut cw, mut ch) = if aspect <= 1.0 { (cell, cell * aspect) } else { (cell / aspect, cell) };
    let gap = SHEET_GAP as f32;
    let cols = if rows_of_seqs > 1 {
        n as u32
    } else {
        let fit = (((SHEET_WIDTH as f32 + gap) / (cw.floor() + gap)) as u32).max(1);
        let rows = (n as u32).div_ceil(fit);
        (n as u32).div_ceil(rows.max(1)).max(1)
    };
    let room = (SHEET_WIDTH as f32 - (cols as f32 - 1.0) * gap) / cols as f32;
    if cw > room {
        ch *= room / cw;
        cw = room;
    }
    (cols, (cw.floor().max(8.0), ch.floor().max(8.0)))
}

/// Area-average downscale of an RGBA image into at most `bw`x`bh`, keeping its aspect.
fn downscale(rgba: &[u8], w: u32, h: u32, bw: f32, bh: f32) -> (Vec<u8>, u32, u32) {
    let k = (bw / w.max(1) as f32).min(bh / h.max(1) as f32);
    if k >= 1.0 {
        return (rgba.to_vec(), w, h);
    }
    let (nw, nh) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let (sy0, sy1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1).min(h));
        for x in 0..nw {
            let (sx0, sx1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1).min(w));
            let mut acc = [0u32; 4];
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let i = ((sy * w + sx) * 4) as usize;
                    for (a, v) in acc.iter_mut().zip(&rgba[i..i + 4]) {
                        *a += u32::from(*v);
                    }
                }
            }
            let n = (sy1 - sy0) * (sx1 - sx0);
            let o = ((y * nw + x) * 4) as usize;
            for (c, a) in out[o..o + 4].iter_mut().zip(acc) {
                *c = (a / n.max(1)) as u8;
            }
        }
    }
    (out, nw, nh)
}

/// 3x5 pixel glyphs for the time labels: digits, '.', 's', ':', '-'.
fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '.' => [0, 0, 0, 0, 2],
        's' => [0, 3, 6, 1, 6],
        ':' => [0, 2, 0, 2, 0],
        '-' => [0, 0, 7, 0, 0],
        _ => [0; 5],
    }
}

/// White label text on a black box at the top-left of `(x0, y0)` in a `w`-wide RGBA image.
fn draw_label(img: &mut [u8], w: u32, x0: u32, y0: u32, text: &str) {
    const PX: u32 = 2;
    let n = text.chars().count() as u32;
    let (bw, bh) = (n * 4 * PX + 2 * PX, 7 * PX);
    let mut put = |x: u32, y: u32, v: u8| {
        if x < w {
            let i = (((y0 + y) * w + x0 + x) * 4) as usize;
            if let Some(px) = img.get_mut(i..i + 3) {
                px.fill(v);
            }
        }
    };
    for y in 0..bh {
        for x in 0..bw {
            put(x, y, 0);
        }
    }
    for (k, c) in text.chars().enumerate() {
        for (r, bits) in glyph(c).iter().enumerate() {
            for b in 0..3u32 {
                if bits & (4 >> b) != 0 {
                    for dy in 0..PX {
                        for dx in 0..PX {
                            put(PX + (k as u32 * 4 + b) * PX + dx, PX + r as u32 * PX + dy, 255);
                        }
                    }
                }
            }
        }
    }
}

/// The contact sheet: each cell downscaled into the cell box, centred, labelled with its time.
fn contact_sheet(cells: &[(Vec<u8>, u32, u32, f64)], cols: u32, cbox: (f32, f32)) -> (Vec<u8>, u32, u32) {
    let small: Vec<(Vec<u8>, u32, u32, f64)> = cells
        .iter()
        .map(|(rgba, w, h, t)| {
            let (px, w, h) = downscale(rgba, *w, *h, cbox.0, cbox.1);
            (px, w, h, *t)
        })
        .collect();
    let rows = (small.len() as u32).div_ceil(cols);
    let (cw, ch) = (small.iter().map(|c| c.1).max().unwrap_or(1), small.iter().map(|c| c.2).max().unwrap_or(1));
    let (w, h) = (cols * cw + (cols - 1) * SHEET_GAP, rows * ch + (rows - 1) * SHEET_GAP);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for px in sheet.chunks_exact_mut(4) {
        px[3] = 255;
    }
    for (i, (rgba, cw_i, ch_i, t)) in small.iter().enumerate() {
        // Centred in its cell (a narrower short sits in the middle of a wide cell).
        let (cx, cy) = ((i as u32 % cols) * (cw + SHEET_GAP), (i as u32 / cols) * (ch + SHEET_GAP));
        let (x0, y0) = (cx + (cw - cw_i) / 2, cy + (ch - ch_i) / 2);
        for y in 0..*ch_i {
            let src = (y * cw_i * 4) as usize..((y + 1) * cw_i * 4) as usize;
            let dst = (((y0 + y) * w + x0) * 4) as usize;
            if let (Some(src), Some(dst)) = (rgba.get(src), sheet.get_mut(dst..dst + (cw_i * 4) as usize)) {
                dst.copy_from_slice(src);
            }
        }
        draw_label(&mut sheet, w, x0, y0, &format!("{t:.1}s"));
    }
    (sheet, w, h)
}

/// Source sheets: frames per clip (one clip alone: a grid of SOURCE_ONE; several: one row each of SOURCE_ROW), cells
/// SOURCE_CELL px on the long side, a sheet at most SOURCE_SHEET_H tall (more clips: the next sheet).
const SOURCE_ONE: usize = 12;
const SOURCE_ROW: usize = 6;
const SOURCE_CELL: f32 = 200.0;
const SOURCE_SHEET_H: u32 = 1600;

/// `look item=@clip` / `look sources` (bundle-11, 2026-12-09): ONE timestamped contact sheet of source footage
/// instead of hand-made ffmpeg/PIL grids. Each clip's frames are spread evenly over it (or `from`-`to`, media
/// seconds, for one clip), labelled with their media time; a photo is one cell. Several clips: one row each, in the
/// order given (the reply's `rows`), a new sheet past SOURCE_SHEET_H. Written to `<project>/Stills` (or `dir`).
pub(crate) fn source_sheet(s: &mut Session, items: &[ItemId], range: (Option<f64>, Option<f64>), dir: Option<&str>) -> Result<Value> {
    const CMD: &str = "look";
    let one = items.len() == 1;
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    // (row label, cells (rgba, w, h, media seconds))
    let mut rows: Vec<(String, Vec<(Vec<u8>, u32, u32, f64)>)> = Vec::new();
    for &id in items {
        let Some(it) = s.project.item(id) else { continue };
        let Some(m) = it.as_media() else { continue };
        let Some(v) = m.info.video.as_ref() else { continue };
        let still = matches!(m.info.kind, assembly_media::MediaKind::Still);
        let len = m.info.duration.seconds().max(0.0);
        let (a, b) = if one && !still { (range.0.unwrap_or(0.0).clamp(0.0, len), range.1.unwrap_or(len).clamp(0.0, len)) } else { (0.0, len) };
        let n = if still || b - a <= 0.0 {
            1
        } else if one {
            SOURCE_ONE
        } else {
            SOURCE_ROW
        };
        let cell = if one { CELL as f32 } else { SOURCE_CELL };
        let scale = (cell / v.width.max(v.height).max(1) as f32 * 2.0).min(1.0);
        let mut cells = Vec::new();
        for i in 0..n {
            let t = if n == 1 { a } else { a + (b - a) * (i as f64 + 0.5) / n as f64 };
            let Some(img) = assembly_render::render_item(&s.project, id, Tick::from_seconds_f64(t), scale, &provider) else { continue };
            if img.w > 0 && img.h > 0 {
                cells.push((img.to_rgba8(), img.w as u32, img.h as u32, t));
            }
        }
        if !cells.is_empty() {
            rows.push((format!("{} {:.1}-{:.1} s", it.name, a, b), cells));
        }
    }
    if rows.is_empty() {
        return Err(bad(CMD, "item: no footage with a picture to show (give @clip names, or `look sources` for every clip)"));
    }
    let dir = stills_dir(s, dir)?;
    let base = crate::keyboard::sanitize(if one { rows[0].0.split(' ').next().unwrap_or("source") } else { "sources" });
    if one {
        let (_, cells) = &rows[0];
        let aspect = cells[0].2 as f32 / cells[0].1.max(1) as f32;
        let (cols, cbox) = sheet_grid(cells.len(), 1, aspect, CELL);
        let (px, w, h) = contact_sheet(cells, cols, cbox);
        let path = dir.join(format!("{base}-sheet.png"));
        write_png(s, &path, px, w, h)?;
        return Ok(json!({"sheet": path, "size": format!("{w}x{h}"), "of": rows[0].0}));
    }
    // one row per clip: each cell in a SOURCE_CELL box (a tall clip keeps its own shape), rows stacked
    let mut sheets: Vec<Vec<(String, Vec<(Vec<u8>, u32, u32, f64)>)>> = vec![Vec::new()];
    let mut height = 0u32;
    for (label, cells) in rows {
        let small: Vec<(Vec<u8>, u32, u32, f64)> = cells
            .iter()
            .map(|(rgba, w, h, t)| {
                let (px, w, h) = downscale(rgba, *w, *h, SOURCE_CELL, SOURCE_CELL);
                (px, w, h, *t)
            })
            .collect();
        let rh = small.iter().map(|c| c.2).max().unwrap_or(1) + SHEET_GAP;
        if height + rh > SOURCE_SHEET_H && sheets.last().is_some_and(|x| !x.is_empty()) {
            sheets.push(Vec::new());
            height = 0;
        }
        height += rh;
        if let Some(last) = sheets.last_mut() {
            last.push((label, small));
        }
    }
    let mut out = Vec::new();
    let mut k = 1;
    for (si, sheet_rows) in sheets.iter().enumerate() {
        let w = sheet_rows.iter().map(|(_, c)| c.iter().map(|x| x.1 + SHEET_GAP).sum::<u32>()).max().unwrap_or(1).saturating_sub(SHEET_GAP).max(1);
        let h = sheet_rows.iter().map(|(_, c)| c.iter().map(|x| x.2).max().unwrap_or(1) + SHEET_GAP).sum::<u32>().saturating_sub(SHEET_GAP).max(1);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for p in px.chunks_exact_mut(4) {
            p[3] = 255;
        }
        let mut y0 = 0u32;
        let mut labels = Vec::new();
        for (label, cells) in sheet_rows {
            let mut x0 = 0u32;
            for (rgba, cw, ch, t) in cells {
                for y in 0..*ch {
                    let src = (y * cw * 4) as usize..((y + 1) * cw * 4) as usize;
                    let dst = (((y0 + y) * w + x0) * 4) as usize;
                    if let (Some(src), Some(dst)) = (rgba.get(src), px.get_mut(dst..dst + (cw * 4) as usize)) {
                        dst.copy_from_slice(src);
                    }
                }
                draw_label(&mut px, w, x0, y0, &format!("{t:.1}s"));
                x0 += cw + SHEET_GAP;
            }
            y0 += cells.iter().map(|x| x.2).max().unwrap_or(1) + SHEET_GAP;
            labels.push(format!("{k} {label}"));
            k += 1;
        }
        let name = if sheets.len() == 1 { format!("{base}-sheet.png") } else { format!("{base}-sheet-{}.png", si + 1) };
        let path = dir.join(name);
        write_png(s, &path, px, w, h)?;
        out.push(json!({"sheet": path, "size": format!("{w}x{h}"), "rows": labels}));
    }
    Ok(match <[Value; 1]>::try_from(out) {
        Ok([one]) => one,
        Err(all) => json!({"sheets": all}),
    })
}

/// `{media_type, data}`: the in-app Chat sends it to the AI as an image (assistant-view.js runCommand).
fn inline_png(rgba: Vec<u8>, w: u32, h: u32) -> Result<Value> {
    let png = assembly_export::encode_still(assembly_export::Format::PngSequence, rgba, w, h).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"media_type": "image/png", "data": assembly_project::gtemplate::base64_encode(&png)}))
}

// ------------------------------------------------------------------ qc.motion

/// The first clip of the active sequence that shows `item`.
fn clip_of(s: &Session, item: ItemId) -> Option<TrackItem> {
    s.active_sequence()?.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.item == item).cloned()
}

fn qc_motion(s: &mut Session, p: &Value) -> Result<Value> {
    let item = crate::podcast_graphics::target(s, p)?;
    let graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad("qc.motion", "missing graphic"))?;
    let mut work = crate::podcast_graphics::load(&graphic)?;
    work.footage = Arc::new(crate::podcast_composition::Footage::new(&work.project, &s.media, &*s.services)?);
    let cid = ec::project::ItemId(graphic.comp);
    let times: Option<Vec<ec::time::Tick>> = seconds_list(p, "times", "qc.motion")?.map(|v| v.into_iter().map(|t| ec::time::Tick(t.0)).collect());
    let clip = clip_of(s, item).filter(|c| c.speed > 0.0);
    // Comp time <-> sequence time through the clip (speed-aware).
    let to_comp = |c: &TrackItem, t: Tick| ec::time::Tick(c.source_in.0 + ((t.0 - c.start.0) as f64 * c.speed) as i64);
    let to_seq = |c: &TrackItem, t: ec::time::Tick| Tick(c.start.0 + ((t.0 - c.source_in.0) as f64 / c.speed) as i64);
    // Sequence markers are cues only when asked for: podcast markers are mostly chapters and notes.
    let mut cues = vec![];
    if let (Some(c), Some(q)) = (&clip, s.active_sequence()) {
        for m in picked_markers(q, p, "qc.motion")?.into_iter().filter(|m| m.start >= c.start && m.start < c.end()) {
            cues.push(ec::qc::Cue { name: if m.name.is_empty() { "marker".into() } else { m.name.clone() }, time: to_comp(c, m.start) });
        }
    }
    // The comp time the clip plays (a trimmed clip shows only part of it).
    let span = clip.as_ref().map(|c| (to_comp(c, c.start), to_comp(c, c.end())));
    let comp_size = work.project.comp(cid).map(|c| (c.width, c.height));
    let program = |t: ec::time::Tick, w: u32, h: u32| -> Option<Vec<u8>> {
        // ponytail: the clip's own Motion (scale/position) is ignored; a graphic fills its frame.
        let (c, seq_id) = (clip.as_ref()?, s.state.active_sequence?);
        let q = s.project.sequence(seq_id)?;
        // Outside the clip the program has no graphic in it: measure the comp alone instead.
        let at = to_seq(c, t);
        if at < c.start || at >= c.end() {
            return None;
        }
        if comp_size != Some((q.settings.width, q.settings.height)) {
            return None;
        }
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let opts = assembly_render::RenderOptions { scale: w as f32 / q.settings.width.max(1) as f32, captions: true, ..Default::default() };
        let img = assembly_render::render_sequence(&s.project, seq_id, at, opts, &provider);
        (img.w as u32 == w && img.h as u32 == h).then(|| img.over_black_rgba8())
    };
    let (cw, ch) = comp_size.map_or((1.0, 1.0), |(w, h)| (f64::from(w), f64::from(h)));
    let safe = ec::qc::safe_zone(p.get("safe").and_then(Value::as_str), cw, ch)
        .ok_or_else(|| bad("qc.motion", "safe: \"title\" (10% in from each edge) or \"short\" (9:16 app UI)"))?;
    let found = ec::qc::motion_findings(&work, cid, times.as_deref(), &cues, Some(&program), span, safe);
    let mut findings: Vec<String> = found.iter().map(ec::qc::Finding::line).collect();
    let mut frame_notes = vec![];
    // A full-frame graphic that reads as unfinished: mostly empty, or dim (nothing bright on screen).
    {
        let whole = (ec::time::Tick::ZERO, work.project.comp(cid).map_or(ec::time::Tick::ZERO, |c| c.duration));
        let at = times.clone().unwrap_or_else(|| {
            let (a, b) = span.unwrap_or(whole);
            ec::qc::layout_times(a, b)
        });
        let (pw, ph) = (192u32, ((192.0 * ch / cw).round() as u32).max(1));
        for t in at {
            let Some(rgba) = program(t, pw, ph) else { continue };
            if let Some(f) = frame_finish(&rgba, pw as usize) {
                findings.push(format!("Frame @{:.2}s: {f}", t.seconds()));
                frame_notes.push(f);
            }
        }
    }
    if crate::commands::compact_p("qc.motion", p)? {
        findings = ec::qc::compact(findings);
    }
    let mut out = json!({"findings": findings, "times": "composition seconds", "safe": safe.0});
    // qc.review's one-fix-per-graphic line reads the numbers behind each finding.
    if p.get("detail").and_then(Value::as_bool) == Some(true) {
        let mut d: Vec<Value> =
            found.iter().map(|f| json!({"who": f.who, "kind": f.kind, "msg": f.msg, "amount": f.amount, "sides": f.sides, "light": f.light_text})).collect();
        d.extend(frame_notes.iter().map(|f| json!({"who": "Frame", "kind": "frame", "msg": f, "amount": 0.0, "sides": "", "light": false})));
        out["detail"] = json!(d);
    }
    // `layout`: what is on screen as text, so a check (or a revision's "before") needs no look.
    if p.get("layout").and_then(Value::as_bool) == Some(true) {
        let whole = (ec::time::Tick::ZERO, work.project.comp(cid).map_or(ec::time::Tick::ZERO, |c| c.duration));
        let at = times.clone().unwrap_or_else(|| {
            let (a, b) = span.unwrap_or(whole);
            ec::qc::layout_times(a, b)
        });
        out["layout"] = json!(ec::qc::layout(&work, cid, &at));
    }
    if let Some(c) = clip {
        out["clip"] = json!(c.id.0);
        out["clipStart"] = json!(secs(c.start) - secs(c.source_in) / c.speed);
    }
    Ok(out)
}

/// A tall program frame (RGBA rows `w` wide) with black bands over (at least) its top and bottom sixteenth while its middle
/// has picture: footage letterboxed inside the vertical frame (filled by scale, but black in the picture itself).
/// How tall each of the dark bands `black_bands` found is (share of the frame height, the smaller of top and bottom).
fn band_share(rgba: &[u8], w: usize) -> f64 {
    let h = rgba.len() / 4 / w.max(1);
    let dark = |y: usize| {
        let row = &rgba[y * w * 4..(y + 1) * w * 4];
        let px = row.chunks_exact(4).map(|p| u32::from(p[0].max(p[1]).max(p[2])));
        let (sum, peak) = px.fold((0u32, 0u32), |(s, m), v| (s + v, m.max(v)));
        sum / w.max(1) as u32 <= 8 && peak < 40
    };
    let top = (0..h / 2).take_while(|y| dark(*y)).count();
    let bottom = (0..h / 2).take_while(|y| dark(h - 1 - *y)).count();
    top.min(bottom) as f64 / h.max(1) as f64
}

pub(crate) fn black_bands(rgba: &[u8], w: usize) -> bool {
    let h = rgba.len() / 4 / w.max(1);
    if h < 16 {
        return false;
    }
    let band = h / 16;
    let mean = |rows: std::ops::Range<usize>| {
        let px: Vec<u32> = rgba[rows.start * w * 4..rows.end * w * 4].chunks_exact(4).map(|p| u32::from(p[0].max(p[1]).max(p[2]))).collect();
        (px.iter().sum::<u32>() / px.len().max(1) as u32, px.iter().copied().max().unwrap_or(0))
    };
    let ((top, top_peak), (bottom, bottom_peak), (middle, _)) = (mean(0..band), mean(h - band..h), mean(h * 3 / 8..h * 5 / 8));
    top < 6 && bottom < 6 && top_peak < 40 && bottom_peak < 40 && middle > 20
}

/// A frame mostly empty or dim, from its pixels (sRGB RGBA, rows `w` wide): the share of pixels that differ from
/// the frame's background (its median), the height of its tallest element, and the brightness of its brightest
/// detail. None when it looks finished.
pub(crate) fn frame_finish(rgba: &[u8], w: usize) -> Option<String> {
    let mut l: Vec<f64> = rgba.chunks_exact(4).map(|p| (0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])) / 255.0).collect();
    if l.is_empty() || w == 0 {
        return None;
    }
    let (content, tallest) = {
        let mut sorted = l.clone();
        sorted.sort_by(f64::total_cmp);
        let bg = sorted[sorted.len() / 2];
        let differs = |v: &f64| (*v - bg).abs() > 0.08;
        // the longest run of rows with content in them: big text on a plain background covers few pixels but is tall
        let (mut run, mut tallest) = (0usize, 0usize);
        for row in l.chunks(w) {
            run = if row.iter().any(differs) { run + 1 } else { 0 };
            tallest = tallest.max(run);
        }
        (l.iter().filter(|v| differs(v)).count() as f64 / l.len() as f64, tallest as f64 / l.len().div_ceil(w) as f64)
    };
    l.sort_by(f64::total_cmp);
    let bright = l[(l.len() * 99 / 100).min(l.len() - 1)];
    if bright < 0.02 {
        return None; // a black frame: qc.sequence reports those
    }
    // (the advice below asks for an element 6% of the frame tall: one that size is not "mostly empty")
    if content < 0.05 && tallest < 0.06 {
        return Some(format!(
            "frame mostly empty ({:.0}% of it has content); make the main element bigger (text at least 6% of the frame height) or add a supporting visual",
            content * 100.0
        ));
    }
    if bright < 0.45 {
        return Some(format!(
            "frame is dim (its brightest detail is {:.0}% white); use full-opacity light text, or check no fade is half-way at this time",
            bright * 100.0
        ));
    }
    None
}

// ------------------------------------------------------------------ qc.sequence

fn range_of(p: &Value, q: &Sequence) -> Result<TimeRange> {
    let at = |k: &str| {
        p.get(k)
            .map(|v| v.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(Tick::from_seconds_f64).ok_or_else(|| bad("qc.sequence", format!("{k}: seconds"))))
    };
    let from = at("from").transpose()?.unwrap_or(Tick::ZERO);
    let to = at("to").transpose()?.unwrap_or(q.duration()).min(q.duration());
    if q.duration() <= Tick::ZERO {
        return Err(bad("qc.sequence", "the sequence is empty (nothing on its timeline), so there is nothing to check; add clips first"));
    }
    if to <= from {
        return Err(bad("qc.sequence", "the range is empty: from must be before to, inside the sequence"));
    }
    Ok(TimeRange::from_bounds(from, to))
}

/// `[a, b)` intervals of `r` that no interval of `cover` reaches.
fn uncovered(r: TimeRange, mut cover: Vec<(Tick, Tick)>) -> Vec<(Tick, Tick)> {
    cover.sort();
    let mut out = vec![];
    let mut at = r.start;
    for (a, b) in cover {
        if a > at {
            out.push((at, a.min(r.end())));
        }
        at = at.max(b);
        if at >= r.end() {
            break;
        }
    }
    if at < r.end() {
        out.push((at, r.end()));
    }
    out.retain(|(a, b)| b > a);
    out
}

/// Runs of `flags` (one per window of `step` starting at `start`) as time ranges.
fn runs(flags: &[bool], start: Tick, step: Tick) -> Vec<(Tick, Tick)> {
    let mut out = vec![];
    let mut i = 0;
    while i < flags.len() {
        if flags.get(i).copied().unwrap_or(false) {
            let j = flags[i..].iter().position(|f| !f).map_or(flags.len(), |n| i + n);
            out.push((Tick(start.0 + i as i64 * step.0), Tick(start.0 + j as i64 * step.0)));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn short(text: &str) -> String {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 24 { format!("{}...", t.chars().take(24).collect::<String>()) } else { t }
}

/// The topmost shown clip at `t` when it plays movie footage (not a still, graphic, generator or a
/// frame hold): `(track number, clip name)`.
fn movie_on_top(s: &Session, q: &Sequence, t: Tick) -> Option<(usize, String)> {
    let (ti, c) = q
        .video_tracks
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, tr)| tr.enabled)
        .find_map(|(i, tr)| tr.items.iter().find(|c| c.enabled && c.start <= t && t < c.end()).map(|c| (i, c)))?;
    let movie = matches!(
        s.project.item(c.item).map(|i| &i.kind),
        Some(assembly_project::ItemKind::Media(m)) if matches!(m.info.kind, assembly_media::MediaKind::Movie | assembly_media::MediaKind::ImageSequence)
    );
    (movie && c.frame_hold.is_none() && c.speed != 0.0).then(|| (ti + 1, c.name.clone()))
}

/// Whether the topmost shown clip at `t` is a motion graphic (an end card or title over the last shot): bars measured
/// in the program frame are then the graphic's own flat background, not letterboxed footage.
fn graphic_on_top(s: &Session, q: &Sequence, t: Tick) -> bool {
    q.video_tracks.iter().rev().filter(|tr| tr.enabled).find_map(|tr| tr.items.iter().find(|c| c.enabled && c.start <= t && t < c.end())).is_some_and(|c| {
        s.project.podcast_graphics.contains_key(&c.item) || matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Graphic { .. }))
    })
}

/// Whether moving footage (a video file, an image sequence, a nested sequence) is on screen at `t`: only footage can be
/// letterboxed inside its own picture. A graphic, still or generator on a plain background has flat edges by design.
fn footage_at(s: &Session, q: &Sequence, t: Tick) -> bool {
    let moving = |id: ItemId| match s.project.item(id).map(|i| &i.kind) {
        Some(assembly_project::ItemKind::Media(m)) => matches!(m.info.kind, assembly_media::MediaKind::Movie | assembly_media::MediaKind::ImageSequence),
        Some(assembly_project::ItemKind::Sequence(_)) => true,
        _ => false,
    };
    q.video_tracks.iter().filter(|tr| tr.enabled).flat_map(|tr| &tr.items).filter(|c| c.enabled && c.start <= t && t < c.end()).any(|c| {
        match s.project.item(c.item).map(|i| &i.kind) {
            Some(assembly_project::ItemKind::Subclip { parent, .. }) => moving(*parent),
            _ => moving(c.item),
        }
    })
}

/// `loudness`: a preset name, a target in LUFS (+-1 LU), or false. Off unless asked, so default replies stay short.
fn loudness_target(p: &Value) -> Result<Option<(String, f64, f64)>> {
    let err = || bad("qc.sequence", "loudness: online|youtube|podcast|broadcast, a target in LUFS (-40 to -5), or false");
    match p.get("loudness") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(None),
        Some(Value::String(n)) => LOUDNESS.iter().find(|l| l.0 == n.as_str()).map(|l| Some((l.0.to_string(), l.1, l.2))).ok_or_else(err),
        Some(v) => v.as_f64().filter(|x| (-40.0..=-5.0).contains(x)).map(|x| Some(("your".into(), x, 1.0))).ok_or_else(err),
    }
}

/// Lowercase letters and digits only, so "Hello," matches the spoken "hello".
fn norm(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Transcript words heard on the timeline: `(start, end, text)` in sequence time, from every shown,
/// forward-playing transcribed audio clip. A word counts when its middle is on the clip (the rule the
/// captions are made by), clamped to the clip: a clip opening a hair after a word's start still hears it.
pub(crate) fn timeline_words(s: &Session, q: &Sequence) -> Vec<(Tick, Tick, String)> {
    let mut out = vec![];
    for c in q.audio_tracks.iter().filter(|t| !t.muted).flat_map(|t| &t.items) {
        let Some(tr) = s.project.transcripts.get(&c.item).filter(|_| c.enabled && !c.reverse && c.speed > 0.0) else { continue };
        let to_tl = |m: Tick| Tick(c.start.0 + ((m.0 - c.source_in.0) as f64 / c.speed) as i64);
        let src_out = Tick(c.source_in.0 + (c.duration.0 as f64 * c.speed) as i64);
        let heard = |w: &&assembly_project::transcript::Word| {
            let mid = Tick(w.start.0 + (w.end.0.max(w.start.0) - w.start.0) / 2);
            mid >= c.source_in && mid < src_out
        };
        out.extend(tr.words.iter().filter(heard).map(|w| (to_tl(w.start.max(c.source_in)), to_tl(w.end.min(src_out)), w.text.clone())));
    }
    out
}

/// Where a social app's own bars cover a tall frame for captions: the top bar, the caption/handle lines at the
/// bottom and the frame edges. The platforms' full safe boxes (`qc.captions {platform}`) also keep the button rail
/// and the bottom third clear; held to those, a readable caption only fits by shrinking, so the always-on check
/// uses the hard zone (the same edges `sequence.makeShort` checks), top and bottom only: sideways the caption layout
/// wraps inside 90 % of the width by itself.
pub(crate) const APP_UI: assembly_project::safe_zone::SafeInsets = assembly_project::safe_zone::SafeInsets { left: 0.03, top: 0.10, right: 0.03, bottom: 0.15 };
/// Social captions read at about 6 % of the frame height; under 4.5 % they read small on a phone.
const MIN_TALL_CAPTION: f32 = 0.045;
/// Captions averaging fewer words than this read as fragments.
const MIN_CAPTION_WORDS: f64 = 2.5;

/// `qc.sequence {times}`: what is on screen at each time as one line of text, top layer first, so
/// an edit can be checked without looking: each shown clip with its source time, box in frame
/// pixels `[x,y wxh]`, bars when it does not fill the frame, opacity and effects; graphics; each
/// caption with its box (and the platform UI it runs into on a tall frame); a black program frame.
fn frame_lines(s: &Session, q: &Sequence, seq_id: ItemId, times: &[Tick], extra: &mut FrameExtra) -> Vec<String> {
    let (fw, fh) = (q.settings.width.max(1), q.settings.height.max(1));
    let (w, h) = (f64::from(fw), f64::from(fh));
    let tall = (w / h) < 0.8;
    // Captions on a tall frame stay clear of the app's bars (the always-on check's zone); elsewhere subtitles sit
    // inside action safe (5%).
    let safe = if tall { APP_UI } else { assembly_project::safe_zone::SafeInsets { left: 0.05, top: 0.05, right: 0.05, bottom: 0.05 } };
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let opts = assembly_render::RenderOptions { scale: BLACK_WIDTH / w as f32, captions: true, ..Default::default() };
    let mut out = vec![];
    for &t in times {
        let mut parts: Vec<String> = vec![];
        // Letterboxing: some picture has bars and nothing fills the frame.
        let (mut filled, mut barred, mut layers) = (false, None::<(String, f64)>, 0usize);
        for (ti, tr) in q.video_tracks.iter().enumerate().rev().filter(|(_, tr)| tr.enabled) {
            let Some(c) = tr.items.iter().find(|c| c.enabled && c.start <= t && t < c.end()) else { continue };
            let mt = c.effect_time_at(t);
            let mut line = format!("V{} \"{}\"", ti + 1, c.name);
            if s.project.podcast_graphics.contains_key(&c.item) {
                line.push_str(&format!(" motion graphic (qc.motion {{item: {}, layout: true}} lists its layers)", c.item.0));
            } else if let Some(src) = assembly_render::layer_size(&s.project, q, c.item) {
                let moving = matches!(
                    s.project.item(c.item).map(|i| &i.kind),
                    Some(assembly_project::ItemKind::Media(m)) if matches!(m.info.kind, assembly_media::MediaKind::Movie | assembly_media::MediaKind::ImageSequence)
                );
                if moving {
                    line.push_str(&format!(" src {:.2}s", secs(c.source_time_at(t))));
                }
                let m = assembly_render::motion_matrix(q, c, src, mt);
                let (sx, sy) = (f64::from(src.0), f64::from(src.1));
                let pts = [(0.0, 0.0), (sx, 0.0), (0.0, sy), (sx, sy)].map(|(x, y)| m.apply(assembly_geom::Vec2::new(x, y)));
                let mut x0 = pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
                let mut x1 = pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
                let mut y0 = pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
                let mut y1 = pts.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
                // A Crop effect (not zooming back to the full box) shows only part of the picture: the box is what shows,
                // so a side-by-side reads as its two halves.
                if let Some(e) = c.effect("crop").filter(|e| e.enabled && !e.param("zoom").and_then(|p| p.value_at(mt).as_bool()).unwrap_or(false)) {
                    let (bw, bh) = (x1 - x0, y1 - y0);
                    let k = |id: &str| e.f64_at(id, mt).clamp(0.0, 100.0) / 100.0;
                    (x0, x1, y0, y1) = (x0 + bw * k("left"), x1 - bw * k("right"), y0 + bh * k("top"), y1 - bh * k("bottom"));
                    x1 = x1.max(x0);
                    y1 = y1.max(y0);
                }
                layers += 1;
                let (cx, cy) = (x0 <= 0.5 && x1 >= w - 0.5, y0 <= 0.5 && y1 >= h - 0.5);
                line.push_str(&format!(" [{:.0},{:.0} {:.0}x{:.0}]", x0, y0, x1 - x0, y1 - y0));
                if cx && cy {
                    filled = true;
                } else if cx != cy && barred.is_none() {
                    barred = Some((format!("V{} \"{}\"", ti + 1, c.name), (w / (x1 - x0).max(1.0)).max(h / (y1 - y0).max(1.0))));
                }
                line.push_str(match (cx, cy) {
                    (true, true) => " fills frame",
                    (true, false) => " bars top/bottom",
                    // one side of a side-by-side
                    (false, true) if x0 <= 0.5 && x1 <= w / 2.0 + 1.0 => " left half",
                    (false, true) if x1 >= w - 0.5 && x0 >= w / 2.0 - 1.0 => " right half",
                    (false, true) => " bars left/right",
                    (false, false) => " smaller than frame",
                });
                // Cropped away: how much of the source is outside the frame.
                let shown = (x1.min(w) - x0.max(0.0)).max(0.0) * (y1.min(h) - y0.max(0.0)).max(0.0);
                let area = (x1 - x0) * (y1 - y0);
                if area > 0.0 && shown / area < 0.97 {
                    line.push_str(&format!(" ({:.0}% of the source off frame)", 100.0 - 100.0 * shown / area));
                }
            }
            if let Some(o) = c.effect("opacity").filter(|e| e.enabled).map(|e| e.f64_at("opacity", mt)).filter(|o| *o < 99.5) {
                line.push_str(&format!(" opacity {o:.0}%"));
            }
            let fx: Vec<&str> = c
                .effects
                .iter()
                .filter(|e| e.enabled && e.def().is_some_and(|d| !d.intrinsic))
                .map(|e| e.def().map_or(e.effect.as_str(), |d| d.name))
                .collect();
            if !fx.is_empty() {
                line.push_str(&format!(" fx {}", fx.join(", ")));
            }
            parts.push(line);
        }
        if parts.is_empty() {
            parts.push("no video".into());
        }
        // Two or more pictures side by side (or stacked) is a layout, not letterboxing; a scale of 1.00x is no fix.
        let barred = barred.filter(|(_, k)| layers < 2 && *k >= 1.01);
        let geometric = barred.is_some() && !filled;
        if let Some((who, k)) = barred.filter(|_| !filled) {
            let shape = if tall { "a 9:16 frame" } else { "the frame" };
            extra.issues.push((
                t,
                format!("{who} @{:.2}s: letterboxed: bars on {shape}, nothing fills it; scale it up {k:.2}x (effects.setParam Motion Scale) or place it with fit: \"fill\"", secs(t)),
            ));
        }
        for (i, tr) in q.caption_tracks.iter().enumerate().filter(|(_, tr)| tr.enabled) {
            for c in tr.captions.iter().filter(|c| c.start <= t && t < c.start + c.duration) {
                let mut line = format!("C{} \"{}\"", i + 1, short(&c.text.replace("<b>", "").replace("</b>", "")));
                if let Some([x0, y0, x1, y1]) = crate::qc_captions::caption_box(c, &tr.style, fw, fh) {
                    line.push_str(&format!(" [{x0:.0},{y0:.0} {:.0}x{:.0}]", x1 - x0, y1 - y0));
                    let edges: Vec<&str> = crate::qc_captions::placement(c, [x0, y0, x1, y1], fw, fh, safe)
                        .iter()
                        .filter_map(|f| f.edge)
                        .filter(|e| !tall || matches!(*e, "top" | "bottom"))
                        .collect();
                    if tall && !edges.is_empty() {
                        line.push_str(&format!(" in the app UI zone ({})", edges.join(", ")));
                    } else if !edges.is_empty() {
                        line.push_str(&format!(" outside action safe ({})", edges.join(", ")));
                    }
                }
                parts.push(line);
            }
        }
        let img = assembly_render::render_sequence(&s.project, seq_id, t, opts, &provider);
        let rgba = img.over_black_rgba8();
        let px = rgba.chunks_exact(4).map(|p| u32::from(p[0].max(p[1]).max(p[2])));
        let (sum, peak, count) = px.fold((0u32, 0u32, 0u32), |(s, m, c), v| (s + v, m.max(v), c + 1));
        if count > 0 && sum / count < 4 && peak < 16 {
            parts.push("program frame is black".into());
        }
        // Where the speaker's face sits (tall frames; qc.sequence reports the problems with their fix).
        if tall && let Some((f, _)) = framing_at(s, q, seq_id, t, &provider) {
            parts.push(framing_words(f));
        }
        extra.prints.push(fingerprint(&rgba, img.w as u32, img.h as u32));
        // Bars inside the picture itself (a letterboxed source, a recording with a frame around it):
        // the geometry says "fills frame" but the viewer sees bars.
        if !(geometric || count > 0 && sum / count < 4 && peak < 16)
            && footage_at(s, q, t)
            && !graphic_on_top(s, q, t)
            && let Some((side, share)) = picture_bars(&rgba, img.w as usize, img.h as usize)
        {
            let k = 1.0 / (1.0 - 2.0 * share).max(0.2);
            let mut line = format!(
                "Program @{:.2}s: the picture has bars inside it ({side} ~{:.0}% each: the footage itself is letterboxed); scale the clip up {k:.2}x or crop/reframe on the subject",
                secs(t),
                100.0 * share
            );
            let nested = |c: &TrackItem| matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Sequence(_)));
            if let Some(c) = footage_on_top(s, q, t).filter(|c| !nested(c)) {
                let now = c.effect("motion").and_then(|e| e.param("scale")).map_or(100.0, |p| p.f64_at(c.effect_time_at(t)));
                let to = (now * k * 10.0).ceil() / 10.0;
                let id = format!("zoom-{}", c.id.0);
                if !extra.fixes.iter().any(|x| x.id == id) {
                    let what = format!("clip {} scaled {now:.0}% -> {to:.1}% (the footage's own bars off frame)", c.id.0);
                    extra.fixes.push(Fix::one(
                        id.clone(),
                        what,
                        "effects.setParam",
                        json!({"clip": c.id.0, "effect": "motion", "param": "scale", "value": to}),
                    ));
                }
                line = tag(&id, line);
            }
            extra.issues.push((t, line));
        }
        out.push(format!("@{:.2}s: {}", secs(t), parts.join("; ")));
    }
    out
}

/// Where the speaker's face sits in a tall frame, measured (shares of the frame width: 0 left edge, 1 right edge).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Framing {
    /// The biggest face is well inside the frame.
    Centered(f32),
    /// Inside, but its centre is close to the left or right edge.
    NearEdge(f32),
    /// Touching the edge: at most a sliver of the face is off frame (viewers don't notice; optional polish).
    Edge(f32),
    /// The biggest face runs past the left or right edge.
    CutOff(f32),
    /// No face in the frame, but the source has one outside the crop (centre may be < 0 or > 1).
    Outside(f32),
}

/// The framing verdict from the faces found in the program frame (`shown`, shares `[x, y, w, h]`) and, when none
/// is shown, the source's faces mapped into frame shares (`source`). None: no face anywhere (B-roll, a product shot).
pub(crate) fn framing(shown: &[[f32; 4]], source: &[[f32; 4]]) -> Option<Framing> {
    let big = |v: &[[f32; 4]]| v.iter().filter(|f| f[3] >= MIN_FACE_H).copied().max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])));
    let cx = |f: [f32; 4]| f[0] + f[2] / 2.0;
    if let Some(main) = big(shown) {
        let inside: Vec<[f32; 4]> = shown.iter().filter(|f| f[3] >= MIN_FACE_H && f[0] >= 0.01 && f[0] + f[2] <= 0.99).copied().collect();
        let best = big(&inside);
        // the main face is cut off unless a face at least half its size is fully in frame
        // how much of the main face is off frame (the finder clamps a box's left edge to 0: unknown there, so counted)
        let off = if main[0] <= 0.0 { 1.0 } else { (main[0] + main[2] - 1.0).max(0.0) / main[2].max(1e-3) };
        return Some(match best.filter(|b| b[2] * b[3] * 2.0 >= main[2] * main[3]) {
            None if off < FACE_SLIVER => Framing::Edge(cx(main)),
            None => Framing::CutOff(cx(main)),
            Some(b) if (cx(b) - 0.5).abs() > FACE_EDGE => Framing::NearEdge(cx(b)),
            Some(b) => Framing::Centered(cx(b)),
        });
    }
    big(source).map(cx).filter(|x| !(0.0..=1.0).contains(x)).map(Framing::Outside)
}

/// The top clip at `t` when footage is on screen there (a movie, an image sequence or a nested sequence) and no
/// graphic covers it.
fn footage_on_top(s: &Session, q: &Sequence, t: Tick) -> Option<TrackItem> {
    if !footage_at(s, q, t) || graphic_on_top(s, q, t) {
        return None;
    }
    q.video_tracks.iter().rev().filter(|tr| tr.enabled).find_map(|tr| tr.items.iter().find(|c| c.enabled && c.start <= t && t < c.end())).cloned()
}

/// Framing at `t` on a tall frame: the verdict, and for a problem one fix line (move the picture sideways so the face
/// is centred, never so far that bars show). None without a face finder, without footage on top, or without a face.
fn framing_at(
    s: &Session,
    q: &Sequence,
    seq_id: ItemId,
    t: Tick,
    provider: &dyn assembly_render::SourceProvider,
) -> Option<(Framing, Option<(String, Option<Fix>)>)> {
    if !assembly_media::faces::has_face_finder() {
        return None;
    }
    let c = footage_on_top(s, q, t)?;
    let (w, h) = (f64::from(q.settings.width.max(1)), f64::from(q.settings.height.max(1)));
    let opts = assembly_render::RenderOptions { scale: (FACE_RENDER_W / w as f32).min(1.0), captions: false, ..Default::default() };
    let img = assembly_render::render_sequence(&s.project, seq_id, t, opts, provider);
    let rgba = img.over_black_rgba8();
    let shown = assembly_media::faces::find_faces(&rgba, img.w as u32, img.h as u32)?;
    // the clip's picture box in frame pixels (Motion), to map source faces and to keep bars out of the fix
    let mt = c.effect_time_at(t);
    let src = assembly_render::layer_size(&s.project, q, c.item)?;
    let m = assembly_render::motion_matrix(q, &c, src, mt);
    let (sx, sy) = (f64::from(src.0), f64::from(src.1));
    let pts = [(0.0, 0.0), (sx, 0.0), (0.0, sy), (sx, sy)].map(|(x, y)| m.apply(assembly_geom::Vec2::new(x, y)));
    let (x0, x1) = (pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min), pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max));
    let reframed = c.effects.iter().any(|e| e.enabled && e.effect == "reframe");
    let nested = matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Sequence(_)));
    let mut source = vec![];
    if shown.is_empty() && !reframed && movie_on_top(s, q, t).is_some() {
        let media = s.media.source_for(&s.project, c.item, &*s.services)?;
        let scale = (FACE_RENDER_W as f64 * 2.0 / sx.max(1.0)).min(1.0) as f32;
        if let Ok(f) = media.video_frame(assembly_media::FrameRequest { time: c.source_time_at(t), scale })
            && f.width > 0
            && f.height > 0
        {
            for b in assembly_media::faces::find_faces(&f.to_rgba8(), f.width, f.height).unwrap_or_default() {
                let a = m.apply(assembly_geom::Vec2::new(f64::from(b[0]) * sx, f64::from(b[1]) * sy));
                let z = m.apply(assembly_geom::Vec2::new(f64::from(b[0] + b[2]) * sx, f64::from(b[1] + b[3]) * sy));
                source.push([(a.x / w) as f32, (a.y / h) as f32, ((z.x - a.x) / w) as f32, ((z.y - a.y) / h) as f32]);
            }
        }
    }
    let verdict = framing(&shown, &source)?;
    let fix = match verdict {
        Framing::Centered(_) => None,
        Framing::NearEdge(x) | Framing::Edge(x) | Framing::CutOff(x) | Framing::Outside(x) => {
            // moving the picture right by dx moves the face right; the picture must still cover the frame
            let want = (0.5 - f64::from(x)) * w;
            let dx = want.clamp((w - x1).min(0.0), (-x0).max(0.0));
            let pos = c.effect("motion").and_then(|e| e.param("position")).map_or(assembly_geom::Vec2::new(w / 2.0, h / 2.0), |p| p.vec2_at(mt));
            let id = format!("face-{}", c.id.0);
            Some(if nested {
                (format!("it is framed inside the nested sequence \"{}\": {NESTED_FIX}", short(&c.name)), None)
            } else if reframed {
                (format!("Reframe misses the face here: remove it from clip {} and frame it by hand (effects.setParam motion position)", c.id.0), None)
            } else if dx.abs() < 8.0 {
                (format!("the picture is already at its edge: zoom in on the face (subject.zoom {{clip: {}}}) or cut to another shot", c.id.0), None)
            } else {
                let value = [(pos.x + dx).round(), pos.y.round()];
                let what = format!("moved clip {} {dx:+.0} px (face centred)", c.id.0);
                let params = json!({"clip": c.id.0, "effect": "motion", "param": "position", "value": value});
                (format!("move the picture {dx:+.0} px"), Some(Fix::one(id, what, "effects.setParam", params)))
            })
        }
    };
    Some((verdict, fix))
}

/// The framing verdict in words (for `frames` lines and findings).
fn framing_words(f: Framing) -> String {
    match f {
        Framing::Centered(x) => format!("face at {:.0}% across", 100.0 * x),
        Framing::NearEdge(x) => format!("face near the {} edge ({:.0}% across)", if x < 0.5 { "left" } else { "right" }, 100.0 * x),
        Framing::CutOff(x) => format!("face cut off at the {} edge", if x < 0.5 { "left" } else { "right" }),
        Framing::Edge(x) => format!("face touching the {} edge", if x < 0.5 { "left" } else { "right" }),
        Framing::Outside(x) => format!("speaker out of frame (the source's face is {} of the crop)", if x < 0.5 { "left" } else { "right" }),
    }
}

/// A finding's concrete fix, made by `qc.fix`: an id (stable while the problem stays: the clip, track or caption it
/// is about), what it does in words for the reply, and the commands it runs on the checked sequence.
#[derive(Clone, Debug)]
pub(crate) struct Fix {
    pub id: String,
    pub what: String,
    pub steps: Vec<(&'static str, Value)>,
    /// polish, not a problem: made only when named
    pub optional: bool,
}

impl Fix {
    fn one(id: String, what: String, cmd: &'static str, params: Value) -> Fix {
        Fix { id, what, steps: vec![(cmd, params)], optional: false }
    }
}

/// What `frame_lines` also measures for qc.review: frame findings (letterboxing) and a tiny luma
/// fingerprint per time (to tell whether a revision changed anything on screen).
#[derive(Default)]
pub(crate) struct FrameExtra {
    pub issues: Vec<(Tick, String)>,
    pub prints: Vec<Vec<u8>>,
    pub fixes: Vec<Fix>,
}

/// Flat bands at both edges of a program frame (`"top/bottom"` or `"left/right"`, share of the frame
/// each side): rows (columns) whose luma varies by 10 levels or less, alike on both sides, 6%+ each.
pub(crate) fn picture_bars(rgba: &[u8], w: usize, h: usize) -> Option<(&'static str, f64)> {
    if w < 8 || h < 8 || rgba.len() < w * h * 4 {
        return None;
    }
    let luma = |x: usize, y: usize| {
        let p = &rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
        (u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10
    };
    let flat = |pts: &mut dyn Iterator<Item = u32>| {
        let (mut lo, mut hi, mut sum, mut n) = (u32::MAX, 0, 0, 0);
        for v in pts {
            (lo, hi, sum, n) = (lo.min(v), hi.max(v), sum + v, n + 1);
        }
        (hi.saturating_sub(lo) <= 10).then(|| sum / n.max(1))
    };
    let band = |len: usize, line: &dyn Fn(usize) -> Option<u32>, rev: bool| {
        let mut n = 0;
        let mut mean = 0;
        while n < len / 2 {
            let i = if rev { len - 1 - n } else { n };
            match line(i) {
                Some(m) => mean = m,
                None => break,
            }
            n += 1;
        }
        (n, mean)
    };
    let row = |y: usize| flat(&mut (0..w).map(|x| luma(x, y)));
    let col = |x: usize| flat(&mut (0..h).map(|y| luma(x, y)));
    for (side, len, line) in [("top/bottom", h, &row as &dyn Fn(usize) -> Option<u32>), ("left/right", w, &col)] {
        let (a, ma) = band(len, line, false);
        let (b, mb) = band(len, line, true);
        let share = a.min(b) as f64 / len as f64;
        if share >= 0.06 && a < len / 2 && ma.abs_diff(mb) <= 12 {
            return Some((side, share));
        }
    }
    None
}

/// Black: a mean level under 4 and no pixel at 16 or over (0-255). Also `media.quality`'s rule for source footage.
pub(crate) fn is_black(mean: f32, peak: u8) -> bool {
    mean < 4.0 && peak < 16
}

/// The same picture: every byte within [`FROZEN_DIFF`]. Also `media.quality`'s frozen rule.
pub(crate) fn same_picture(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= FROZEN_DIFF)
}

/// A 24-px-wide luma thumbnail of a program frame.
fn fingerprint(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (small, _, _) = downscale(rgba, w, h, 24.0, 24.0 * h as f32 / w.max(1) as f32);
    small.chunks_exact(4).map(|p| ((u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10) as u8).collect()
}

fn qc_sequence(s: &mut Session, p: &Value) -> Result<Value> {
    sequence_checks(s, p).map(|(v, _)| v)
}

/// `[id] line`: a finding `qc.fix` can fix names its fix id first.
fn tag(id: &str, line: String) -> String {
    format!("[{id}] {line}")
}

/// The qc.sequence checks: the reply (`findings` = must-fix lines, `optional` = how many polish lines, or the lines
/// with `all`), and every concrete fix found (must-fix and optional), for `qc.fix`.
pub(crate) fn sequence_checks(s: &mut Session, p: &Value) -> Result<(Value, Vec<Fix>)> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?;
    let r = range_of(p, q)?;
    let mut fixes: Vec<Fix> = vec![];
    // optional polish: not a problem a viewer sees (a face touching the edge, a one-word caption gap, a hint)
    let mut opt: Vec<(Tick, String)> = vec![];
    let target = loudness_target(p)?;
    let fd = q.settings.frame_rate.frame_duration();
    let times = seconds_list(p, "times", "qc.sequence")?;
    let num = |k: &str, def: f64, lo: f64, hi: f64| match p.get(k) {
        None | Some(Value::Null) => Ok(def),
        Some(v) => v.as_f64().filter(|x| (lo..=hi).contains(x)).ok_or_else(|| bad("qc.sequence", format!("{k}: a number {lo}-{hi}"))),
    };
    let silent_for = num("silenceSeconds", SILENT_FOR, 0.2, 600.0)?;
    let short_frames = num("shortClipFrames", SHORT_CLIP_FRAMES, 0.0, 120.0)? as i64;
    let mut f: Vec<(Tick, String)> = vec![];
    let in_r = |a: Tick, b: Tick| b > r.start && a < r.end();

    // Offline media first: its slate is not a frozen shot or a silent stretch, and the fix is a relink.
    let offline: std::collections::HashMap<ItemId, crate::relink::Missing> =
        crate::relink::scan(&s.project, &*s.services).into_iter().filter(|m| m.status != "proxyMissing").map(|m| (ItemId(m.item), m)).collect();
    let mut told = std::collections::HashSet::new();
    for (prefix, tracks) in [("V", &q.video_tracks), ("A", &q.audio_tracks)] {
        for (ti, t) in tracks.iter().enumerate() {
            for c in t.items.iter().filter(|c| in_r(c.start, c.end())) {
                if let Some(m) = offline.get(&c.item).filter(|_| told.insert(c.item)) {
                    f.push((
                        r.start,
                        format!(
                            "{prefix}{} \"{}\" @{:.2}s: media offline ({}, {}): it renders as the offline slate; relink it with media.relink {{\"item\":{},\"path\":\"/new/path\"}} or find it with media.findMissing",
                            ti + 1,
                            c.name,
                            secs(c.start),
                            m.path,
                            m.status,
                            m.item
                        ),
                    ));
                }
            }
        }
    }
    // Video in a format with no decoder here shows the "unsupported format" slate: say so (not "frozen picture").
    let mut unsupported = std::collections::HashSet::new();
    for (ti, t) in q.video_tracks.iter().enumerate() {
        for c in t.items.iter().filter(|c| in_r(c.start, c.end()) && !offline.contains_key(&c.item)) {
            let _ = s.media.source_for(&s.project, c.item, &*s.services); // opening it records an unsupported format
            let Some(o) = s.media.offline_status(c.item).filter(|o| o.reason == assembly_render::offline::OfflineReason::Unsupported) else { continue };
            if unsupported.insert(c.item) {
                f.push((
                    r.start,
                    format!(
                        "V{} \"{}\" @{:.2}s: video format not supported ({}; {}): it shows the unsupported-format slate; convert the file (for example to H.264 or ProRes) and relink it with media.relink",
                        ti + 1,
                        c.name,
                        secs(c.start),
                        o.path,
                        o.error
                    ),
                ));
            }
        }
    }
    // Whether the clip on top at `t` (video) or any clip over `[a, b)` (audio) is offline media.
    let offline_on_top = |t: Tick| {
        q.video_tracks
            .iter()
            .rev()
            .filter(|tr| tr.enabled)
            .find_map(|tr| tr.items.iter().find(|c| c.enabled && c.start <= t && t < c.end()))
            .is_some_and(|c| offline.contains_key(&c.item) || unsupported.contains(&c.item))
    };
    let offline_audio =
        |a: Tick, b: Tick| q.audio_tracks.iter().flat_map(|tr| &tr.items).any(|c| c.enabled && c.start < b && a < c.end() && offline.contains_key(&c.item));

    // Flash frames / very short shots on a video track (a jump cut nobody can read).
    for (ti, t) in q.video_tracks.iter().enumerate().filter(|(_, t)| t.enabled) {
        for c in t.items.iter().filter(|c| c.enabled && in_r(c.start, c.end())) {
            let frames = c.duration.0 / fd.0.max(1);
            if frames < short_frames && !s.project.podcast_graphics.contains_key(&c.item) {
                f.push((
                    c.start,
                    format!(
                        "V{} \"{}\" @{:.2}s: only {frames} frames on screen (a flash frame or a jump cut too short to read); remove it (edit.rippleDelete) or lengthen it (timeline.trim)",
                        ti + 1,
                        c.name,
                        secs(c.start)
                    ),
                ));
            }
        }
    }

    // Overlapping clips on one track.
    for (tracks, prefix) in [(&q.video_tracks, "V"), (&q.audio_tracks, "A")] {
        for (ti, t) in tracks.iter().enumerate() {
            let mut items: Vec<&TrackItem> = t.items.iter().collect();
            items.sort_by_key(|c| c.start);
            for w in items.windows(2) {
                let [a, b] = w else { continue };
                if b.start < a.end() && in_r(b.start, a.end()) {
                    f.push((
                        b.start,
                        format!(
                            "{prefix}{} \"{}\" @{:.2}s: overlaps \"{}\" by {:.2}s on the same track; trim one or move it to another track",
                            ti + 1,
                            b.name,
                            secs(b.start),
                            a.name,
                            secs(a.end() - b.start)
                        ),
                    ));
                }
            }
        }
    }

    // Gaps: nothing on any shown video track.
    let video: Vec<(Tick, Tick)> =
        q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).filter(|c| c.enabled).map(|c| (c.start, c.end())).collect();
    let gaps = if video.is_empty() { vec![] } else { uncovered(r, video) };
    let is_nest = |c: &TrackItem| matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Sequence(_)));
    let synthetic = |c: &TrackItem| matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Media(m)) if m.info.kind == assembly_media::MediaKind::Synthetic);
    // a review timeline: only nested pieces (and black filler) on it
    let clips: Vec<&TrackItem> = q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).filter(|c| c.enabled).collect();
    let review = clips.iter().filter(|c| is_nest(c)).count() >= 2 && clips.iter().all(|c| is_nest(c) || synthetic(c));
    let nest_at = |t: Tick, end: bool| {
        q.video_tracks.iter().flat_map(|tr| &tr.items).any(|c| {
            (if end { c.end() == t } else { c.start == t }) && matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Sequence(_)))
        })
    };
    for (a, b) in gaps.iter().filter(|(a, b)| *b - *a >= fd) {
        let line = format!("Timeline @{:.2}s: {:.2}s gap with no video (until {:.2}s); close it (ripple delete) or fill it", secs(*a), secs(*b - *a), secs(*b));
        // the space between pieces on a review timeline (shorts at 0, 60, 120 s, padded to its length) is laid out on purpose
        if review || nest_at(*a, true) && nest_at(*b, false) { opt.push((*a, line)) } else { f.push((*a, line)) }
    }

    // Black and frozen program frames (outside the gaps already reported).
    // (letterbox bands: reported unless a clip's own "black bars" line, with its fix, says it already)
    let mut band_runs: Vec<(Tick, Tick)> = vec![];
    let mut band_clips: Vec<(TrackItem, f64)> = vec![];
    if !q.video_tracks.iter().all(|t| t.items.is_empty()) {
        let n = BLACK_SAMPLES.min((r.duration.0 / fd.0.max(1)).max(1));
        let step = Tick((r.duration.0 / n).max(1));
        let opts = assembly_render::RenderOptions { scale: BLACK_WIDTH / q.settings.width.max(1) as f32, captions: true, ..Default::default() };
        let (mut flags, mut frozen, mut banded) = (vec![], vec![], vec![]);
        let tall = q.settings.width * 5 < q.settings.height * 4;
        let mut prev: Option<Vec<u8>> = None;
        let at: Vec<Tick> = (0..n).map(|i| q.settings.frame_rate.snap(Tick(r.start.0 + i * step.0))).collect();
        let in_gap = |t: Tick| gaps.iter().any(|(a, b)| t >= *a && t < *b);
        let shown: Vec<Tick> = at.iter().copied().filter(|t| !in_gap(*t)).collect();
        let jobs: Vec<FrameJob> = shown.iter().map(|t| (seq_id, *t, opts)).collect();
        let mut imgs = render_frames(s, &jobs).into_iter();
        for t in at {
            if in_gap(t) {
                flags.push(false);
                frozen.push(false);
                banded.push(false);
                prev = None;
                continue;
            }
            let Some((iw, _, rgba)) = imgs.next() else { break };
            let band = tall && footage_at(s, q, t) && black_bands(&rgba, iw);
            banded.push(band);
            // the clip showing them and how much to zoom (bars inside the footage itself: its geometry fills the frame)
            if band && let Some(c) = footage_on_top(s, q, t) {
                let share = band_share(&rgba, iw);
                match band_clips.iter_mut().find(|b| b.0.id == c.id) {
                    Some(b) => b.1 = b.1.max(share),
                    None => band_clips.push((c, share)),
                }
            }
            let px = rgba.chunks_exact(4).map(|p| u32::from(p[0].max(p[1]).max(p[2])));
            let (sum, peak, count) = px.fold((0u32, 0u32, 0u32), |(s, m, c), v| (s + v, m.max(v), c + 1));
            // black filler placed on purpose (a synthetic black clip) is not a problem
            let filler = q
                .video_tracks
                .iter()
                .rev()
                .filter(|tr| tr.enabled)
                .find_map(|tr| tr.items.iter().find(|c| c.enabled && c.start <= t && t < c.end()))
                .is_some_and(&synthetic);
            let black = count > 0 && is_black((sum / count) as f32, peak.min(255) as u8) && !filler;
            let same = prev.as_ref().is_some_and(|p| same_picture(p, &rgba));
            flags.push(black);
            frozen.push(!black && same && movie_on_top(s, q, t).is_some() && !offline_on_top(t));
            prev = Some(rgba);
        }
        for (a, b) in runs(&flags, r.start, step) {
            f.push((
                a,
                format!("Program @{:.2}s: black frames until about {:.2}s; check the clip there (offline, opacity, a fade to black)", secs(a), secs(b)),
            ));
        }
        band_runs = runs(&banded, r.start, step);
        // A frozen flag means "same as the sample before": the frozen picture starts one sample earlier.
        for (a, b) in runs(&frozen, r.start, step) {
            let a = Tick(a.0 - step.0);
            if secs(b - a) < FROZEN_FOR {
                continue;
            }
            let (track, name) = movie_on_top(s, q, a).unwrap_or_default();
            f.push((
                a,
                format!(
                    "V{track} \"{name}\" @{:.2}s: frozen picture until about {:.2}s (footage that should move does not); relink or replace the media there, or use clip.frameHold if the hold is meant",
                    secs(a),
                    secs(b)
                ),
            ));
        }
    }

    let mut look: Vec<String> = vec![];
    // Framing on a tall frame: the speaker's face cut off, near the edge or outside the crop, measured on the middle
    // frame of each footage clip on top (the system's face finder; skipped without one).
    if q.settings.width * 5 < q.settings.height * 4 && assembly_media::faces::has_face_finder() {
        let mut at: Vec<Tick> = q
            .video_tracks
            .iter()
            .filter(|t| t.enabled)
            .flat_map(|t| &t.items)
            .filter(|c| c.enabled && in_r(c.start, c.end()))
            .map(|c| q.settings.frame_rate.snap(Tick(c.start.max(r.start).0 + (c.end().min(r.end()).0 - c.start.max(r.start).0) / 2)))
            .filter(|t| footage_on_top(s, q, *t).is_some())
            .collect();
        at.sort();
        at.dedup();
        if at.len() > FRAMING_SAMPLES {
            let n = at.len();
            at = (0..FRAMING_SAMPLES).filter_map(|i| at.get(i * n / FRAMING_SAMPLES).copied()).collect();
        }
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let mut bad_frames: Vec<(Tick, String)> = vec![];
        for t in at {
            let Some((v, Some((fix, auto)))) = framing_at(s, q, seq_id, t, &provider) else { continue };
            let name = footage_on_top(s, q, t).map(|c| c.name).unwrap_or_default();
            // no face in the crop at all may be a cut-away on purpose (a screen, a product): a frame to look at, not a problem
            if let Framing::Outside(_) = v {
                if look.len() < FRAMING_LINES {
                    look.push(format!(
                        "@{:.2}s: \"{}\": no face in the crop, the source's speaker is beside it; a cut-away on purpose, or {fix}",
                        secs(t),
                        short(&name)
                    ));
                }
                continue;
            }
            let mut line = format!("\"{}\" @{:.2}s: {}; {fix}", short(&name), secs(t), framing_words(v));
            if let Some(x) = auto.filter(|x| !fixes.iter().any(|y| y.id == x.id)) {
                line = tag(&x.id, line);
                fixes.push(x);
            }
            // fully in frame near the edge, or only a sliver off: optional polish
            if matches!(v, Framing::CutOff(_)) {
                bad_frames.push((t, line));
            } else {
                opt.push((t, line));
            }
        }
        let n = bad_frames.len();
        for (k, (t, mut line)) in bad_frames.into_iter().enumerate().take(FRAMING_LINES) {
            if k + 1 == FRAMING_LINES && n > FRAMING_LINES {
                line.push_str(&format!(" ({} more shots like it)", n - FRAMING_LINES));
            }
            f.push((t, line));
        }
    }

    // Audio: clipping and silence in the mix.
    let has_audio = q.audio_tracks.iter().any(|t| !t.items.is_empty());
    if has_audio && secs(r.duration) > MAX_AUDIO_SECS {
        f.push((
            r.start,
            format!("Mix: not checked over {:.0} min; pass from/to (up to {:.0} min) for clipping and silence", secs(r.duration) / 60.0, MAX_AUDIO_SECS / 60.0),
        ));
    } else if has_audio {
        let sr = q.settings.sample_rate.max(1) as i64;
        let win = ((sr as f64 * WINDOW) as i64).max(1);
        let (start, end) = (r.start.to_units_floor(sr), r.end().to_units_floor(sr));
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
        let (mut loud, mut quiet) = (vec![], vec![]);
        let mut meter: Option<assembly_audio_dsp::loudness::LoudnessMeter> = None;
        // Loudness and true peak are read as the export delivers them: through its output ceiling.
        let mut ceiling: Option<assembly_audio_dsp::effects::Limiter> = None;
        let mut pos = start;
        while pos < end {
            let n = (end - pos).min(sr * 10);
            let mut b = assembly_render::audio::mix_sequence(&s.project, q, pos, n as usize, &provider);
            // with a loudness asked for, clipping is read there too: the ceiling holds peaks the mix has over 0
            if target.is_some() {
                export_ceiling(&mut ceiling, &mut b.channels, sr);
                let chans: Vec<&[f32]> = b.channels.iter().map(Vec::as_slice).collect();
                meter.get_or_insert_with(|| assembly_audio_dsp::loudness::LoudnessMeter::new(sr as f64, chans.len().max(1))).process(&chans);
            }
            let mut i = 0usize;
            while i < n as usize {
                let j = (i + win as usize).min(n as usize);
                let (mut peak, mut sq, mut cnt) = (0f32, 0f64, 0usize);
                for ch in &b.channels {
                    for &x in ch.get(i..j).unwrap_or_default() {
                        peak = peak.max(x.abs());
                        sq += f64::from(x * x);
                        cnt += 1;
                    }
                }
                loud.push(peak >= CLIP_PEAK);
                quiet.push(cnt == 0 || ((sq / cnt as f64).sqrt() as f32) < SILENT_RMS);
                i = j;
            }
            pos += n;
        }
        // the ceiling's look-ahead still holds the last samples
        if let (Some(lim), Some(m)) = (ceiling.as_mut(), meter.as_mut()) {
            let mut tail = vec![vec![0.0f32; assembly_audio_dsp::AudioEffect::latency(lim)]; m.channels()];
            export_ceiling(&mut ceiling, &mut tail, sr);
            m.process(&tail.iter().map(Vec::as_slice).collect::<Vec<_>>());
        }
        let step = Tick(TICKS_PER_SECOND * win / sr);
        let clipped = runs(&loud, r.start, step);
        let has_limiter = q.master_effects.iter().any(|e| e.effect == "hard_limiter");
        let limiter = |fixes: &mut Vec<Fix>, line: String| {
            if has_limiter {
                return line;
            }
            if !fixes.iter().any(|x| x.id == "limiter") {
                fixes.push(Fix::one(
                    "limiter".into(),
                    "added a limiter on the Mix".into(),
                    "mixer.addInsert",
                    json!({"strip": "Mix", "effect": "hard_limiter"}),
                ));
            }
            tag("limiter", line)
        };
        for (a, b) in &clipped {
            let line = format!(
                "Mix @{:.2}s: audio clips (hits 0 dBFS) until {:.2}s; lower the clip or track volume, or add a limiter on the Mix: {LIMITER}",
                secs(*a),
                secs(*b)
            );
            f.push((*a, limiter(&mut fixes, line)));
        }
        if let (Some(m), Some((name, target, tol))) = (&meter, target) {
            let lufs = m.integrated();
            if lufs.is_finite() && (lufs - target).abs() > tol {
                let db = ((q.master_volume_db + target - lufs) * 10.0).round() / 10.0;
                fixes.push(Fix::one(
                    "loudness".into(),
                    format!("set the Mix fader to {db:.1} dB ({name} {target:.0} LUFS)"),
                    "mixer.setStrip",
                    json!({"strip": "Mix", "volumeDb": db}),
                ));
                f.push((
                    r.start,
                    tag("loudness", format!(
                        "Mix @{:.2}s: integrated loudness {lufs:.1} LUFS, {name} target {target:.0} LUFS (+-{tol:.0} LU); move the Mix fader {:+.1} dB (mixer.setStrip {{strip: \"Mix\", volumeDb: {:.1}}}) and recheck peaks",
                        secs(r.start),
                        target - lufs,
                        q.master_volume_db + target - lufs
                    )),
                ));
            }
            let tp = m.true_peak_dbtp();
            // (over by more than shows at one decimal: -1.0 is never called "over -1")
            if clipped.is_empty() && tp.is_finite() && tp >= MAX_TRUE_PEAK + 0.05 {
                let line = format!(
                    "Mix @{:.2}s: true peak {tp:.1} dBTP, over {MAX_TRUE_PEAK:.0} dBTP; lower the loudest clip, or add a limiter on the Mix: {LIMITER}",
                    secs(r.start)
                );
                f.push((r.start, limiter(&mut fixes, line)));
            }
        }
        // the quiet tail under an end card (a graphic over the sequence's last seconds) is by design
        let end_card = |a: Tick, b: Tick| (q.duration() - b).0.abs() <= TICKS_PER_SECOND / 10 && graphic_on_top(s, q, a);
        // silence inside a picture gap already reported is the same problem: one line
        let in_gap = |a: Tick, b: Tick| gaps.iter().any(|(ga, gb)| secs(b.min(*gb) - a.max(*ga)) >= 0.8 * secs(b - a));
        for (a, b) in runs(&quiet, r.start, step)
            .into_iter()
            .filter(|(a, b)| secs(*b - *a) >= silent_for && !end_card(*a, *b) && !offline_audio(*a, *b) && !in_gap(*a, *b))
        {
            f.push((a, format!("Mix @{:.2}s: {:.1}s of silence (until {:.2}s); tighten the pause or add room tone/music", secs(a), secs(b - a), secs(b))));
        }
    }

    // Captions on screen at the same time.
    // Named C1, C2... as captions.add takes them (track names repeat).
    let caps: Vec<(String, &assembly_project::Caption)> =
        q.caption_tracks.iter().enumerate().filter(|(_, t)| t.enabled).flat_map(|(i, t)| t.captions.iter().map(move |c| (format!("C{}", i + 1), c))).collect();
    for (i, (ta, a)) in caps.iter().enumerate() {
        for (tb, b) in &caps[i + 1..] {
            let (s0, e0) = (a.start.max(b.start), (a.start + a.duration).min(b.start + b.duration));
            if e0 > s0 && in_r(s0, e0) {
                let mut line = format!(
                    "{ta} caption \"{}\" @{:.2}s: overlaps {tb} caption \"{}\" for {:.2}s; shorten one or move it",
                    short(&a.text),
                    secs(s0),
                    short(&b.text),
                    secs(e0 - s0)
                );
                // the earlier one ends where the later one starts (when that leaves it on screen)
                let (first, second) = if a.start <= b.start { (a, b) } else { (b, a) };
                if second.start > first.start {
                    let id = format!("capoverlap-{}", first.id.0);
                    let what = format!("caption \"{}\" now ends at {:.2}s", short(&first.text), secs(second.start));
                    fixes.push(Fix::one(id.clone(), what, "captions.setTimes", json!({"caption": first.id.0, "endSeconds": secs(second.start)})));
                    line = tag(&id, line);
                }
                f.push((s0, line));
            }
        }
    }

    // Captions running into the app interface on a tall (9:16) frame, or off the frame.
    let (fw, fh) = (q.settings.width.max(1), q.settings.height.max(1));
    if f64::from(fw) / f64::from(fh) < 0.8 {
        let safe = APP_UI;
        for (i, tr) in q.caption_tracks.iter().enumerate().filter(|(_, t)| t.enabled) {
            let mut hit: Option<(&assembly_project::Caption, Vec<&str>)> = None;
            let mut n = 0;
            for c in tr.captions.iter().filter(|c| c.media.is_empty() && in_r(c.start, c.start + c.duration)) {
                let Some(b) = crate::qc_captions::caption_box(c, &tr.style, fw, fh) else { continue };
                // Sideways the layout wraps inside 90 % of the width by itself; the box's shadow margin may pass the edge.
                let edges: Vec<&str> =
                    crate::qc_captions::placement(c, b, fw, fh, safe).iter().filter_map(|f| f.edge).filter(|e| matches!(*e, "top" | "bottom")).collect();
                if !edges.is_empty() {
                    n += 1;
                    hit.get_or_insert((c, edges));
                }
            }
            if let Some((c, edges)) = hit {
                let id = format!("capplace-C{}", i + 1);
                let what = format!("C{} captions moved to y 0.64 (same size)", i + 1);
                fixes.push(Fix::one(id.clone(), what, "captions.setStyle", json!({"track": format!("C{}", i + 1), "y": 0.64})));
                f.push((
                    c.start,
                    tag(
                        &id,
                        format!(
                            "C{} caption \"{}\" @{:.2}s: {n} caption(s) run into the app's bars or the frame edge ({}); move them up, same size (never smaller to fit)",
                            i + 1,
                            short(&c.text),
                            secs(c.start),
                            edges.join(", ")
                        ),
                    ),
                ));
            }
        }
    }

    // Small or fragmentary captions, and letterboxed pictures, on a tall frame.
    if f64::from(fw) / f64::from(fh) < 0.8 {
        for (i, tr) in q.caption_tracks.iter().enumerate().filter(|(_, t)| t.enabled) {
            let caps: Vec<&assembly_project::Caption> = tr.captions.iter().filter(|c| c.media.is_empty() && in_r(c.start, c.start + c.duration)).collect();
            let Some(first) = caps.first() else { continue };
            let share = tr.style.size / 1080.0;
            if share < MIN_TALL_CAPTION {
                let id = format!("capsize-C{}", i + 1);
                fixes.push(Fix::one(
                    id.clone(),
                    format!("C{} captions set to size 64", i + 1),
                    "captions.setStyle",
                    json!({"track": format!("C{}", i + 1), "size": 64}),
                ));
                f.push((
                    first.start,
                    tag(
                        &id,
                        format!(
                            "C{} captions: text is {:.1}% of the frame height, small on a phone (social captions read at 5.5-6.5%); size 64 (fewer words per line if they run wide, never smaller)",
                            i + 1,
                            share * 100.0
                        ),
                    ),
                ));
            }
            let shown = crate::qc_captions::shown(&caps);
            let words: usize = shown.iter().map(|c| c.text.split_whitespace().count()).sum();
            let avg = words as f64 / shown.len().max(1) as f64;
            let deliberate = tr.style.group.max_words.is_some_and(|n| n <= 2);
            if shown.len() >= 6 && avg < MIN_CAPTION_WORDS && !deliberate {
                f.push((
                    first.start,
                    format!(
                        "C{} captions: {avg:.1} words each on average, they read as broken fragments; remake them as phrases: transcript.createCaptions {{preset, maxWords: 5}} (or a larger maxChars)",
                        i + 1
                    ),
                ));
            }
        }
        let (w, h) = (f64::from(fw), f64::from(fh));
        let mut bars: Vec<(Tick, String, String)> = vec![];
        for (ti, tr) in q.video_tracks.iter().enumerate().filter(|(_, t)| t.enabled) {
            for c in tr.items.iter().filter(|c| c.enabled && in_r(c.start, c.end()) && !s.project.podcast_graphics.contains_key(&c.item)) {
                // Something below it fills the bars (a blurred copy, a backdrop): fine.
                let mid = c.start + Tick((c.end().0 - c.start.0) / 2);
                if q.video_tracks[..ti].iter().filter(|t| t.enabled).any(|t| t.items.iter().any(|o| o.enabled && o.start <= mid && mid < o.end())) {
                    continue;
                }
                let Some(src) = assembly_render::layer_size(&s.project, q, c.item) else { continue };
                let m = assembly_render::motion_matrix(q, c, src, c.effect_time_at(mid));
                let (sx, sy) = (f64::from(src.0), f64::from(src.1));
                let pts = [(0.0, 0.0), (sx, 0.0), (0.0, sy), (sx, sy)].map(|(x, y)| m.apply(assembly_geom::Vec2::new(x, y)));
                let (x0, x1) = (pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min), pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max));
                let (y0, y1) = (pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min), pts.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max));
                if x0 <= 0.5 && x1 >= w - 0.5 && y0 <= 0.5 && y1 >= h - 0.5 {
                    continue;
                }
                let fill = ((w / sx).max(h / sy) * 1000.0).ceil() / 10.0;
                let id = format!("fill-{}", c.id.0);
                fixes.push(Fix {
                    id: id.clone(),
                    what: format!("clip {} scaled to {fill:.1}% and centred (fills the frame)", c.id.0),
                    steps: vec![
                        ("effects.setParam", json!({"clip": c.id.0, "effect": "motion", "param": "scale", "value": fill})),
                        ("effects.setParam", json!({"clip": c.id.0, "effect": "motion", "param": "position", "value": [w / 2.0, h / 2.0]})),
                    ],
                    optional: false,
                });
                bars.push((
                    c.start,
                    id,
                    format!(
                        "V{} \"{}\" @{:.2}s: black bars on the vertical frame (picture [{x0:.0},{y0:.0} {:.0}x{:.0}]); fill it: scale {fill:.1}%",
                        ti + 1,
                        short(&c.name),
                        secs(c.start),
                        x1 - x0,
                        y1 - y0
                    ),
                ));
            }
        }
        // one line for all of them, naming every fix id
        let ids: Vec<&str> = bars.iter().map(|b| b.1.as_str()).collect();
        if let Some((t, _, line)) = bars.first() {
            let more = if bars.len() > 1 { format!(" ({} more clips like it)", bars.len() - 1) } else { String::new() };
            f.push((*t, format!("[{}] {line}{more}", ids.join(","))));
        }
    }

    // letterbox bands with the zoom that fills them, unless a clip's own "black bars" line (with its fix) says it
    if !f.iter().any(|x| x.1.contains("black bars on the vertical frame")) {
        for (a, b) in band_runs {
            let mut line = format!(
                "Program @{:.2}s: black bands top and bottom until about {:.2}s (letterboxed footage inside the vertical frame); zoom that clip in or cut to another shot",
                secs(a),
                secs(b)
            );
            let mut ids = vec![];
            for (c, share) in band_clips.iter().filter(|(c, _)| c.start < b && a < c.end()) {
                if is_nest(c) {
                    line.push_str(&format!(" (inside \"{}\": {NESTED_FIX})", short(&c.name)));
                    continue;
                }
                let id = format!("zoom-{}", c.id.0);
                if !fixes.iter().any(|x| x.id == id) {
                    let now = c.effect("motion").and_then(|e| e.param("scale")).map_or(100.0, |p| p.f64_at(c.effect_time_at(c.start)));
                    // a little over, so no sliver of the bars stays at the edge
                    let to = (now / (1.0 - 2.0 * share).max(0.2) * 1.02 * 10.0).ceil() / 10.0;
                    let what = format!("clip {} scaled {now:.0}% -> {to:.1}% (its own letterbox bars off frame)", c.id.0);
                    fixes.push(Fix::one(id.clone(), what, "effects.setParam", json!({"clip": c.id.0, "effect": "motion", "param": "scale", "value": to})));
                }
                ids.push(id);
            }
            f.push((a, if ids.is_empty() { line } else { format!("[{}] {line}", ids.join(",")) }));
        }
    }

    // A named speaker never introduced: no lower third (a graphic naming them) on a landscape edit (a hint: optional).
    if fw > fh {
        let mut first: Vec<(String, Tick)> = vec![];
        for c in q.audio_tracks.iter().filter(|t| !t.muted).flat_map(|t| &t.items).filter(|c| c.enabled && c.speed > 0.0 && !c.reverse) {
            let Some(tr) = s.project.transcripts.get(&c.item) else { continue };
            let src_out = Tick(c.source_in.0 + (c.duration.0 as f64 * c.speed) as i64);
            for w in tr.words.iter().filter(|w| w.start >= c.source_in && w.start < src_out) {
                let Some(name) = w.speaker.and_then(|i| tr.speakers.get(i as usize)).map(|sp| sp.name.trim()) else { continue };
                if name.is_empty() || name.to_ascii_lowercase().starts_with("speaker") {
                    continue;
                }
                let at = Tick(c.start.0 + ((w.start.0 - c.source_in.0) as f64 / c.speed) as i64);
                match first.iter_mut().find(|(n, _)| n == name) {
                    Some(e) => e.1 = e.1.min(at),
                    None => first.push((name.to_string(), at)),
                }
            }
        }
        let names: Vec<String> = q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.enabled).map(|c| c.name.to_lowercase()).collect();
        for (name, at) in first.into_iter().filter(|(n, at)| in_r(*at, *at + Tick(1)) && !names.iter().any(|c| c.contains(&n.to_lowercase()))) {
            opt.push((
                at,
                format!(
                    "{name} @{:.2}s: speaks but is never named on screen; add a lower third with their name from {:.2}s for 8 s (designed as code, placed with replay)",
                    secs(at),
                    secs(at)
                ),
            ));
        }
    }

    // Captions that start off their first spoken word.
    let words = timeline_words(s, q);
    let mut skipped = vec![];
    if words.is_empty() {
        skipped.push("mid-word cuts, caption timing: no transcript");
    }
    for (name, c) in caps.iter().filter(|(_, c)| !words.is_empty() && in_r(c.start, c.start + c.duration)) {
        // The first word, or the bold word: a word-highlight (social / karaoke) caption starts when its
        // highlighted word is spoken, not its first word.
        let bold = c.text.split("<b>").nth(1).and_then(|t| t.split("</b>").next()).and_then(|t| t.split_whitespace().map(norm).find(|w| !w.is_empty()));
        let first = c.text.split_whitespace().map(|t| norm(&t.replace("<b>", "").replace("</b>", ""))).find(|w| !w.is_empty());
        let near = words
            .iter()
            .filter(|w| [&first, &bold].iter().any(|a| a.as_deref() == Some(norm(&w.2).as_str())) && (secs(w.0) - secs(c.start)).abs() <= DRIFT_WINDOW)
            .min_by_key(|w| (w.0.0 - c.start.0).abs());
        let Some((ws, _, wt)) = near else { continue };
        let d = secs(c.start) - secs(*ws);
        if d.abs() > DRIFT_TOL {
            let id = format!("captime-{}", c.id.0);
            let (a, b) = ((secs(*ws) * 100.0).round() / 100.0, ((secs(c.start + c.duration) - d) * 100.0).round() / 100.0);
            let what = format!("caption \"{}\" moved to {a:.2}-{b:.2}s (on its word)", short(&c.text));
            fixes.push(Fix::one(id.clone(), what, "captions.setTimes", json!({"caption": c.id.0, "startSeconds": a, "endSeconds": b, "trimNeighbors": true})));
            let line = tag(
                &id,
                format!(
                    "{name} caption \"{}\" @{:.2}s: starts {:.2}s {} the spoken \"{wt}\" ({:.2}s)",
                    short(&c.text),
                    secs(c.start),
                    d.abs(),
                    if d > 0.0 { "after" } else { "before" },
                    secs(*ws)
                ),
            );
            // half a second off reads as out of sync; less is polish
            if d.abs() > DRIFT_MUST { f.push((c.start, line)) } else { opt.push((c.start, line)) }
        }
    }

    // Speech with no caption on screen, on an edit that has captions: words a cut, a move or a trim left uncaptioned
    // (fillers are often left out on purpose and are not counted).
    if let Some((ci, _)) = q.caption_tracks.iter().enumerate().find(|(_, t)| t.enabled && !t.captions.is_empty()) {
        let covered = |a: Tick, b: Tick| {
            let mid = Tick(a.0 + (b.0 - a.0) / 2);
            caps.iter().any(|(_, c)| c.start <= mid && mid < c.start + c.duration)
        };
        let filler = |w: &str| assembly_edit::transcript::DEFAULT_FILLERS.contains(&norm(w).as_str()) || norm(w).is_empty();
        let mut open: Vec<Vec<&(Tick, Tick, String)>> = vec![];
        let mut ws: Vec<&(Tick, Tick, String)> = words.iter().filter(|w| in_r(w.0, w.1) && !filler(&w.2)).collect();
        ws.sort_by_key(|w| w.0);
        // a run = uncaptioned words in a row: a captioned word between two of them ends it
        let mut broken = true;
        for w in ws {
            if covered(w.0, w.1) {
                broken = true;
                continue;
            }
            match open.last_mut() {
                Some(run) if !broken && run.last().is_some_and(|l| secs(w.0) - secs(l.1) < UNCAPTIONED_JOIN) => run.push(w),
                _ => open.push(vec![w]),
            }
            broken = false;
        }
        let span = |run: &[&(Tick, Tick, String)]| (run[0].0, run.iter().map(|w| w.1).max().unwrap_or(run[0].1));
        open.retain(|run| run.len() >= 2 || secs(span(run).1 - span(run).0) >= UNCAPTIONED_MIN);
        // the fix: captions in the track's own word groups, each from its first word to its last (never over the next)
        let group = q.caption_tracks[ci].style.group.max_words.unwrap_or(4).clamp(1, 8) as usize;
        let track = format!("C{}", ci + 1);
        let (mut shown, mut hidden) = (0, 0);
        for run in &open {
            let (a, b) = span(run);
            let text = run.iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" ").replace('"', "'");
            let id = format!("capadd-{}-{:.0}", track, secs(a) * 100.0);
            let chunks: Vec<&[&(Tick, Tick, String)]> = run.chunks(group).collect();
            let steps = chunks
                .iter()
                .enumerate()
                .map(|(k, c)| {
                    let (ca, mut cb) = (c[0].0, c.iter().map(|w| w.1).max().unwrap_or(c[0].1));
                    if let Some(next) = chunks.get(k + 1) {
                        cb = cb.min(next[0].0);
                    }
                    let text = c.iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" ");
                    ("captions.add", json!({"track": track, "seconds": (secs(ca) * 1000.0).round() / 1000.0, "durationSeconds": (secs(cb - ca).max(0.3) * 1000.0).round() / 1000.0, "text": text}))
                })
                .collect();
            fixes.push(Fix { id: id.clone(), what: format!("captioned \"{}\" at {:.2}s", short(&text), secs(a)), steps, optional: false });
            let line = tag(&id, format!("{track} @{:.2}s: speech with no caption until {:.2}s (\"{}\"); add it", secs(a), secs(b), short(&text)));
            // one short word (an "Okay.", a name) reads fine without: polish
            if run.len() == 1 && secs(b - a) < 0.8 {
                opt.push((a, line));
            } else if shown < UNCAPTIONED_LINES {
                shown += 1;
                f.push((a, line));
            } else {
                hidden += 1;
            }
        }
        // further stretches: counted on the last line shown; qc.fix still fixes each
        if hidden > 0
            && let Some(last) = f.iter_mut().rev().find(|x| x.1.contains("speech with no caption"))
        {
            last.1.push_str(&format!(" (+{} more stretches like it; qc.fix adds them too)", hidden));
        }
    }

    // Cuts in the middle of a word (transcribed audio clips). Joins Claude set by hand (`cut.join`) are its call.
    let mine = crate::cut_framework::set_by_you(s, seq_id);
    let mine_edges: std::collections::HashSet<(assembly_project::ClipId, &str)> =
        crate::cut_framework::joins(s, seq_id).into_iter().filter(|j| mine.contains(&j.key())).flat_map(|j| [(j.a.id, "end"), (j.b.id, "start")]).collect();
    for (ti, t) in q.audio_tracks.iter().enumerate() {
        for (ci, c) in t.items.iter().enumerate() {
            let Some(tr) = s.project.transcripts.get(&c.item).filter(|_| c.enabled && !c.reverse && c.speed > 0.0) else { continue };
            let to_tl = |m: Tick| Tick(c.start.0 + ((m.0 - c.source_in.0) as f64 / c.speed) as i64);
            let src_out = Tick(c.source_in.0 + (c.duration.0 as f64 * c.speed) as i64);
            // A through edit (the other side continues the same sound within a frame: a camera change inside
            // continuous speech) is not a cut; nor is a join to another file (a synced angle) that goes on saying the
            // same word there.
            let joined = |o: Option<&TrackItem>, at: Tick, src: Tick, word: &str| {
                o.is_some_and(|o| {
                    let o_src = if o.start == at {
                        o.source_in
                    } else if o.end() == at {
                        Tick(o.source_in.0 + (o.duration.0 as f64 * o.speed) as i64)
                    } else {
                        return false;
                    };
                    if o.item == c.item {
                        return (o_src - src).0.abs() <= fd.0;
                    }
                    s.project
                        .transcripts
                        .get(&o.item)
                        .is_some_and(|t2| t2.words.iter().any(|w2| norm(&w2.text) == norm(word) && w2.start + WORD_TOL < o_src && o_src + WORD_TOL < w2.end))
                })
            };
            let prev = ci.checked_sub(1).and_then(|i| t.items.get(i));
            for (edge, src, at, other) in [("start", c.source_in, c.start, prev), ("end", src_out, c.end(), t.items.get(ci + 1))] {
                if (!r.contains(at) && at != r.end()) || mine_edges.contains(&(c.id, edge)) {
                    continue;
                }
                let words = tr.words_in(TimeRange::from_bounds(src, src + Tick(1)));
                // A filler the cut removes ("um" taken out by removeFillers / cutList) is meant, not a mid-word cut.
                let filler = |w: &assembly_project::Word| assembly_edit::transcript::DEFAULT_FILLERS.contains(&norm(&w.text).as_str());
                let Some(w) = tr.words.get(words).and_then(|ws| ws.iter().find(|w| w.start + WORD_TOL < src && src + WORD_TOL < w.end && !filler(w))) else {
                    continue;
                };
                // fast run-on speech: the cut sits in the real gap before the word's late (transcript) end; or the
                // sound puts it in a pause / on a removed filler's cut point (a padded transcript word spans it)
                if joined(other, at, src, &w.text)
                    || crate::audio_snap::in_late_gap(s, c.item, secs(src))
                    || crate::audio_snap::measured_clean(s, c.item, secs(src), edge == "start")
                {
                    continue;
                }
                // the fix: the smaller move of this clip's edge to a word edge (ripple, the whole cut with it:
                // picture and B-roll cut there stay in sync), in whole frames past the word
                let (before, after) = (to_tl(w.start), to_tl(w.end));
                let (to, kept) = if (before - at).0.abs() <= (after - at).0.abs() { (before, edge == "start") } else { (after, edge == "end") };
                let d = (to - at).0 as f64 / fd.0.max(1) as f64;
                let frames = if d < 0.0 { d.floor() } else { d.ceil() } as i64;
                let id = format!("word-{}-{}", c.id.0, if edge == "start" { "in" } else { "out" });
                let what = format!(
                    "{} \"{}\" at {:.2}s: clip {} {} {} frame(s)",
                    if kept { "kept all of" } else { "cut out" },
                    w.text,
                    secs(at),
                    c.id.0,
                    if edge == "start" { "starts" } else { "ends" },
                    if frames < 0 { format!("{} earlier", -frames) } else { format!("{frames} later") }
                );
                let params = json!({"clip": c.id.0, "edge": if edge == "start" { "in" } else { "out" }, "mode": "ripple", "deltaFrames": frames, "cut": true});
                fixes.push(Fix::one(id.clone(), what, "timeline.trim", params));
                f.push((
                    at,
                    tag(
                        &id,
                        format!(
                            "A{} \"{}\" @{:.2}s: cut mid-word \"{}\" at its {edge}; move the edit to {:.2}s (before the word) or {:.2}s (after it)",
                            ti + 1,
                            c.name,
                            secs(at),
                            w.text,
                            secs(before),
                            secs(after)
                        ),
                    ),
                ));
            }
        }
    }
    // Joins measured in the sound: a built-in transcript's word edges can sit 0.2 s off the sound, so the check above
    // misses a cut that runs from sound straight into sound (it clips a word or splices word into word).
    for (ti, t) in q.audio_tracks.iter().enumerate() {
        let mut items: Vec<&TrackItem> = t.items.iter().filter(|c| c.enabled && !c.reverse && c.speed > 0.0).collect();
        items.sort_by_key(|c| c.start);
        for w in items.windows(2) {
            let [a, b] = w else { continue };
            if a.end() != b.start || !(r.contains(b.start) || b.start == r.end()) {
                continue;
            }
            let a_out = secs(a.source_in) + secs(a.duration) * a.speed;
            let b_in = secs(b.source_in);
            if a.item == b.item && (a_out - b_in).abs() < 0.005 {
                continue; // a through edit
            }
            let edges = [("out", a, a_out, false), ("in", b, b_in, true)];
            let hit: Vec<&str> = edges
                .iter()
                .filter(|(edge, c, src, kept_after)| {
                    !f.iter().any(|x| x.1.contains(&format!("word-{}-{edge}", c.id.0))) && crate::audio_snap::cut_in_sound(s, c.item, *src, *kept_after)
                })
                .map(|e| e.0)
                .collect();
            if hit.is_empty() {
                continue;
            }
            let id = format!("join-{}", b.id.0);
            f.push((
                b.start,
                tag(
                    &id,
                    format!(
                        "A{} @{:.2}s: the cut runs into sound at its {} (measured: no gap between the words there), so it clips a word or splices word into word; `sequence.snapCuts` moves it into the gap",
                        ti + 1,
                        secs(b.start),
                        hit.join(" and ")
                    ),
                ),
            ));
        }
    }
    // a fix whose line is optional is an optional fix (qc.fix makes it only when named)
    for x in &mut fixes {
        x.optional = opt.iter().any(|o| line_ids(&o.1).contains(&x.id.as_str()));
    }
    let mut out = if crate::commands::compact_p("qc.sequence", p)? {
        f.sort_by_key(|x| x.0);
        json!({"findings": ec::qc::compact(f.into_iter().map(|x| x.1).collect())})
    } else {
        lines_out(f)
    };
    if !opt.is_empty() {
        out["optional"] = if crate::commands::bool_p(p, "all") == Some(true) { lines_out(opt)["findings"].take() } else { json!(opt.len()) };
    }
    if !skipped.is_empty() {
        out["skipped"] = json!(skipped);
    }
    if !look.is_empty() {
        out["look"] = json!(look);
    }
    if let Some(times) = times {
        let q = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?;
        out["frames"] = json!(frame_lines(s, q, seq_id, &times, &mut FrameExtra::default()));
    }
    Ok((out, fixes))
}

/// The fix ids a finding line starts with (`[fill-31,fill-34] ...`).
pub(crate) fn line_ids(line: &str) -> Vec<&str> {
    line.strip_prefix('[').and_then(|l| l.split_once("] ")).map(|(ids, _)| ids.split(',').collect()).unwrap_or_default()
}

// ------------------------------------------------------------------ qc.review

const REVIEW: &str = "qc.review";
/// Default review moments when no `times` are given.
const REVIEW_TIMES: usize = 6;
/// A social short: a tall frame up to this long.
const SHORT_MAX_SECS: f64 = 180.0;
/// Captions: a line shorter than this share of the frame height reads as tiny (tall / other frames).
const CAPTION_LINE_TALL: f64 = 0.045;
const CAPTION_LINE_WIDE: f64 = 0.04;
/// More than this share of captions with 1-2 words reads as broken fragments.
const FRAGMENT_SHARE: f64 = 0.5;
/// Fingerprints closer than this (mean luma difference) are the same picture.
const SAME_PICTURE: f64 = 1.0;

fn is_graphic(s: &Session, item: ItemId) -> bool {
    s.project.podcast_graphics.contains_key(&item) || matches!(s.project.item(item).map(|i| &i.kind), Some(assembly_project::ItemKind::Graphic { .. }))
}

/// Captions: tiny text and 1-2 word fragments, one line per track.
fn caption_findings(q: &Sequence, out: &mut Vec<(Tick, String)>, fixes: &mut Vec<Fix>) {
    let (fw, fh) = (q.settings.width.max(1), q.settings.height.max(1));
    let tall = f64::from(fw) / f64::from(fh) < 0.8;
    for (i, tr) in q.caption_tracks.iter().enumerate().filter(|(_, t)| t.enabled && !t.captions.is_empty()) {
        let plain = |c: &assembly_project::Caption| c.text.replace("<b>", "").replace("</b>", "");
        let n = tr.captions.len();
        let few = tr.captions.iter().filter(|c| plain(c).split_whitespace().count() <= 2).count();
        let first = tr.captions[0].start;
        if n >= 6 && few as f64 / n as f64 > FRAGMENT_SHARE {
            out.push((
                first,
                format!(
                    "C{} captions: {:.0}% of {n} are 1-2 words (reads as broken fragments); rebuild with longer groups: transcript.createCaptions {{preset, maxWords: 4, maxChars: 22}}",
                    i + 1,
                    100.0 * few as f64 / n as f64
                ),
            ));
        }
        // Line height from the laid-out box (median of up to 40 captions).
        let mut hs: Vec<f64> = tr
            .captions
            .iter()
            .take(40)
            .filter_map(|c| {
                let b = crate::qc_captions::caption_box(c, &tr.style, fw, fh)?;
                let lines = plain(c).lines().count().max(1) as f64;
                Some(f64::from(b[3] - b[1]) / lines / f64::from(fh))
            })
            .collect();
        hs.sort_by(f64::total_cmp);
        let limit = if tall { CAPTION_LINE_TALL } else { CAPTION_LINE_WIDE };
        if let Some(&m) = hs.get(hs.len() / 2).filter(|m| **m < limit) {
            let size = (f64::from(tr.style.size) * (limit / m.max(0.001)) * 1.1).round();
            let id = format!("capsize-C{}", i + 1);
            fixes.push(Fix::one(
                id.clone(),
                format!("C{} captions set to size {size:.0}", i + 1),
                "captions.setStyle",
                json!({"track": format!("C{}", i + 1), "size": size}),
            ));
            out.push((
                first,
                tag(&id, format!("C{} captions: tiny ({:.1}% of the frame height per line, want {:.1}%+); size {size:.0}", i + 1, 100.0 * m, 100.0 * limit)),
            ));
        }
    }
}

/// Where qc.review keeps the last review's fingerprints: next to the saved project.
fn review_memory(s: &Session) -> Option<PathBuf> {
    s.path.as_deref().and_then(|p| Path::new(p).parent()).map(|d| d.join(".qc-review.json"))
}

/// One graphic's findings as ONE line with ONE combined fix: what is wrong (texts by name), then a single change to make
/// in its code ("move the text 40 px in from the left and add a 60% dark backdrop behind ..."), so one edit and one
/// re-check settle it. `code` = the page or module it was replayed from. `None` = nothing to fix.
pub(crate) fn graphic_fix(detail: &[&Value], code: Option<&str>) -> Option<String> {
    if detail.is_empty() {
        return None;
    }
    let names = |kinds: &[&str]| -> Vec<String> {
        let mut v: Vec<String> =
            detail.iter().filter(|f| kinds.contains(&f["kind"].as_str().unwrap_or(""))).filter_map(|f| f["who"].as_str().map(short)).collect();
        v.dedup();
        v
    };
    fn of<'a>(detail: &'a [&'a Value], kinds: &'a [&'a str]) -> impl Iterator<Item = &'a Value> + 'a {
        detail.iter().filter(move |f| kinds.contains(&f["kind"].as_str().unwrap_or(""))).copied()
    }
    let (mut problems, mut fixes) = (vec![], vec![]);
    let place = ["off", "cut", "safe"];
    if of(detail, &place).next().is_some() {
        let mut sides: Vec<&str> = vec![];
        for f in of(detail, &place) {
            for side in f["sides"].as_str().unwrap_or("").split('/').filter(|x| !x.is_empty()) {
                if !sides.contains(&side) {
                    sides.push(side);
                }
            }
        }
        let px = of(detail, &place).filter_map(|f| f["amount"].as_f64()).fold(0.0, f64::max);
        let px = ((px / 10.0).ceil() * 10.0).max(10.0);
        let short_ui = of(detail, &place).any(|f| f["msg"].as_str().is_some_and(|m| m.contains("app UI")));
        let zone = if short_ui { "the short-form app UI zone" } else { "title-safe" };
        let sides = if sides.is_empty() { "edges".to_string() } else { sides.join("/") };
        let edge = if of(detail, &["off", "cut"]).next().is_some() { "past the frame edge, " } else { "" };
        problems.push(format!("{} {edge}outside {zone} ({sides})", names(&place).join(", ")));
        fixes.push(format!("move the text {px:.0} px in from the {sides}"));
    }
    if of(detail, &["contrast"]).next().is_some() {
        let worst = of(detail, &["contrast"]).filter_map(|f| f["amount"].as_f64()).fold(f64::INFINITY, f64::min);
        let light = of(detail, &["contrast"]).all(|f| f["light"].as_bool() != Some(false));
        let pct = if worst < 1.5 {
            70
        } else if worst < 2.2 {
            60
        } else {
            50
        };
        let who = names(&["contrast"]).join(", ");
        problems.push(format!("{who} low contrast {worst:.1}:1 (needs 3:1)"));
        fixes.push(format!("add a {pct}% {} backdrop (a shaded box or gradient) behind {who}", if light { "dark" } else { "light" }));
    }
    if of(detail, &["small"]).next().is_some() {
        let px = of(detail, &["small"]).filter_map(|f| f["amount"].as_f64()).fold(0.0, f64::max);
        let who = names(&["small"]).join(", ");
        problems.push(format!("{who} too small"));
        fixes.push(format!("make {who} at least {px:.0} px tall"));
    }
    // anything else: its own problem and fix, as qc.motion words it
    for f in detail.iter().filter(|f| !["off", "cut", "safe", "contrast", "small"].contains(&f["kind"].as_str().unwrap_or(""))) {
        let msg = f["msg"].as_str().unwrap_or("");
        let (what, fix) = msg.split_once("; ").unwrap_or((msg, ""));
        let who = f["who"].as_str().unwrap_or("");
        problems.push(if who == "Frame" || who == "Composition" { what.to_string() } else { format!("{} {what}", short(who)) });
        if !fix.is_empty() && !fixes.iter().any(|x| x == fix) {
            fixes.push(fix.to_string());
        }
    }
    let then = match code {
        Some(c) => format!(" in {c}, then replay it once"),
        None => String::new(),
    };
    Some(format!("{}. One fix{then}: {}", problems.join("; "), fixes.join(" and ")))
}

fn qc_review(s: &mut Session, p: &Value) -> Result<Value> {
    // `fix`: make the fixes in the same call (qc.fix, its own undo step)
    match p.get("fix") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => review_checks(s, p, true).map(|(v, _)| v),
        Some(Value::Bool(true)) => s.execute("qc.fix", json!({})),
        Some(ids) => s.execute("qc.fix", json!({"ids": ids})),
    }
}

/// qc.review's checks: its reply and every concrete fix found (for `qc.fix`).
/// `with_frames`: false skips the frame lines (qc.fix's rounds: only issues and fixes are needed).
pub(crate) fn review_checks(s: &mut Session, p: &Value, with_frames: bool) -> Result<(Value, Vec<Fix>)> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?.clone();
    let dur = q.duration();
    if dur <= Tick::ZERO {
        return Err(bad(REVIEW, "the sequence is empty"));
    }
    let fd = q.settings.frame_rate.frame_duration();
    let last = Tick((dur.0 - fd.0).max(0));
    let times: Vec<Tick> = match seconds_list(p, "times", REVIEW)? {
        _ if !with_frames => vec![],
        Some(t) => t.into_iter().map(|t| t.min(last)).collect(),
        None => (0..REVIEW_TIMES).map(|i| q.settings.frame_rate.snap(Tick((dur.0 as f64 * (i as f64 + 0.5) / REVIEW_TIMES as f64) as i64))).collect(),
    };
    let target = match p.get("target") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().filter(|x| *x > 0.0).ok_or_else(|| bad(REVIEW, "target: the wanted duration in seconds"))?),
    };
    // The sequence checks (gaps, black, flash frames, audio, captions, mid-word cuts).
    let mut sp = json!({});
    for k in ["from", "to", "loudness", "silenceSeconds", "shortClipFrames", "all"] {
        if let Some(v) = p.get(k) {
            sp[k] = v.clone();
        }
    }
    let (base, mut fixes) = sequence_checks(s, &sp)?;
    let mut issues: Vec<String> = base["findings"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let mut more: Vec<(Tick, String)> = vec![];
    let mut extra = FrameExtra::default();
    let frames = frame_lines(s, &q, seq_id, &times, &mut extra);
    // qc.sequence already reports bars/bands and small or fragment captions on a tall frame: one line each, not two
    let tall_frame = f64::from(q.settings.width.max(1)) / f64::from(q.settings.height.max(1)) < 0.8;
    let has_bars = issues.iter().any(|f| f.contains("black bars") || f.contains("black bands"));
    more.extend(extra.issues.drain(..).filter(|(_, f)| !(has_bars && f.contains("bars"))));
    for x in extra.fixes.drain(..) {
        if !has_bars && !fixes.iter().any(|y| y.id == x.id) {
            fixes.push(x);
        }
    }
    if !tall_frame {
        caption_findings(&q, &mut more, &mut fixes);
    }
    if let Some(want) = target {
        let have = secs(dur);
        if (have - want).abs() > (want * 0.05).max(1.0) {
            more.push((Tick::ZERO, format!("Sequence: {have:.1}s long, target {want:.0}s ({:+.1}s); tighten or extend the cut", have - want)));
        }
    }
    // Graphics: each one on screen checked by qc.motion (small, cut-off or overlapping text, contrast, safe zone).
    let mut graphics: Vec<(Tick, Tick, ItemId, String)> = q
        .video_tracks
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| &t.items)
        .filter(|c| c.enabled && is_graphic(s, c.item))
        .map(|c| (c.start, c.end(), c.item, c.name.clone()))
        .collect();
    graphics.sort_by_key(|g| g.0);
    let mut checked = std::collections::HashSet::new();
    for (a, _, item, name) in &graphics {
        if !s.project.podcast_graphics.contains_key(item) || !checked.insert(*item) || checked.len() > 8 {
            continue;
        }
        let Ok(r) = qc_motion(s, &json!({"item": item.0, "detail": true})) else { continue };
        // a made card (title, strap, end card) is meant to be mostly empty and fades in: those findings are for built frames
        let card = ["Title", "Lower third", "End card", "Intro", "Chapter"].iter().any(|k| name.starts_with(k));
        let detail: Vec<&Value> = r["detail"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| !(card && f["kind"] == "frame" && f["msg"].as_str().is_some_and(|m| m.contains("mostly empty") || m.contains("frame is dim"))))
            .collect();
        let code = s.project.item(*item).and_then(|i| i.metadata.get("capture.source")).map(|p| {
            let parts: Vec<&str> = p.trim_end_matches('/').rsplit('/').take(3).collect();
            parts.into_iter().rev().collect::<Vec<_>>().join("/")
        });
        if let Some(line) = graphic_fix(&detail, code.as_deref()) {
            more.push((*a, format!("graphic \"{name}\" @{:.2}s: {line}", secs(*a))));
        }
    }
    more.sort_by_key(|x| x.0);
    // The same problem at several times is one line: "@3.00s, 10.00s: ..." (bars in every frame of a clip).
    let mut merged: Vec<(String, Vec<String>)> = vec![];
    for (t, line) in more {
        let at = format!("@{:.2}s", secs(t));
        let key = line.replacen(&at, "@T", 1);
        match merged.iter_mut().find(|m| m.0 == key) {
            Some(m) => m.1.push(format!("{:.2}s", secs(t))),
            None => merged.push((key, vec![format!("{:.2}s", secs(t))])),
        }
    }
    issues.extend(merged.into_iter().map(|(k, ts)| k.replacen("@T", &format!("@{}", ts.join(", ")), 1)));

    // Finishing hints: what a viewer expects of a finished piece (advisory; not counted as issues).
    let mut finish: Vec<String> = vec![];
    let (fw, fh) = (q.settings.width.max(1), q.settings.height.max(1));
    let tall = f64::from(fw) / f64::from(fh) < 0.8;
    let on = |a: f64, b: f64| graphics.iter().any(|g| secs(g.0) < b && secs(g.1) > a);
    let d = secs(dur);
    if tall && d <= SHORT_MAX_SECS {
        if !on(0.0, 3.0_f64.min(d)) {
            finish.push(
                "no_hook_title: no title/hook text in the first 3 s; add a hook from 0 to 3 s (designed as code, placed with replay; large, upper third, clear of faces)"
                    .into(),
            );
        }
        if !on((d - 3.0).max(0.0), d) {
            finish.push("no_end_card: nothing on screen at the end; add an end card / call to action after the last word (designed as code, placed with replay), so no caption runs over it".into());
        }
    }
    let speakers: Vec<String> = q
        .audio_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter_map(|c| s.project.transcripts.get(&c.item))
        .flat_map(|t| t.speakers.iter().map(|sp| sp.name.clone()))
        .filter(|n| !n.is_empty() && !n.to_lowercase().starts_with("speaker"))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if !tall && d >= 60.0 && graphics.is_empty() {
        let who = if speakers.is_empty() { String::new() } else { format!(" ({} named in the transcript)", speakers.join(", ")) };
        finish.push(format!(
            "no_lower_third: no title card or lower thirds{who}; add a title at the start and a lower third when each speaker first talks (designed as code, placed with replay)"
        ));
    } else if !speakers.is_empty()
        && !issues.iter().any(|f| f.contains("never named on screen"))
        && !graphics.iter().any(|g| g.3.to_lowercase().contains("lower"))
        && graphics.len() < speakers.len()
    {
        finish.push(format!(
            "no_lower_third: {} named in the transcript but no lower third; add one when each first talks (designed as code, placed with replay)",
            speakers.join(", ")
        ));
    }
    // A revision that changed nothing on screen: compare with the last qc.review of this sequence.
    let edit = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        serde_json::to_string(&q).unwrap_or_default().hash(&mut h);
        h.finish()
    };
    let mem = review_memory(s);
    let before: Value = mem.as_ref().and_then(|m| std::fs::read(m).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
    let key = seq_id.0.to_string();
    if let Some(prev) = before.get(&key).filter(|v| v["edit"].as_u64() != Some(edit)) {
        let pt: Vec<f64> = prev["times"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        let pp: Vec<Vec<u8>> = prev["prints"].as_array().into_iter().flatten().map(|v| v.as_str().map(|s| s.bytes().collect()).unwrap_or_default()).collect();
        let mut same = vec![];
        let mut shared = 0;
        for (t, fp) in times.iter().zip(&extra.prints) {
            let Some(k) = pt.iter().position(|x| (x - secs(*t)).abs() < 0.001) else { continue };
            let Some(old) = pp.get(k).map(|o| unhex(o)).filter(|o| o.len() == fp.len()) else { continue };
            shared += 1;
            let diff = old.iter().zip(fp).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / fp.len().max(1) as f64;
            if diff < SAME_PICTURE {
                same.push(format!("{:.2}s", secs(*t)));
            }
        }
        if shared > 0 && same.len() == shared {
            finish.push(format!(
                "no_visible_change: the edit changed since the last qc.review but the picture at {} is the same; if the revision should show there, it did not (check the clip/graphic/caption you meant to change)",
                same.join(", ")
            ));
        }
    }
    if let Some(m) = mem.as_ref().filter(|_| with_frames) {
        let mut all = before;
        if !all.is_object() {
            all = json!({});
        }
        all[&key] = json!({"edit": edit, "times": times.iter().map(|t| secs(*t)).collect::<Vec<_>>(), "prints": extra.prints.iter().map(|p| hex(p)).collect::<Vec<_>>()});
        let _ = s.services.write_file(&m.to_string_lossy(), all.to_string().as_bytes());
    }

    // `look`: the few frames text cannot settle, each named, so one targeted still replaces a full sheet.
    let mut look: Vec<String> = base["look"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
    if tall
        && !assembly_media::faces::has_face_finder()
        && let Some(t) = times.iter().find(|t| footage_on_top(s, &q, **t).is_some())
    {
        look.push(format!("@{:.2}s: framing is not measured on this system (no face finder); look at this frame for the speaker's face", secs(*t)));
    }
    for (a, b, item, name) in graphics.iter().filter(|g| !s.project.podcast_graphics.contains_key(&g.2) || !checked.contains(&g.2)).take(3) {
        // a settled moment: 1 s in, or the middle of a shorter graphic
        let t = Tick(a.0 + ((b.0 - a.0) / 2).min(TICKS_PER_SECOND));
        if footage_at(s, &q, t) {
            look.push(format!("@{:.2}s: graphic \"{}\" (item {}) over footage: legibility not measured; look at this frame", secs(t), short(name), item.0));
        }
    }
    // optional polish: qc.sequence's (a face touching the edge, a one-word caption gap...) and the finishing hints
    let all = crate::commands::bool_p(p, "all") == Some(true);
    let mut optional: Vec<String> = match &base["optional"] {
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    };
    // a revision that changed nothing on screen is said plainly (not polish)
    let unchanged: Vec<String> = finish.iter().filter(|f| f.starts_with("no_visible_change")).cloned().collect();
    finish.retain(|f| !f.starts_with("no_visible_change"));
    let n_opt = base["optional"].as_u64().map_or(optional.len(), |n| n as usize) + finish.len();
    optional.extend(finish);
    let mut out = json!({"frames": frames, "issues": issues});
    if let Some(u) = unchanged.first() {
        out["note"] = json!(u);
    }
    if n_opt > 0 {
        out["optional"] = if all { json!(optional) } else { json!(n_opt) };
    }
    if !look.is_empty() {
        out["look"] = json!(look);
    }
    if let Some(sk) = base.get("skipped") {
        out["skipped"] = sk.clone();
    }
    // `sheet`: ONE small labelled contact sheet of the review times, written, not shown.
    if let Some(sv) = p.get("sheet").filter(|v| !v.is_null() && **v != Value::Bool(false)) {
        let want: Option<PathBuf> = match sv {
            Value::Bool(true) => None,
            Value::String(path) if path.to_lowercase().ends_with(".png") => Some(PathBuf::from(path)),
            _ => return Err(bad(REVIEW, "sheet: true (the Stills folder) or a .png path")),
        };
        let mut ep = json!({"times": times.iter().map(|t| secs(*t)).collect::<Vec<_>>(), "stills": false, "name": "review"});
        if let Some(c) = p.get("cell") {
            ep["cell"] = c.clone();
        }
        if let Some(w) = &want {
            let parent = w.parent().filter(|d| !d.as_os_str().is_empty()).ok_or_else(|| bad(REVIEW, "sheet: an absolute .png path"))?;
            ep["dir"] = json!(parent.to_string_lossy());
        }
        let r = export_stills(s, &ep)?;
        let mut path = r["sheet"]["path"].as_str().map(PathBuf::from).ok_or_else(|| EngineError::Other("no sheet".into()))?;
        if let Some(w) = want.filter(|w| w.file_name() != path.file_name()) {
            let dest = path.with_file_name(w.file_name().unwrap_or_default());
            std::fs::rename(&path, &dest).map_err(|e| bad(REVIEW, format!("{}: {e}", dest.display())))?;
            path = dest;
        }
        let px = &r["sheet"]["px"];
        out["sheet"] = json!({"path": path, "px": px, "note": "written, not shown; the verdict is the check. Open a still only for a frame `look` names"});
    }
    out["verdict"] = json!(verdict(&issues, n_opt, look.len(), all));
    Ok((out, fixes))
}

/// The one-line verdict: problems, how many one `qc.fix` call fixes, optional polish, and whether to open a still.
fn verdict(issues: &[String], optional: usize, look: usize, all: bool) -> String {
    let n = issues.len();
    // a finding inside a nested short is fixed there by the same call
    let auto = issues.iter().filter(|l| !line_ids(l).is_empty() || l.contains(NESTED_FIX)).count();
    let mut v = match (n, auto) {
        (0, _) => "ok: 0 problems".to_string(),
        (n, 0) => format!("{n} issue(s) to fix by hand"),
        (n, a) if a == n => format!("{n} issue(s), all fixed by one call: qc.fix"),
        (n, a) => format!("{n} issue(s): {a} fixed by one call (qc.fix), {} by hand", n - a),
    };
    if optional > 0 {
        v += &format!("; {optional} optional{}", if all { "" } else { " (all=true lists them)" });
    }
    v + &match look {
        0 => "; no still needed".to_string(),
        k => format!("; look at the {k} frame(s) in `look`, nothing else"),
    }
}

// ------------------------------------------------------------------ qc.fix

const FIX: &str = "qc.fix";
/// Said of a finding inside a nested sequence: qc.fix on this timeline fixes it in the nest.
const NESTED_FIX: &str = "qc.fix here fixes it there";

/// What qc.fix works on: the sequence and the sequences nested on it (each checked and fixed in place). A review
/// timeline (only nested pieces on it) is not checked itself: its findings are its pieces'.
fn fix_targets(s: &Session, top: ItemId) -> Vec<ItemId> {
    let Some(q) = s.project.sequence(top) else { return vec![top] };
    let clips: Vec<&TrackItem> = q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).filter(|c| c.enabled).collect();
    let nests: Vec<ItemId> = clips.iter().filter(|c| s.project.sequence(c.item).is_some()).map(|c| c.item).fold(vec![], |mut v, i| {
        if !v.contains(&i) {
            v.push(i);
        }
        v
    });
    let review = nests.len() >= 2
        && clips.iter().all(|c| {
            s.project.sequence(c.item).is_some()
                || matches!(s.project.item(c.item).map(|i| &i.kind), Some(assembly_project::ItemKind::Media(m)) if m.info.kind == assembly_media::MediaKind::Synthetic)
        });
    if review { nests } else { std::iter::once(top).chain(nests).collect() }
}

/// Where qc.fix keeps each sequence's last check: next to the saved project.
fn fix_memory(s: &Session) -> Option<PathBuf> {
    s.path.as_deref().and_then(|p| Path::new(p).parent()).map(|d| d.join(".qc-fix.json"))
}

/// Every sequence `seq` shows, itself included: nested sequences (and a subclip's parent) followed through.
fn shown_sequences(p: &assembly_project::Project, seq: ItemId) -> std::collections::BTreeSet<ItemId> {
    use assembly_project::ItemKind;
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = vec![seq];
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(q) = p.sequence(id) else { continue };
        for c in q.video_tracks.iter().chain(&q.audio_tracks).flat_map(|t| &t.items) {
            let mut item = c.item;
            // a subclip of a subclip ...: a few steps at most
            for _ in 0..8 {
                match p.item(item).map(|i| &i.kind) {
                    Some(ItemKind::Sequence(_)) => todo.push(item),
                    Some(ItemKind::Subclip { parent, .. }) => {
                        item = *parent;
                        continue;
                    }
                    _ => {}
                }
                break;
            }
        }
    }
    seen
}

fn feed<T: serde::Serialize + ?Sized>(h: &mut std::collections::hash_map::DefaultHasher, v: &T) {
    use std::hash::Hash;
    serde_json::to_vec(v).unwrap_or_default().hash(h);
}

/// Everything a qc.fix check of `seq` reads, as one number: the whole project (every item, transcript, graphic
/// and setting) except the sequences `seq` does not show and the agent's notes, the size and date of each media
/// file, whether a sound analysis is on disk for the media it plays, the face finder and this exact engine
/// binary. Equal numbers = the same check, so a sequence nothing touched is not checked again (a review
/// timeline's other shorts after one short changed).
fn check_key(s: &Session, seq: ItemId) -> u64 {
    use assembly_project::{ItemKind, MediaRef};
    use std::hash::{Hash, Hasher};
    let p = &*s.project;
    let shown = shown_sequences(p, seq);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let exe = std::env::current_exe().ok().and_then(|e| std::fs::metadata(e).ok()).map(|m| (m.len(), m.modified().ok()));
    format!("{} {exe:?} {} {}", seq.0, assembly_media::faces::has_face_finder(), crate::ASSEMBLY_BUILD_ID).hash(&mut h);
    feed(&mut h, &p.settings);
    feed(&mut h, &p.luts);
    feed(&mut h, &p.review_rules);
    feed(&mut h, &p.transcripts);
    feed(&mut h, &p.source_graphics);
    feed(&mut h, &p.podcast_graphics);
    feed(&mut h, &p.podcast_episodes);
    feed(&mut h, &p.stabilizer);
    for (id, item) in &p.items {
        if matches!(item.kind, ItemKind::Sequence(_)) && !shown.contains(id) {
            continue;
        }
        feed(&mut h, &(id, item));
        if let ItemKind::Media(m) = &item.kind
            && let MediaRef::File { path } = &m.media
        {
            format!("{:?}", std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()))).hash(&mut h);
        }
    }
    let heard: std::collections::BTreeSet<ItemId> =
        shown.iter().filter_map(|id| p.sequence(*id)).flat_map(|q| q.audio_tracks.iter().flat_map(|t| &t.items).map(|c| c.item)).collect();
    for item in heard {
        (item.0, crate::audio_analysis::cached_for_item(s, item).is_some()).hash(&mut h);
    }
    h.finish()
}

type Check = (Vec<String>, Vec<String>, usize, Vec<Fix>);

/// The check qc.fix stored for `seq` under `key`, if it is still that one.
fn remembered_check(file: &Path, seq: ItemId, key: &str) -> Option<Check> {
    let all: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let e = all.get(seq.0.to_string()).filter(|e| e["key"] == key)?;
    let strs = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>());
    let mut fixes = vec![];
    for f in e["fixes"].as_array()? {
        let mut steps = vec![];
        for st in f["steps"].as_array()? {
            let cmd = crate::find_command(st.get(0)?.as_str()?)?.id;
            steps.push((cmd, st.get(1)?.clone()));
        }
        fixes.push(Fix { id: f["id"].as_str()?.to_string(), what: f["what"].as_str()?.to_string(), steps, optional: f["optional"].as_bool()? });
    }
    Some((strs(&e["issues"])?, strs(&e["look"])?, e["optional"].as_u64()? as usize, fixes))
}

fn remember_check(s: &Session, file: &Path, seq: ItemId, key: &str, c: &Check) {
    let mut all: Value = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let fixes: Vec<Value> =
        c.3.iter()
            .map(|f| json!({"id": f.id, "what": f.what, "optional": f.optional, "steps": f.steps.iter().map(|(cmd, p)| json!([cmd, p])).collect::<Vec<_>>()}))
            .collect();
    all[seq.0.to_string()] = json!({"key": key, "issues": c.0, "look": c.1, "optional": c.2, "fixes": fixes});
    let _ = s.services.write_file(&file.to_string_lossy(), all.to_string().as_bytes());
}

/// One target's check for qc.fix: its issue lines, look lines, optional count and fixes. A saved project keeps
/// each sequence's last check (`.qc-fix.json` next to it, under `check_key`): a sequence nothing changed since
/// is not checked again.
fn fix_check(s: &mut Session, seq: ItemId, top: ItemId) -> Result<Check> {
    let memory = fix_memory(s).map(|f| (f, format!("{:016x}", check_key(s, seq))));
    if let Some(c) = memory.as_ref().and_then(|(f, k)| remembered_check(f, seq, k)) {
        return Ok(c);
    }
    s.state.active_sequence = Some(seq);
    let r = review_checks(s, &json!({}), false);
    s.state.active_sequence = Some(top);
    let (v, fixes) = r?;
    let lines = |k: &str| v[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>();
    let c = (lines("issues"), lines("look"), v["optional"].as_u64().unwrap_or(0) as usize, fixes);
    if let Some((f, k)) = &memory {
        remember_check(s, f, seq, k, &c);
    }
    Ok(c)
}

/// `qc.fix`: run the review checks and make their fixes in ONE undo step: every must-fix fix (default), the named
/// `ids`, plus optional ones with `optional`. On a review timeline the nested shorts are checked and fixed. A second
/// round fixes what the first revealed (a face to centre after a zoom). The reply: what changed, what failed, what
/// is left after a re-check of what changed, and the verdict ("fixed 3, 0 left; no still needed").
fn qc_fix(s: &mut Session, p: &Value) -> Result<Value> {
    let top = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let ids: Option<Vec<String>> = match p.get("ids") {
        None | Some(Value::Null) => None,
        Some(Value::String(a)) if a == "all" => None,
        Some(Value::Array(a)) => Some(a.iter().filter_map(|x| x.as_str().map(String::from)).collect()),
        Some(Value::String(one)) => Some(vec![one.clone()]),
        _ => return Err(bad(FIX, "ids: [\"face-518\", \"fill-31\"] (the [ids] qc.review shows) or \"all\"")),
    };
    let with_opt = crate::commands::bool_p(p, "optional") == Some(true);
    let targets = fix_targets(s, top);
    let (mut done, mut failed, mut tried): (Vec<String>, Vec<String>, Vec<String>) = (vec![], vec![], vec![]);
    // per target: the latest check (issues, look, optional) and whether it changed since
    let mut state: Vec<(ItemId, (Vec<String>, Vec<String>, usize), bool)> = vec![];
    let result = (|| -> Result<()> {
        for round in 0..2 {
            for seq in &targets {
                let changed_before = state.iter().find(|x| x.0 == *seq).is_none_or(|x| x.2);
                if round > 0 && !changed_before {
                    continue;
                }
                let old = s.project.sequence(*seq).map(|q| q.duration()).unwrap_or_default();
                let (issues, look, optional, fixes) = fix_check(s, *seq, top)?;
                let mut made = false;
                s.state.active_sequence = Some(*seq);
                for x in fixes {
                    let wanted = match &ids {
                        Some(v) => v.contains(&x.id),
                        None => !x.optional || with_opt,
                    };
                    if !wanted || tried.contains(&x.id) {
                        continue;
                    }
                    tried.push(x.id.clone());
                    let at = if targets.len() > 1 {
                        format!(" ({})", short(&s.project.item(*seq).map(|i| i.name.clone()).unwrap_or_default()))
                    } else {
                        String::new()
                    };
                    match x.steps.iter().try_for_each(|(cmd, params)| s.execute(cmd, params.clone()).map(|_| ())) {
                        Ok(()) => {
                            done.push(format!("{}: {}{at}", x.id, x.what));
                            made = true;
                        }
                        Err(e) => failed.push(format!("{}: {e}", x.id)),
                    }
                }
                s.state.active_sequence = Some(top);
                if made && *seq != top {
                    let _ = crate::job_commands::follow_short_edit(s, *seq, old);
                }
                state.retain(|x| x.0 != *seq);
                state.push((*seq, (issues, look, optional), made));
            }
            // named ids are made once; "everything" gets one more round for what the first revealed
            if ids.is_some() || !state.iter().any(|x| x.2) {
                break;
            }
        }
        // the re-check: only what the last round changed
        for (seq, last, changed) in state.iter_mut().filter(|x| x.2) {
            let (issues, look, optional, _) = fix_check(s, *seq, top)?;
            *last = (issues, look, optional);
            *changed = false;
        }
        Ok(())
    })();
    s.state.active_sequence = Some(top);
    result?;
    if let Some(v) = &ids {
        for id in v.iter().filter(|id| !tried.contains(id)) {
            failed.push(format!("{id}: no such fix now (qc.review lists the current [ids])"));
        }
    }
    let (mut left, mut look, mut optional) = (vec![], vec![], 0);
    for (_, (issues, l, o), _) in &state {
        left.extend(issues.iter().cloned());
        look.extend(l.iter().cloned());
        optional += o;
    }
    left.dedup();
    look.dedup();
    let rest = verdict(&left, optional, look.len(), false);
    let failed_n = if failed.is_empty() { String::new() } else { format!(", {} failed", failed.len()) };
    let v = match rest.strip_prefix("ok: 0 problems") {
        Some(tail) => format!("fixed {}{failed_n}, 0 left{tail}", done.len()),
        None => format!("fixed {}{failed_n}, {} left: {rest}", done.len(), left.len()),
    };
    let mut out = json!({"fixed": done, "verdict": v});
    if !failed.is_empty() {
        out["failed"] = json!(failed);
    }
    if !left.is_empty() {
        out["left"] = json!(left);
    }
    if !look.is_empty() {
        out["look"] = json!(look);
    }
    Ok(out)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &[u8]) -> Vec<u8> {
    s.chunks_exact(2).filter_map(|c| std::str::from_utf8(c).ok().and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: STILLS,
            label: "Export Stills",
            menu: &[],
            shortcut: None,
            params: "{times?: [seconds], markers?: true|text (every sequence marker, or those whose name matches), sequences?: [sequence ids] (the same times of each, one sheet row per sequence; default the active one), size? still width px (480), sheet? bool (true: one contact sheet too), stills? bool (false: write only the contact sheet, one file; returns sheet.path and times), inline? bool (in-app Chat: the contact sheet comes back as one image and nothing is written), name? file prefix, dir? output folder (relative to the project folder, or absolute; inside an approved folder), pattern? still file name like \"t{s:05.1f}.png\" ({s} seconds, {i} number, {seq} sequence row, {name}), again? true (redo this sequence's stills request saved in the project, or its rebuilt predecessor's: the one with dir if given, else the delivered one (most, then biggest stills); given keys override it, given times are added), changed? true (only re-render stills whose picture changed since they were written; the others are kept, the sheet shows the changed ones), pastEnd? \"last\" (a time past the end gets the last frame under its own name; default skip), cutlist? folder (also write cutlist.json + deliverable.json there: every source piece {start_s,end_s,source,in_s,out_s,track,audio,layout?})} program stills of the active sequence, in one call; without inline: PNGs plus a contact sheet in <project folder>/Stills (or dir), returns paths only and `files` (names and sizes read back from disk)",
            enabled: has_seq,
            run: export_stills,
            journal: false,
        },
        CommandSpec {
            id: "qc.motion",
            label: "Check Motion Graphic",
            menu: &[],
            shortcut: None,
            params: "{item? selected graphic, times?: [composition seconds], markers?: true|text (time against these sequence markers too), safe?: \"title\"|\"short\" (title: 10% in from each edge; short: clear of 9:16 app UI, top 14% bottom 25% right 14% left 6%, small non-text layers too; default short for a portrait graphic), compact?: true (at most 20 findings, no fix hints), detail?: true (adds `detail`: the numbers behind each finding: kind, px to move in, sides, contrast), layout?: true (adds `layout`: what is on screen at `times` or 3 spread moments, one line each `@t: Name [x,y wxh] opacity% \"text\"; ...`, top first: placement checks and a revision's before-picture in text)} checks a native motion graphic; findings: one line each, `layer @composition time: problem; fix` (judged where each layer settles: entrances, exits and crossfades are not findings; off-frame/cut off/outside the safe zone, text boxes too small (hidden lines), small or overlapping text, low contrast against the program frame, never-visible layers, keys outside layer time, blank/near-black frames, cues missed by a few frames); only the part of the composition the clip plays; clipStart = sequence time of composition 0",
            enabled: always,
            run: qc_motion,
            journal: false,
        },
        CommandSpec {
            id: "qc.sequence",
            label: "Check Sequence",
            menu: &[],
            shortcut: None,
            params: "{from? seconds, to? seconds, loudness?: online|youtube|podcast|broadcast|LUFS number|false (also checks integrated loudness against: online -14 +-2, youtube -14, podcast -16, broadcast -23, a number +-1 LU; and true peak over -1 dBTP; off by default), compact?: true (at most 20 findings, no fix hints), times?: [seconds] (adds `frames`: what is on screen at each time as one line, top first: `@t: V2 \"name\" src 5.00s [x,y wxh] fills frame|bars top/bottom opacity fx ...; C1 \"caption\" [box] in the app UI zone (bottom); program frame is black`: check an edit in text instead of stills), silenceSeconds? (2), shortClipFrames? (6; 0 = off), all?: true (list the optional polish lines too; default only their count)} checks the active sequence; findings: must-fix lines, `[fix id] track/clip @seconds: problem; fix` (`qc.fix` makes every [id] fix in one call), plus `optional`: the count of polish lines (a face touching the edge, 1-2 uncaptioned words, a caption a little off its word) (black and frozen frames, gaps, flash frames (video clips under shortClipFrames), captions in the 9:16 app UI zone, overlapping clips, audio clipping and silence, loudness and true peak (with `loudness`), overlapping captions, captions starting off their spoken word, speech with no caption on a captioned edit, cuts in the middle of a word, and on a tall frame the speaker's face cut off or near the edge, with the Position that centres it (the system's face finder; frames lines then say where the face sits)); `look`: frames text can't settle (no face in the crop while the source's speaker is beside it: a cut-away on purpose?); `skipped` names checks that could not run (no transcript)",
            enabled: has_seq,
            run: qc_sequence,
            journal: false,
        },
        CommandSpec {
            id: FIX,
            label: "Fix Check Findings",
            menu: &[],
            shortcut: None,
            params: "{ids?: [\"face-518\", ...] | \"all\" (default: every must-fix finding with a fix), optional?: true (also the optional polish)} makes qc.review's fixes in ONE undo step (on a review timeline, the nested shorts' too): faces centred, letterboxed clips filled, captions moved/sized/retimed/added, mid-word cuts moved to the word edge, limiter/loudness; then re-checks. Reply: `fixed` (each change in words), `failed`, `left` (issues still open), `look`, `verdict` (\"fixed 3, 0 left; no still needed\")",
            enabled: has_seq,
            run: qc_fix,
            journal: true,
        },
        CommandSpec {
            id: REVIEW,
            label: "Review Sequence",
            menu: &[],
            shortcut: None,
            params: "{times?: [seconds] (default 6 spread moments), target?: seconds (wanted duration), fix?: true|[ids] (make the fixes now: same as qc.fix), all?: true (list the optional lines), sheet?: true|\"/abs/review.png\" (ONE small contact sheet of the times, written not shown), cell?: sheet cell px (320), from?, to?, loudness?, silenceSeconds?, shortClipFrames? (as qc.sequence)} everything a check by eye looks at, as text: `frames` (what is on screen at each time: clips, face, fill, captions, graphics), `issues` (must-fix: qc.sequence findings plus footage letterboxing, tiny captions, graphics as ONE line each with ONE fix in its code, duration vs target; `[id]` = qc.fix makes it), `optional` (count of polish: hook/end card/lower third hints, a face touching the edge...; `all` lists them), `note` (a revision that changed nothing on screen), `look` (only frames text can't settle), `verdict`: problems, how many one qc.fix call fixes, `no still needed` or which frames to open",
            enabled: has_seq,
            run: qc_review,
            journal: false,
        },
    ]
}
