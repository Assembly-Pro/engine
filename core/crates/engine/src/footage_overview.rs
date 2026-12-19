//! `footage.log`: one compact, text-only log of a set of clips, to plan an edit from before
//! touching the timeline (docs/transcripts.md).
//!
//! Per clip: duration, size and orientation, audio level, what is said (from a transcript attached
//! to the item or given as a file: Deepgram, sentence/token or word lists), stretches without
//! speech (marked silent or not from the audio), shot changes (sampled pictures, short clips by
//! default), and across all clips the lines said more than once (likely retakes) with a best-take
//! hint. All local and headless: no helper, no model, nothing written next to the media.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use assembly_media::{FrameRequest, MediaKind};
use assembly_project::ItemId;
use assembly_render::scene::{SceneDetector, SceneOptions};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session};

const CMD: &str = "footage.log";
/// Audio level windows.
const WIN: f64 = 0.1;
/// A window under this RMS is silent.
const SILENT_DB: f32 = -45.0;
/// Pictures compared per second for shot changes.
const SHOT_FPS: f64 = 2.0;
pub(crate) const FILLERS: &[&str] = &["um", "uh", "erm", "uhm", "hmm", "mm", "ah"];

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Footage Log",
        menu: &[],
        shortcut: None,
        params: r#"{"items":[itemId]? (neither items nor paths: every media item),"paths":[str]? (files or folders; imported first),"transcripts":str (a .json for every clip, or a folder of <clip name>.json)|{"<clip file name or stem>":"t.json"}? (else the item's attached transcript),"detail":"short"|"full"?,"minGap":f64? (seconds, default 2),"shots":bool? (picture changes; decodes the video; default false; stops after 90 s and says how far it read),"start","end":media seconds? (the shots' range)} -> {log:[lines], clips, seconds}"#,
        enabled: always,
        run,
        journal: false,
    }]
}

/// One transcript word, media seconds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct W {
    pub text: String,
    pub s: f64,
    pub e: f64,
    pub sp: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Tr {
    pub words: Vec<W>,
    pub speakers: Vec<String>,
}

impl Tr {
    fn speaker(&self, i: Option<usize>) -> String {
        match i {
            Some(i) => self.speakers.get(i).cloned().unwrap_or_else(|| format!("S{i}")),
            None => "?".into(),
        }
    }
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite())
}

/// Speaker labels as found (numbers or names) to indices.
#[derive(Default)]
struct Speakers {
    names: Vec<String>,
}
impl Speakers {
    fn of(&mut self, v: &Value) -> Option<usize> {
        let name = match v {
            Value::Number(n) => format!("S{}", n.as_u64()?),
            Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return None,
        };
        Some(self.names.iter().position(|n| *n == name).unwrap_or_else(|| {
            self.names.push(name);
            self.names.len() - 1
        }))
    }
}

/// A transcript file's words: Deepgram (`words` or `results.channels[0].alternatives[0].words`),
/// `sentences[].tokens[]`, Whisper-style `segments[].words`, or the engine's `transcript.set` shape
/// (`words` with `text` and tick times, `speakers` [{name}]).
pub(crate) fn parse_transcript(v: &Value) -> std::result::Result<Tr, String> {
    let mut sp = Speakers::default();
    let mut words = Vec::new();
    let word = |w: &Value, sp: &mut Speakers, fallback: Option<usize>| -> Option<W> {
        let text = ["punctuated_word", "word", "text"].iter().find_map(|k| w.get(*k).and_then(Value::as_str))?.trim().to_string();
        let (s, e) = (num(w, "start")?, num(w, "end")?);
        let speaker = w.get("speaker").and_then(|x| sp.of(x)).or(fallback);
        (!text.is_empty()).then_some(W { text, s, e: e.max(s), sp: speaker })
    };
    let dg = &v["results"]["channels"][0]["alternatives"][0]["words"];
    if let Some(a) = v["words"].as_array().or(dg.as_array()) {
        // engine transcripts carry speaker names in order and tick times
        if let Some(names) = v["speakers"].as_array() {
            sp.names = names.iter().enumerate().map(|(i, n)| n["name"].as_str().or(n.as_str()).map(str::to_string).unwrap_or(format!("S{i}"))).collect();
        }
        let engine = v["speakers"].is_array();
        for w in a {
            let mut x = if engine {
                let speaker = w["speaker"].as_u64().map(|i| i as usize);
                word(&json!({"text": w["text"], "start": w["start"], "end": w["end"]}), &mut sp, speaker)
            } else {
                word(w, &mut sp, None)
            };
            if let Some(x) = x.as_mut()
                && x.e > 1.0e6
            {
                x.s /= TICKS_PER_SECOND as f64;
                x.e /= TICKS_PER_SECOND as f64;
            }
            words.extend(x);
        }
    } else if let Some(a) = v["sentences"].as_array() {
        for st in a {
            let speaker = st.get("speaker").and_then(|x| sp.of(x));
            for t in st["tokens"].as_array().into_iter().flatten() {
                words.extend(word(t, &mut sp, speaker));
            }
        }
    } else if let Some(a) = v["segments"].as_array() {
        for seg in a {
            let speaker = seg.get("speaker").and_then(|x| sp.of(x));
            match seg["words"].as_array() {
                Some(ws) => ws.iter().for_each(|w| words.extend(word(w, &mut sp, speaker))),
                None => {
                    // no word times: spread the segment's words evenly
                    let (s, e) = (num(seg, "start").unwrap_or(0.0), num(seg, "end").unwrap_or(0.0));
                    let toks: Vec<&str> = seg["text"].as_str().unwrap_or("").split_whitespace().collect();
                    let d = (e - s).max(0.0) / toks.len().max(1) as f64;
                    for (i, t) in toks.iter().enumerate() {
                        words.push(W { text: (*t).into(), s: s + d * i as f64, e: s + d * (i + 1) as f64, sp: speaker });
                    }
                }
            }
        }
    } else {
        return Err("no `words`, `sentences` or `segments` in the transcript".into());
    }
    words.sort_by(|a, b| a.s.total_cmp(&b.s));
    Ok(Tr { words, speakers: sp.names })
}

pub(crate) fn from_project(t: &assembly_project::Transcript) -> Tr {
    Tr {
        words: t.words.iter().map(|w| W { text: w.text.clone(), s: w.start.seconds(), e: w.end.seconds(), sp: w.speaker.map(|i| i as usize) }).collect(),
        speakers: t.speakers.iter().map(|s| s.name.clone()).collect(),
    }
}

pub(crate) fn norm(t: &str) -> String {
    t.chars().filter(|c| c.is_alphanumeric() || *c == '\'').flat_map(char::to_lowercase).collect()
}

/// A sentence: words `a..b` of a transcript.
#[derive(Clone, Debug)]
pub(crate) struct Sent {
    pub a: usize,
    pub b: usize,
    pub s: f64,
    pub e: f64,
    pub sp: Option<usize>,
    pub norm: Vec<String>,
}

/// Split at sentence punctuation, a speaker change, a pause over 1 s, or 40 words.
pub(crate) fn sentences(w: &[W]) -> Vec<Sent> {
    let mut out = Vec::new();
    let mut a = 0;
    for i in 0..w.len() {
        let last = w[i].text.trim_end_matches(['"', '\'', ')']);
        let end = i + 1 == w.len() || last.ends_with(['.', '?', '!']) || w[i + 1].sp != w[i].sp || w[i + 1].s - w[i].e > 1.0 || i + 1 - a >= 40;
        if end {
            let norm: Vec<String> = w[a..=i].iter().map(|x| norm(&x.text)).filter(|x| !x.is_empty()).collect();
            out.push(Sent { a, b: i + 1, s: w[a].s, e: w[i].e, sp: w[a].sp, norm });
            a = i + 1;
        }
    }
    out
}

fn lcs(a: &[String], b: &[String]) -> usize {
    let mut prev = vec![0usize; b.len() + 1];
    for x in a {
        let mut cur = vec![0usize; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y { prev[j] + 1 } else { prev[j + 1].max(cur[j]) };
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Two sentences (4+ words) say the same line: mostly the same words in order, or one is a false start
/// of the other (5+ words, the same first four; "as you can see." alone is no false start).
pub(crate) fn same_line(a: &[String], b: &[String]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if short.len() < 4 {
        return false;
    }
    let (short, long) = (&short[..short.len().min(60)], &long[..long.len().min(60)]);
    let l = lcs(short, long) as f64;
    l / long.len() as f64 >= 0.75 || (short.len() >= 5 && short[..4] == long[..4] && l / short.len() as f64 >= 0.9)
}

/// Groups of sentence keys `(transcript, sentence)` that say the same line. Sentences of one
/// transcript count only when within `window` seconds of each other (a retake follows its take).
pub(crate) fn retakes(all: &[Vec<Sent>], window: f64) -> Vec<Vec<(usize, usize)>> {
    let keys: Vec<(usize, usize)> =
        all.iter().enumerate().flat_map(|(t, ss)| (0..ss.len()).map(move |i| (t, i))).filter(|&(t, i)| all[t][i].norm.len() >= 4).collect();
    let mut parent: Vec<usize> = (0..keys.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for x in 0..keys.len() {
        for y in x + 1..keys.len() {
            let ((ta, ia), (tb, ib)) = (keys[x], keys[y]);
            let (a, b) = (&all[ta][ia], &all[tb][ib]);
            if ta == tb && (b.s - a.e).abs() > window {
                continue;
            }
            if same_line(&a.norm, &b.norm) {
                let (rx, ry) = (root(&mut parent, x), root(&mut parent, y));
                parent[ry] = rx;
            }
        }
    }
    let mut groups: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for i in 0..keys.len() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(keys[i]);
    }
    let mut g: Vec<Vec<(usize, usize)>> = groups.into_values().filter(|v| v.len() > 1).collect();
    g.iter_mut().for_each(|v| v.sort());
    g.sort();
    g
}

/// The take to use: among the complete ones (at least 90% of the longest), the fewest fillers, then the last.
pub(crate) fn best_take(takes: &[&Sent]) -> usize {
    let fillers = |t: &Sent| t.norm.iter().filter(|w| FILLERS.contains(&w.as_str())).count();
    let len = |t: &Sent| t.norm.len() - fillers(t);
    let max = takes.iter().map(|t| len(t)).max().unwrap_or(0);
    (0..takes.len())
        .filter(|&i| len(takes[i]) * 10 >= max * 9)
        .min_by_key(|&i| (fillers(takes[i]), std::cmp::Reverse(i)))
        .unwrap_or(takes.len().saturating_sub(1))
}

/// Stretches of at least `min` seconds with no word in `0..dur`.
pub(crate) fn speech_gaps(w: &[W], dur: f64, min: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut t = 0.0f64;
    for x in w {
        if x.s - t >= min {
            out.push((t, x.s));
        }
        t = t.max(x.e);
    }
    if dur - t >= min {
        out.push((t, dur));
    }
    out
}

/// Runs of at least `min` seconds of windows under `SILENT_DB`.
pub(crate) fn quiet_runs(db: &[f32], min: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, d) in db.iter().chain(std::iter::once(&0.0)).enumerate() {
        match (start, *d < SILENT_DB) {
            (None, true) => start = Some(i),
            (Some(a), false) => {
                if (i - a) as f64 * WIN >= min {
                    out.push((a as f64 * WIN, i as f64 * WIN));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn ts(s: f64) -> String {
    let s = s.max(0.0);
    let m = (s / 60.0).floor();
    let r = s - m * 60.0;
    if m >= 60.0 { format!("{}:{:02}:{:04.1}", (m / 60.0).floor(), m as u64 % 60, r) } else { format!("{}:{:04.1}", m, r) }
}

fn mean_db(db: &[f32], a: f64, b: f64) -> Option<f32> {
    let (i, j) = (((a / WIN) as usize).min(db.len()), ((b / WIN).ceil() as usize).min(db.len()));
    (j > i).then(|| {
        let p: f64 = db[i..j].iter().map(|d| 10f64.powf(f64::from(*d) / 10.0)).sum::<f64>() / (j - i) as f64;
        (10.0 * p.max(1e-12).log10()) as f32
    })
}

/// RMS level (dBFS) per `WIN` seconds, channels mixed.
fn audio_levels(src: &dyn assembly_media::MediaSource, dur: f64) -> Vec<f32> {
    let Some(a) = src.info().audio.as_ref() else { return vec![] };
    let sr = a.sample_rate.max(1);
    let win = ((f64::from(sr) * WIN) as usize).max(1);
    let total = (dur * f64::from(sr)) as i64;
    let mut out = Vec::with_capacity((dur / WIN) as usize + 1);
    let mut pos = 0i64;
    while pos < total {
        let n = (total - pos).min(i64::from(sr) * 20) as usize;
        let Ok(buf) = src.audio(pos, n, sr) else { break };
        let mut i = 0;
        while i < n {
            let j = (i + win).min(n);
            let (mut sq, mut c) = (0f64, 0usize);
            for ch in &buf.channels {
                for &x in ch.get(i..j).unwrap_or_default() {
                    sq += f64::from(x * x);
                    c += 1;
                }
            }
            out.push(if c == 0 || sq <= 0.0 { -120.0 } else { (10.0 * (sq / c as f64).log10()) as f32 });
            i = j;
        }
        pos += n as i64;
    }
    out
}

/// Reading pictures for shot changes stops after this long (a 4K hour is a slow read): the reply says how far it got.
const SHOT_BUDGET_S: f64 = 90.0;
/// Shot-change pictures are compared this wide (a source may hand back its whole picture whatever the scale asked).
const SHOT_W: u32 = 128;

/// Picture changes between media seconds `a` and `b` ([`SHOT_FPS`] pictures a second at [`SHOT_W`] px), in media
/// seconds, and the second the read got to: `b`, or less when `deadline` came first (a partial answer).
pub(crate) fn shot_changes(src: &dyn assembly_media::MediaSource, a: f64, b: f64, deadline: web_time::Instant) -> std::result::Result<(Vec<f64>, f64), String> {
    let Some(v) = src.info().video.as_ref() else { return Ok((vec![], b)) };
    let scale = (f64::from(SHOT_W) / f64::from(v.width.max(v.height).max(1))).min(1.0) as f32;
    let n = ((b - a).max(0.0) * SHOT_FPS).floor() as usize;
    let mut det = SceneDetector::new();
    let mut read = 0;
    for k in 0..n {
        if web_time::Instant::now() >= deadline {
            break;
        }
        let f = src.video_frame(FrameRequest { time: Tick::from_seconds_f64(a + k as f64 / SHOT_FPS), scale }).map_err(|e| e.to_string())?;
        let max_w = (f64::from(SHOT_W) * f64::from(f.width) / f64::from(f.width.max(f.height).max(1))).round().max(1.0) as u32;
        let (rgba, w, h) = crate::source_facts::shrink(&f.to_rgba8(), f.width, f.height, max_w);
        det.push_rgba(&rgba, w as usize, h as usize);
        read = k + 1;
    }
    let to = if read == n { b } else { a + read as f64 / SHOT_FPS };
    Ok((det.cuts(&SceneOptions { sensitivity: 50.0, min_shot_frames: 2 }).into_iter().map(|i| a + i as f64 / SHOT_FPS).collect(), to))
}

fn clip_text(w: &[W], max: usize) -> String {
    let n = w.len();
    let words: Vec<&str> = w.iter().map(|x| x.text.as_str()).collect();
    if n <= max { words.join(" ") } else { format!("{} ... {} ({n} words)", words[..max * 2 / 3].join(" "), words[n - max / 3..].join(" ")) }
}

fn list(xs: &[String], cap: usize) -> String {
    if xs.len() <= cap { xs.join(", ") } else { format!("{}, +{} more", xs[..cap].join(", "), xs.len() - cap) }
}

struct Clip {
    item: ItemId,
    dur: f64,
    kind: MediaKind,
    header: String,
    db: Vec<f32>,
    tr: Option<usize>,
}

pub(crate) fn transcript_for(spec: &Value, name: &str, path: &str) -> Option<PathBuf> {
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    match spec {
        Value::String(p) => {
            let p = PathBuf::from(p);
            if p.is_dir() { Some(p.join(format!("{stem}.json"))).filter(|f| f.is_file()) } else { Some(p) }
        }
        Value::Object(m) => [name, stem, path].iter().find_map(|k| m.get(*k)).and_then(Value::as_str).map(PathBuf::from),
        _ => None,
    }
}

/// The transcript the app's own footage analysis (`footage.deepAnalysis` / the quick pass) wrote
/// for the clip at `path`: `<data>/footage-analysis/<folder>-<hash>/cam-transcripts/<stem>.json`.
/// Lets a rough cut use the analysis the user already ran without naming its folder.
pub(crate) fn analysis_transcript(path: &str, name: &str) -> Option<PathBuf> {
    let folder = Path::new(path).parent()?;
    let env = crate::workflow::footage_log::Environment::configured().ok()?;
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let canonical = std::fs::canonicalize(folder).ok();
    [Some(folder.to_path_buf()), canonical]
        .into_iter()
        .flatten()
        .map(|f| crate::workflow::footage_log::work_dir(&env, &f).join("cam-transcripts").join(format!("{stem}.json")))
        .find(|f| f.is_file())
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let t0 = web_time::Instant::now();
    let full = match p.get("detail").and_then(Value::as_str) {
        None | Some("short") => false,
        Some("full") => true,
        Some(o) => return Err(bad(CMD, format!("detail `{o}`: short or full"))),
    };
    let min_gap = p.get("minGap").and_then(Value::as_f64).unwrap_or(2.0).max(0.3);
    let mut ids: Vec<ItemId> = p.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64).map(ItemId).collect();
    if let Some(paths) = p.get("paths").and_then(Value::as_array) {
        let abs: Vec<String> = paths
            .iter()
            .filter_map(Value::as_str)
            .map(|x| std::fs::canonicalize(x).map(|c| c.to_string_lossy().into_owned()).unwrap_or_else(|_| x.to_string()))
            .collect();
        if !abs.is_empty() {
            let r = s.execute("file.import", json!({"paths": abs}))?;
            ids.extend(r["items"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(ItemId));
            if let Some(e) = r["errors"].as_array().filter(|e| !e.is_empty()) {
                return Err(bad(CMD, format!("could not import: {}", Value::Array(e.clone()))));
            }
        }
    }
    // neither given: every media item of the project (agents call it bare after importing)
    if p.get("items").is_none() && p.get("paths").is_none() {
        ids = s.project.items.values().filter(|i| i.as_media().is_some()).map(|i| i.id).collect();
    }
    if ids.is_empty() {
        return Err(bad(CMD, "give `items` (media item ids) or `paths` (files or folders); the project has no media to log"));
    }
    let spec = p.get("transcripts").cloned().unwrap_or(Value::Null);
    let mut trs: Vec<(String, Tr)> = Vec::new();
    let mut tr_index: HashMap<String, usize> = HashMap::new();
    let mut clips = Vec::new();
    let mut log = Vec::new();
    for id in ids {
        let Some(item) = s.project.item(id) else { return Err(bad(CMD, format!("no item {}", id.0))) };
        let Some(m) = item.as_media() else { continue };
        let path = match &m.media {
            assembly_project::MediaRef::File { path } => path.clone(),
            _ => String::new(),
        };
        let info = m.info.clone();
        let name = item.name.clone();
        let dur = info.duration.seconds();
        // transcript: given file, else attached
        let key_tr = match transcript_for(&spec, &name, &path) {
            Some(f) => {
                let key = f.to_string_lossy().into_owned();
                if !tr_index.contains_key(&key) {
                    let text = std::fs::read_to_string(&f).map_err(|e| bad(CMD, format!("{}: {e}", f.display())))?;
                    let v: Value = serde_json::from_str(&text).map_err(|e| bad(CMD, format!("{}: {e}", f.display())))?;
                    let t = parse_transcript(&v).map_err(|e| bad(CMD, format!("{}: {e}", f.display())))?;
                    tr_index.insert(key.clone(), trs.len());
                    trs.push((f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(key.clone()), t));
                }
                tr_index.get(&key).copied()
            }
            None => s.project.transcripts.get(&id).map(|t| {
                let key = format!("item:{}", id.0);
                *tr_index.entry(key).or_insert_with(|| {
                    trs.push((format!("attached to item {}", id.0), from_project(t)));
                    trs.len() - 1
                })
            }),
        };
        let mut header = format!("#{} {} (item {}): {}", clips.len() + 1, name, id.0, ts(dur));
        if let Some(v) = &info.video
            && info.kind != MediaKind::AudioOnly
        {
            let o = if v.width > v.height {
                "landscape"
            } else if v.width < v.height {
                "portrait"
            } else {
                "square"
            };
            header += &format!(", {}x{} {o}", v.width, v.height);
            if info.kind == MediaKind::Movie {
                let fps = format!("{:.3}", v.frame_rate.as_f64());
                header += &format!(" {}fps", fps.trim_end_matches('0').trim_end_matches('.'));
            } else {
                header += " still";
            }
        }
        if info.audio.is_none() && info.kind != MediaKind::Still {
            header += ", no audio";
        }
        clips.push(Clip { item: id, dur, kind: info.kind, header, db: vec![], tr: key_tr });
    }
    // audio and pictures, read from sources of our own
    let want_shots = p.get("shots").and_then(Value::as_bool);
    // shots between media seconds `start` and `end` (else the whole clip), read for at most SHOT_BUDGET_S in all
    let (from, to) = (p.get("start").and_then(Value::as_f64).unwrap_or(0.0).max(0.0), p.get("end").and_then(Value::as_f64));
    let deadline = t0 + std::time::Duration::from_secs_f64(SHOT_BUDGET_S);
    let mut shots: Vec<Option<std::result::Result<(Vec<f64>, f64), String>>> = Vec::new();
    for c in &mut clips {
        let src =
            if matches!(c.kind, MediaKind::Movie | MediaKind::AudioOnly) { s.media.private_full_res_source(&s.project, c.item, &*s.services) } else { None };
        let Some(src) = src else {
            shots.push(None);
            continue;
        };
        c.db = audio_levels(&*src, c.dur);
        let check = c.kind == MediaKind::Movie && want_shots.unwrap_or(false);
        shots.push(check.then(|| shot_changes(&*src, from.min(c.dur), to.unwrap_or(c.dur).min(c.dur), deadline)));
    }
    log.push(format!(
        "{} clip(s), {} in all. Times are clip (media) seconds m:ss.s. dead air = no speech for {min_gap}s+ (silent = under {SILENT_DB} dBFS).{}",
        clips.len(),
        ts(clips.iter().map(|c| c.dur).sum()),
        if want_shots == Some(true) { "" } else { " Shot changes: shots: true." }
    ));
    let mut printed = vec![None::<usize>; trs.len()];
    let sents: Vec<Vec<Sent>> = trs.iter().map(|(_, t)| sentences(&t.words)).collect();
    for (ci, c) in clips.iter().enumerate() {
        let mut lines = vec![c.header.clone()];
        let loud: Vec<f32> = c.db.iter().copied().filter(|d| *d >= SILENT_DB).collect();
        if !c.db.is_empty() {
            let peak = c.db.iter().copied().fold(-120f32, f32::max);
            if loud.is_empty() {
                lines[0] += ", audio silent";
            } else {
                lines[0] += &format!(", audio {:.0} dB (peak window {peak:.0})", mean_db(&c.db, 0.0, c.dur).unwrap_or(-120.0));
            }
        }
        match c.tr {
            Some(t) => {
                let (tname, tr) = &trs[t];
                let words: Vec<W> = tr.words.iter().filter(|w| w.s < c.dur + 1.0).cloned().collect();
                let talk: f64 = sents[t].iter().filter(|x| x.s < c.dur).map(|x| x.e.min(c.dur) - x.s).sum::<f64>() + 0.0;
                let mut by: Vec<(Option<usize>, f64)> = Vec::new();
                for x in sents[t].iter().filter(|x| x.s < c.dur) {
                    match by.iter_mut().find(|b| b.0 == x.sp) {
                        Some(b) => b.1 += x.e - x.s,
                        None => by.push((x.sp, x.e - x.s)),
                    }
                }
                let pct = |x: f64| (100.0 * x / c.dur.max(1e-6)).round();
                let mut sp = format!("  speech {}% ({} words, transcript {tname})", pct(talk), words.len());
                if by.len() > 1 || by.first().is_some_and(|b| b.0.is_some()) {
                    sp += &format!(": {}", by.iter().map(|(k, d)| format!("{} {}%", tr.speaker(*k), pct(*d))).collect::<Vec<_>>().join(", "));
                }
                lines.push(sp);
                // which speaker this clip's own audio hears loudest (a mic / camera per person)
                if by.len() > 1 && !loud.is_empty() {
                    let lv: Vec<String> = by
                        .iter()
                        .filter_map(|(k, _)| {
                            let ws: Vec<&Sent> = sents[t].iter().filter(|x| x.sp == *k && x.s < c.dur).collect();
                            let p: f64 = ws.iter().filter_map(|x| mean_db(&c.db, x.s, x.e)).map(|d| 10f64.powf(f64::from(d) / 10.0) * 1.0).sum::<f64>()
                                / ws.len().max(1) as f64;
                            (p > 0.0).then(|| format!("{} {:.0} dB", tr.speaker(*k), 10.0 * p.log10()))
                        })
                        .collect();
                    lines.push(format!("  level while each speaks: {}", lv.join(", ")));
                }
                let gaps = speech_gaps(&words, c.dur, min_gap);
                if !gaps.is_empty() {
                    let total: f64 = gaps.iter().map(|g| g.1 - g.0).sum();
                    let g: Vec<String> = gaps
                        .iter()
                        .map(|(a, b)| {
                            let quiet = !c.db.is_empty() && mean_db(&c.db, *a, *b).is_some_and(|d| d < SILENT_DB);
                            format!("{}-{}{}", ts(*a), ts(*b), if quiet { " silent" } else { "" })
                        })
                        .collect();
                    lines.push(format!("  dead air {} ({:.0}s): {}", gaps.len(), total, list(&g, if full { 1000 } else { 12 })));
                }
                match printed[t] {
                    Some(first) => lines.push(format!("  (same transcript as #{})", first + 1)),
                    None => {
                        printed[t] = Some(ci);
                        lines.extend(speech_lines(tr, &sents[t], c.dur, full));
                    }
                }
            }
            None if !c.db.is_empty() => {
                let q = quiet_runs(&c.db, min_gap);
                let silent_s: f64 = q.iter().map(|g| g.1 - g.0).sum::<f64>() + 0.0;
                lines.push(format!(
                    "  no transcript (transcript.set or `transcripts` adds speech); silent {:.0}s{}",
                    silent_s,
                    if q.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", list(&q.iter().map(|(a, b)| format!("{}-{}", ts(*a), ts(*b))).collect::<Vec<_>>(), 12))
                    }
                ));
            }
            None => {}
        }
        let end = to.unwrap_or(c.dur).min(c.dur);
        // a range or a read cut short by the time limit says which seconds the changes cover
        let span = |got: f64| match (got < end, from > 0.0 || end < c.dur) {
            (true, _) => format!(" (time limit: read {}-{} of {}; ask from {} s on for the rest)", ts(from), ts(got), ts(end), (got * 10.0).floor() / 10.0),
            (false, true) => format!(" ({}-{})", ts(from), ts(end)),
            _ => String::new(),
        };
        match &shots[ci] {
            Some(Ok((v, got))) if v.is_empty() => lines.push(format!("  shots: one (no picture change){}", span(*got))),
            Some(Ok((v, got))) => lines.push(format!(
                "  shots: {} changes @ {}{}",
                v.len(),
                list(&v.iter().map(|x| ts(*x)).collect::<Vec<_>>(), if full { 1000 } else { 20 }),
                span(*got)
            )),
            Some(Err(e)) => lines.push(format!("  shots: not read ({e})")),
            None => {}
        }
        log.extend(lines);
    }
    // retakes across all transcripts
    let groups = retakes(&sents, 120.0);
    if !groups.is_empty() {
        // a sentence's clip: the first clip that uses the transcript
        let clip_of = |t: usize| clips.iter().position(|c| c.tr == Some(t)).map(|i| i + 1).unwrap_or(0);
        log.push(format!("retakes: {} line(s) said more than once (best = complete, fewest fillers, latest)", groups.len()));
        let cap = if full { groups.len() } else { 25 };
        for g in groups.iter().take(cap) {
            let takes: Vec<&Sent> = g.iter().map(|&(t, i)| &sents[t][i]).collect();
            let best = best_take(&takes);
            let k = (0..takes.len()).max_by_key(|&k| (takes[k].norm.len(), std::cmp::Reverse(k))).unwrap_or(0);
            let text = clip_text(trs[g[k].0].1.words.get(takes[k].a..takes[k].b).unwrap_or_default(), 12);
            let at: Vec<String> = g
                .iter()
                .enumerate()
                .map(|(k, &(t, i))| format!("{}#{}@{}-{}", if k == best { "*" } else { "" }, clip_of(t), ts(sents[t][i].s), ts(sents[t][i].e)))
                .collect();
            log.push(format!("  x{} \"{}\": {}", g.len(), text, at.join(" | ")));
        }
        if groups.len() > cap {
            log.push(format!("  +{} more (detail: full)", groups.len() - cap));
        }
    }
    Ok(json!({"log": log, "clips": clips.len(), "seconds": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0}))
}

/// What is said, in time order. Short: blocks of about `max(30 s, duration / 40)`, the speakers in
/// each with their seconds and the first words. Full: every speaker turn with all its words.
fn speech_lines(tr: &Tr, sents: &[Sent], dur: f64, full: bool) -> Vec<String> {
    let block = if full { 0.0 } else { (dur / 40.0).max(30.0) };
    let mut out = Vec::new();
    let mut i = 0;
    while i < sents.len() {
        let start = sents[i].s;
        let mut j = i + 1;
        while j < sents.len() && (if full { sents[j].sp == sents[i].sp } else { sents[j].s - start < block }) {
            j += 1;
        }
        let w = tr.words.get(sents[i].a..sents[j - 1].b).unwrap_or_default();
        let mut who: Vec<(Option<usize>, f64)> = Vec::new();
        for x in &sents[i..j] {
            match who.iter_mut().find(|b| b.0 == x.sp) {
                Some(b) => b.1 += x.e - x.s,
                None => who.push((x.sp, x.e - x.s)),
            }
        }
        let names = if who.iter().all(|w| w.0.is_none()) {
            String::new()
        } else if who.len() == 1 {
            format!(" {}", tr.speaker(who[0].0))
        } else {
            format!(" {}", who.iter().map(|(k, d)| format!("{} {:.0}s", tr.speaker(*k), d)).collect::<Vec<_>>().join("/"))
        };
        let text = if full { w.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ") } else { clip_text(w, 24) };
        out.push(format!("  {}-{}{}: {}", ts(start), ts(sents[j - 1].e), names, text));
        i = j;
    }
    out
}

#[cfg(test)]
#[path = "footage_overview_tests.rs"]
mod tests;
