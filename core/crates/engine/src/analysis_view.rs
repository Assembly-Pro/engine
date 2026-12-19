//! The Analysis panel's data (2026-11-28, lane analysis-panel): what the analysis tools found on the active sequence,
//! grouped by type, plus "find footage by describing it" and one Run button per type.
//!
//! - `analysis.list {limit?}` (query): the analysis markers on the active sequence (sequence markers and the clip
//!   markers of every clip on it), grouped by type (Laughs, Applause, Music, Silence, Shot cuts, Speakers, On-screen
//!   text, Scenes, plus Faces / Speech / Transcript / Other analysis when there are any). A marker counts as analysis
//!   when its comment names the tool that made it (`(local.yamnet …)`, `(laughter/local-yamnet)`) or starts with a tag
//!   kind (`laughter 0.90`); the user's own markers stay out. Each row: timeline time, label, provider. Read-only.
//! - `analysis.find {query, limit?}` (query): rows whose words match the query: analysis markers (name + comment),
//!   the active sequence's captions (transcripts), and the footage-log results of the clips' files (scene tags with
//!   scenes.py `--find`'s rule, on-screen text, who is talking, scene captions, transcript sentences). Read-only.
//! - `analysis.tools {}` (query): per type, how a Run goes: "Free on this Mac" or "N credits", from the router
//!   (`helpers/router/router.py plan`, found next to the footage-log helper or at `APPA_ROUTER_DIR`); without the
//!   router every type with a local tool is free and `source` says `built-in`. Nothing is sent anywhere.
//! - `analysis.run {type, wait?}`: a free type runs the footage-log helper's scoped analysis (`analyze.py --scoped`,
//!   the same path as the Analyze footage step) on the used range of every clip on the active sequence, as a
//!   background job (`jobs.list` / `jobs.cancel`); when it finishes, what it found lands as clip markers on the
//!   clips' media in one Undo step (existing markers are kept, repeats are skipped). A paid type changes nothing and
//!   answers `{status:"needs-credits", card, demo:true}`: nothing is sent or charged.
//! - `analysis.show {group, visible?}`: show or hide one group's markers on the timeline (view only; nothing is
//!   deleted, the markers stay in the project).

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use assembly_project::{ClipId, ItemId, ItemKind, Label, Marker, MarkerId, MarkerKind, MediaRef, Project, Sequence};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, has_seq, str_p, u64_p};
use crate::workflow::footage_log::{self, Environment};
use crate::{EngineError, Result, Session};

/// One type of analysis result. `router` = the router's tool id; `plugins` = the footage-log plug-ins a Run starts.
pub struct Group {
    pub id: &'static str,
    pub title: &'static str,
    pub router: &'static str,
    pub plugins: &'static [&'static str],
    /// Always listed (with a Run button); the others only when the sequence has some.
    pub core: bool,
}

pub const GROUPS: &[Group] = &[
    Group { id: "laughs", title: "Laughs", router: "laughter", plugins: &["laughter"], core: true },
    Group { id: "applause", title: "Applause", router: "laughter", plugins: &["laughter"], core: true },
    Group { id: "music", title: "Music", router: "laughter", plugins: &["laughter"], core: true },
    Group { id: "silence", title: "Silence", router: "silence", plugins: &["silence"], core: true },
    Group { id: "shotCuts", title: "Shot cuts", router: "shot-cuts", plugins: &["shotcuts"], core: true },
    Group { id: "speakers", title: "Speakers", router: "active-speaker", plugins: &["speaker"], core: true },
    Group { id: "text", title: "On-screen text", router: "onscreen-text", plugins: &["ocr"], core: true },
    Group { id: "scenes", title: "Scenes", router: "describe", plugins: &["describe", "scenes"], core: true },
    // built into the engine (measure.rs, plain math): no helper, router or credits
    Group { id: "beats", title: "Beats", router: "", plugins: &["engine.beats"], core: true },
    Group { id: "motion", title: "Motion", router: "", plugins: &["engine.motion"], core: true },
    Group { id: "quality", title: "Footage quality", router: "", plugins: &["engine.quality"], core: true },
    Group { id: "faces", title: "Faces", router: "faces", plugins: &["faces"], core: false },
    Group { id: "speech", title: "Speech", router: "", plugins: &[], core: false },
    Group { id: "transcript", title: "Transcript", router: "", plugins: &[], core: false },
    Group { id: "other", title: "Other analysis", router: "", plugins: &[], core: false },
];

pub fn group(id: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.id.eq_ignore_ascii_case(id) || g.title.eq_ignore_ascii_case(id))
}

/// Footage-log tag kinds (the first word of a helper-made marker's comment).
const TAG_KINDS: [&str; 11] = ["laughter", "applause", "music", "silence", "cut", "onscreen_text", "active_speaker", "shot", "scene_tag", "face", "person"];

/// The provider a marker comment names: `(local.silero-vad, MIT…)` -> ("local.silero-vad", the tool name before it
/// after the last " · "), or the footage-log source `(laughter/local-yamnet)` -> ("local.yamnet", same).
pub fn provider_of(comment: &str) -> Option<(String, String)> {
    for pre in ["(local.", "(cloud.", "(byo."] {
        if let Some(i) = comment.find(pre) {
            let rest = &comment[i + 1..];
            let end = rest.find(|c: char| c == ',' || c == ')' || c.is_whitespace()).unwrap_or(rest.len());
            let id = rest[..end].to_string();
            let before = &comment[..i];
            let name = before.rsplit(" · ").next().map(str::trim).filter(|n| before.contains(" · ") && !n.is_empty() && n.len() <= 80);
            return Some((id.clone(), name.map_or(id, str::to_owned)));
        }
    }
    let open = comment.rfind('(')?;
    let src = &comment[open + 1..open + 1 + comment[open + 1..].find(')')?];
    let (_, p) = src.split_once('/')?;
    let (tier, rest) = p.split_once('-')?;
    matches!(tier, "local" | "cloud" | "byo").then(|| (format!("{tier}.{rest}"), format!("{tier}.{rest}")))
}

fn is_analysis(comment: &str) -> bool {
    let first = comment.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    provider_of(comment).is_some() || TAG_KINDS.contains(&first.as_str())
}

/// The group of an analysis marker; None for the user's own markers.
pub fn classify(name: &str, comment: &str) -> Option<&'static str> {
    if !is_analysis(comment) {
        return None;
    }
    let n = name.trim().to_lowercase();
    let c = comment.trim_start().to_lowercase();
    let either = |p: &str| n.starts_with(p) || c.starts_with(p);
    Some(if c.starts_with("beat ") {
        "beats"
    } else if c.starts_with("motion ") {
        "motion"
    } else if c.starts_with("quality ") {
        "quality"
    } else if either("laugh") {
        "laughs"
    } else if either("applause") {
        "applause"
    } else if either("music") {
        "music"
    } else if either("silence") || c.starts_with("no speech") {
        "silence"
    } else if n.starts_with("shot cut") || c.starts_with("cut ") || c == "cut" || c.starts_with("shot cut") {
        "shotCuts"
    } else if n.starts_with("speaker") || n.starts_with("talking") || c.starts_with("active_speaker") {
        "speakers"
    } else if n.starts_with("text:") || n.starts_with("text ") || c.starts_with("onscreen_text") || c.starts_with("on-screen text") {
        "text"
    } else if n.starts_with("scene") || c.starts_with("shot ") || c.starts_with("scene_tag") {
        "scenes"
    } else if n.starts_with("face") || c.starts_with("face") || c.starts_with("person") {
        "faces"
    } else if n.starts_with("speech") {
        "speech"
    } else if n.starts_with("transcript") {
        "transcript"
    } else {
        "other"
    })
}

pub fn group_of(m: &Marker) -> Option<&'static str> {
    classify(&m.name, &m.comment)
}

/// True when the timeline should not draw this marker (its group is hidden with the eye in the Analysis panel).
pub fn hidden(s: &Session, m: &Marker) -> bool {
    !s.state.hidden_analysis_groups.is_empty() && group_of(m).is_some_and(|g| s.state.hidden_analysis_groups.iter().any(|h| h == g))
}

/// One analysis result on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub group: &'static str,
    /// Timeline time.
    pub at: Tick,
    pub duration: Tick,
    pub label: String,
    pub provider: String,
    pub provider_name: String,
    pub comment: String,
    pub marker: MarkerId,
    /// The clip whose (master or instance) marker this is; None for a sequence marker.
    pub clip: Option<ClipId>,
    pub color: Label,
}

/// Every analysis marker on `seq` (sequence markers + the clip markers of its clips), sorted by time.
pub fn rows(p: &Project, seq: &Sequence) -> Vec<Row> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |m: &Marker, at: Tick, duration: Tick, clip: Option<ClipId>, out: &mut Vec<Row>| {
        let Some(g) = group_of(m) else { return };
        if !seen.insert((m.id, at)) {
            return;
        }
        let (provider, provider_name) = provider_of(&m.comment).unwrap_or_default();
        out.push(Row {
            group: g,
            at,
            duration,
            label: if m.name.is_empty() { "Marker".into() } else { m.name.clone() },
            provider,
            provider_name,
            comment: m.comment.clone(),
            marker: m.id,
            clip,
            color: m.color,
        });
    };
    for m in &seq.markers {
        push(m, m.start, m.duration, None, &mut out);
    }
    for t in seq.video_tracks.iter().chain(seq.audio_tracks.iter()) {
        for it in &t.items {
            let speed = if it.speed.abs() > 1e-9 { it.speed.abs() } else { 1.0 };
            for (m, at) in crate::marker_tools::clip_markers(p, it) {
                let d = Tick((m.duration.0 as f64 / speed).round() as i64);
                push(&m, at, d, Some(it.id), &mut out);
            }
        }
    }
    out.sort_by_key(|r| (r.at, r.marker.0));
    out
}

fn row_json(r: &Row) -> Value {
    json!({"seconds": (r.at.seconds() * 1000.0).round() / 1000.0, "durationSeconds": (r.duration.seconds() * 1000.0).round() / 1000.0,
        "time": r.at.0, "label": r.label, "provider": r.provider, "providerName": r.provider_name, "marker": r.marker.0,
        "clip": r.clip.map(|c| c.0), "color": r.color.name(), "group": r.group})
}

pub fn list(s: &Session, limit: usize) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let rows = rows(&s.project, seq);
    let groups: Vec<Value> = GROUPS
        .iter()
        .filter_map(|g| {
            let mine: Vec<&Row> = rows.iter().filter(|r| r.group == g.id).collect();
            (g.core || !mine.is_empty()).then(|| {
                json!({"id": g.id, "title": g.title, "count": mine.len(), "hidden": s.state.hidden_analysis_groups.iter().any(|h| h == g.id),
                    "runnable": !g.plugins.is_empty(), "rows": mine.iter().take(limit).map(|r| row_json(r)).collect::<Vec<_>>(),
                    "more": mine.len().saturating_sub(limit)})
            })
        })
        .collect();
    Ok(json!({"sequence": s.state.active_sequence.map(|q| q.0), "total": rows.len(), "groups": groups}))
}

// ------------------------------------------------------------------------------------ find

const STOP: [&str; 24] = [
    "a", "an", "the", "of", "with", "in", "on", "at", "and", "or", "to", "is", "are", "for", "by", "from", "this", "that", "it", "me", "find", "show", "where",
    "some",
];

fn words(q: &str) -> Vec<String> {
    q.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '+' || c == '\''))
        .filter(|w| !w.is_empty() && (!STOP.contains(w) || w.chars().all(|c| c.is_ascii_digit())))
        .map(str::to_owned)
        .collect()
}

fn has_all(text: &str, want: &[String]) -> bool {
    let t = text.to_lowercase();
    want.iter().all(|w| t.contains(w.as_str()))
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn media_file(p: &Project, item: ItemId) -> Option<(ItemId, String)> {
    let (root, m, _) = crate::clip_ops::media_root(p, item)?;
    match &m.media {
        MediaRef::File { path } => Some((root, path.clone())),
        _ => None,
    }
}

/// A clip's file and how its media seconds map onto the timeline.
struct Used {
    media: ItemId,
    path: PathBuf,
    stem: String,
    /// media seconds shown: [a, b)
    a: f64,
    b: f64,
    start: f64,
    speed: f64,
}

impl Used {
    fn timeline(&self, media_s: f64) -> Option<f64> {
        (media_s >= self.a - 1e-6 && media_s < self.b).then(|| self.start + (media_s - self.a) / self.speed)
    }
}

/// Every clip on the sequence that plays a file, once per (file, range).
fn used(p: &Project, seq: &Sequence) -> Vec<Used> {
    let mut out: Vec<Used> = Vec::new();
    for t in seq.video_tracks.iter().chain(seq.audio_tracks.iter()) {
        for it in &t.items {
            let Some((media, path)) = media_file(p, it.item) else { continue };
            let speed = if it.speed.abs() > 1e-9 { it.speed.abs() } else { 1.0 };
            let a = it.source_in.seconds().max(0.0);
            let b = a + it.duration.seconds() * speed;
            if out.iter().any(|u| u.media == media && (u.a - a).abs() < 1e-3 && (u.b - b).abs() < 1e-3) {
                continue;
            }
            let path = PathBuf::from(path);
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            out.push(Used { media, path, stem, a, b, start: it.start.seconds(), speed });
        }
    }
    out
}

/// The footage-log analysis folder of a file's folder, when it exists.
fn work_of(env: &Environment, file: &Path) -> Option<PathBuf> {
    let w = footage_log::work_dir(env, file.parent()?);
    w.is_dir().then_some(w)
}

/// scenes.py `find`'s word rule: a tag label equal to the word, containing it as a word, or (5+ letters) starting with it.
fn tag_matches(w: &str, label: &str) -> bool {
    label == w || label.split_whitespace().any(|x| x == w) || label.starts_with(&format!("{w}-")) || (w.len() >= 5 && label.starts_with(w))
}

fn singular(w: &str) -> String {
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") { w[..w.len() - 1].to_string() } else { w.to_string() }
}

pub fn find(s: &Session, query: &str, limit: usize) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let want = words(query);
    let mut hits: Vec<(f64, Value)> = Vec::new();
    if !want.is_empty() {
        // analysis markers
        for r in rows(&s.project, seq) {
            if has_all(&format!("{} {}", r.label, r.comment), &want) {
                let mut h = row_json(&r);
                h["source"] = json!("marker");
                h["detail"] = json!(group(r.group).map_or("", |g| g.title));
                hits.push((r.at.seconds(), h));
            }
        }
        // captions (transcripts) on the sequence
        for t in &seq.caption_tracks {
            for c in t.captions.iter().filter(|c| has_all(&c.text, &want)) {
                let text: String = c.text.replace('\n', " ").chars().take(120).collect();
                hits.push((
                    c.start.seconds(),
                    json!({"seconds": (c.start.seconds() * 1000.0).round() / 1000.0, "time": c.start.0, "label": text,
                    "source": "captions", "detail": t.name, "providerName": t.name}),
                ));
            }
        }
        // the footage-log results of the clips' files
        if let Ok(env) = Environment::configured() {
            for u in used(&s.project, seq) {
                let Some(work) = work_of(&env, &u.path) else { continue };
                tag_hits(&work, &u, &want, &mut hits);
            }
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = std::collections::HashSet::new();
    hits.retain(|(t, h)| seen.insert(((t * 10.0).round() as i64, h["label"].as_str().unwrap_or("").to_lowercase())));
    let total = hits.len();
    Ok(json!({"query": query, "words": want, "total": total, "hits": hits.into_iter().take(limit).map(|(_, h)| h).collect::<Vec<_>>()}))
}

fn hit(u: &Used, media_s: f64, label: String, source: &str, provider: &str) -> Option<(f64, Value)> {
    let t = u.timeline(media_s)?;
    Some((
        t,
        json!({"seconds": (t * 1000.0).round() / 1000.0, "time": Tick::from_seconds_f64(t).0, "label": label, "source": source,
        "detail": u.stem, "providerName": provider}),
    ))
}

fn tag_hits(work: &Path, u: &Used, want: &[String], hits: &mut Vec<(f64, Value)>) {
    let file = |dir: &str, ext: &str| work.join(dir).join(format!("{}{ext}", u.stem));
    // scene tags: every word a tag at once (spans intersect), as scenes.py --find
    let tags = read_jsonl(&file("tags/scenes", ".jsonl"));
    if !tags.is_empty() {
        let span = |t: &Value| (t["start"].as_f64().unwrap_or(0.0), t["end"].as_f64().unwrap_or(0.0));
        let per: Vec<Vec<(f64, f64)>> = want
            .iter()
            .map(|w| {
                let w = singular(w);
                tags.iter().filter(|t| tag_matches(&w, t["label"].as_str().unwrap_or(""))).map(span).collect()
            })
            .collect();
        if let Some((first, rest)) = per.split_first()
            && per.iter().all(|p| !p.is_empty())
        {
            let mut cur = first.clone();
            for spans in rest {
                cur = cur.iter().flat_map(|(a, b)| spans.iter().map(move |(c, d)| (a.max(*c), b.min(*d)))).filter(|(a, b)| a < b).collect();
            }
            for (a, b) in cur {
                let labels: Vec<&str> = tags
                    .iter()
                    .filter(|t| span(t).0 < b && span(t).1 > a)
                    .filter_map(|t| t["label"].as_str())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .take(6)
                    .collect();
                // a span that starts before the clip's range still shows from the range's start
                hits.extend(hit(u, a.max(u.a), format!("Scene: {}", labels.join(", ")), "scene tags", "scenes (local)"));
            }
        }
    }
    // on-screen text, who is talking, faces/people labels
    for dir in ["ocr", "text", "speaker"] {
        for t in read_jsonl(&file(&format!("tags/{dir}"), ".jsonl")) {
            let label = t["label"].as_str().unwrap_or("");
            if has_all(label, want) {
                let src = t["source"].as_str().unwrap_or(dir);
                hits.extend(hit(
                    u,
                    t["start"].as_f64().unwrap_or(0.0),
                    label.chars().take(120).collect(),
                    if dir == "speaker" { "speakers" } else { "on-screen text" },
                    src,
                ));
            }
        }
    }
    // scene captions (describe)
    if let Some(v) = read_json(&file("visual", ".json")) {
        for smp in v["samples"].as_array().into_iter().flatten() {
            let cap = smp["caption"].as_str().unwrap_or("");
            if has_all(cap, want) {
                hits.extend(hit(u, smp["t"].as_f64().unwrap_or(0.0), cap.chars().take(120).collect(), "scene captions", "describe (local)"));
            }
        }
    }
    // transcript sentences
    let tr = read_json(&file("cam-transcripts", ".json")).or_else(|| read_json(&file("transcripts", ".json")));
    for snt in tr.as_ref().and_then(|t| t["sentences"].as_array()).into_iter().flatten() {
        let text = snt["text"].as_str().unwrap_or("").trim();
        if has_all(text, want) {
            hits.extend(hit(u, snt["start"].as_f64().unwrap_or(0.0), text.chars().take(120).collect(), "transcript", "transcribe (local)"));
        }
    }
}

// ------------------------------------------------------------------------------------ tools (the Run badges)

pub(crate) fn python() -> PathBuf {
    ["/usr/bin/python3", "/opt/homebrew/bin/python3", "/usr/local/bin/python3"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .unwrap_or_else(|| "python3".into())
}

/// The router script: `APPA_ROUTER_DIR`, else next to the footage-log helper (`helpers/router`).
pub(crate) fn router_script() -> Option<PathBuf> {
    let dir = std::env::var_os("APPA_ROUTER_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| Environment::configured().ok().and_then(|e| e.helper_dir.parent().map(|p| p.join("router"))))?;
    let s = dir.join("router.py");
    s.is_file().then_some(s)
}

fn credits_text(c: f64) -> String {
    // whole numbers plain, small amounts to the cent (the router's card says "0.17 credits")
    let n = if (c - c.round()).abs() < 0.005 { format!("{c:.0}") } else { format!("{c:.2}").trim_end_matches('0').to_string() };
    format!("{n} credit{}", if n == "1" { "" } else { "s" })
}

/// The built-in answer: every type with a local tool is free on this machine.
fn built_in() -> Value {
    let types: Vec<Value> = GROUPS.iter().filter(|g| !g.plugins.is_empty()).map(free_entry).collect();
    json!({"types": types, "source": "built-in", "demo": true})
}

/// A type that runs free here; the engine's own measures say so in `runs`.
fn free_entry(g: &Group) -> Value {
    let mut v = json!({"type": g.id, "title": g.title, "tool": g.router, "plugins": g.plugins, "kind": "free", "badge": "Free on this Mac"});
    if is_engine(g) {
        v["runs"] = json!("Built into the engine (plain math, no models)");
    }
    v
}

fn is_engine(g: &Group) -> bool {
    g.plugins.iter().any(|p| crate::measure::ENGINE_PLUGINS.contains(p))
}

/// One type's Run, from the router's route for its tool (asked with `--runnable`: what the app really runs, or the
/// user's Tools Library default even when it can't run yet). `runs` = what a Run uses, in words ("FFmpeg scene
/// detect, your default"); `job` = the Tools Library job ("See all options").
fn from_route(g: &Group, r: &Value) -> Value {
    let chosen = &r["chosen"];
    let status = r["status"].as_str().unwrap_or("");
    let is_default = chosen["id"].is_string() && r["default"] == chosen["id"];
    let name = chosen["name"].as_str().or(chosen["id"].as_str()).unwrap_or("");
    let mut v = json!({"type": g.id, "title": g.title, "tool": g.router, "job": g.router, "plugins": g.plugins, "provider": chosen["id"],
        "providerName": name, "isDefault": is_default, "seconds": chosen["est_seconds"],
        "runs": if name.is_empty() { String::new() } else if is_default { format!("{name}, your default") } else { name.to_string() }});
    if let Some(w) = r["warnings"].as_array().and_then(|w| w.iter().filter_map(Value::as_str).find(|w| w.starts_with("your default"))) {
        v["warning"] = json!(w);
    }
    if status == "ok" && chosen["tier"] != "our-cloud" && chosen["runner"] == false {
        // the user's default has no runner in the app yet: say so at Run, never run something else instead
        v["kind"] = json!("no-runner");
        v["badge"] = json!("Can't run yet");
        v["message"] =
            json!(format!("Your default for {} is {name}, which can't run in the app yet. Pick another in the Tools Library; nothing was run.", g.title));
    } else if status == "ok" && chosen["tier"] == "free-local" {
        v["kind"] = json!("free");
        v["badge"] = json!("Free on this Mac");
    } else if status == "needs-credits" || chosen["tier"] == "our-cloud" {
        // no price yet (an Assembly Pro cloud option still being priced) says so, never "0 credits"
        let credits = chosen["credits"].as_f64().or(r["upsell"]["credits"].as_f64());
        let price = credits.map_or_else(|| "Price not set yet".to_string(), credits_text);
        v["kind"] = json!("paid");
        v["badge"] = json!(price);
        v["card"] = json!({"text": r["upsell"]["card"].as_str().map(str::to_owned).unwrap_or_else(|| format!("Your laptop: not possible. Send to Assembly Pro: {}", price.to_lowercase())),
            "credits": credits, "demo": true, "note": "DEMO: nothing is sent or charged", "job": g.router});
    } else {
        v["kind"] = json!("none");
        v["badge"] = json!("Not available yet");
    }
    if v["kind"] == "free"
        && let Some(c) = r["upsell"]["credits"].as_f64()
    {
        v["upsell"] = json!({"credits": c, "badge": credits_text(c), "pitch": r["upsell"]["pitch"], "provider": r["upsell"]["provider"]["id"],
            "card": {"text": r["upsell"]["card"], "credits": c, "demo": true, "note": "DEMO: nothing is sent or charged", "job": g.router}});
    }
    v
}

/// The Run badges. `media_min` = minutes of footage (for the router's times). Never fails.
pub fn tools(media_min: f64) -> Value {
    let Some(script) = router_script() else { return built_in() };
    let mut ids: Vec<&str> = GROUPS.iter().filter(|g| !g.router.is_empty() && !g.plugins.is_empty()).map(|g| g.router).collect();
    ids.dedup();
    let out = std::process::Command::new(python())
        .arg("-I")
        .arg(&script)
        .args(["plan", "--tools", &ids.join(","), "--media-min", &format!("{:.2}", media_min.max(0.1)), "--credits", "ask", "--runnable"])
        .env("PYTHONNOUSERSITE", "1")
        .stdin(std::process::Stdio::null())
        .output();
    let plan = out.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok());
    let Some(plan) = plan.filter(|p| p["routes"].is_array()) else {
        let mut v = built_in();
        v["warning"] = json!("The router did not answer; every local tool is shown as free");
        return v;
    };
    let routes = plan["routes"].as_array().cloned().unwrap_or_default();
    let types: Vec<Value> = GROUPS
        .iter()
        .filter(|g| !g.plugins.is_empty())
        .map(|g| match routes.iter().find(|r| r["tool"] == g.router) {
            Some(r) => from_route(g, r),
            None => free_entry(g),
        })
        .collect();
    json!({"types": types, "source": "router", "demo": true, "warnings": plan["warnings"]})
}

fn media_minutes(s: &Session) -> f64 {
    s.active_sequence().map(|q| q.all_tracks().flat_map(|t| t.items.iter()).map(|i| i.end().seconds()).fold(0.0, f64::max) / 60.0).unwrap_or(1.0)
}

// ------------------------------------------------------------------------------------ run

/// A running analysis; its results are applied by [`poll`] when it finishes.
pub struct PendingAnalysis {
    pub job: u64,
    pub group: &'static str,
    pub plugins: Vec<String>,
    /// (media item, analysis folder, file stem, media range shown [a, b))
    pub targets: Vec<(ItemId, PathBuf, String, f64, f64)>,
    pub result: Arc<Mutex<Option<std::result::Result<Vec<String>, String>>>>,
    /// Markers an engine measure made (media item, marker in media time), applied like the helper's tags.
    pub found: Arc<Mutex<Vec<(ItemId, Marker)>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn needs_credits(t: &Value) -> Value {
    json!({"status": "needs-credits", "type": t["type"], "title": t["title"], "demo": true, "changed": false, "card": t["card"]})
}

pub(crate) fn run(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "analysis.run";
    poll(s);
    let name = str_p(p, "type").or(str_p(p, "group")).map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "need `type` (see analysis.tools)"))?;
    let g = group(name).ok_or_else(|| bad(CMD, format!("no analysis type `{name}` (see analysis.tools)")))?;
    if g.plugins.is_empty() {
        return Err(bad(CMD, format!("{} has no tool to run here", g.title)));
    }
    if is_engine(g) {
        return run_engine(s, g, p);
    }
    let menu = tools(media_minutes(s));
    let entry = menu["types"].as_array().and_then(|t| t.iter().find(|t| t["type"] == g.id).cloned()).unwrap_or_else(|| json!({"kind": "free"}));
    match entry["kind"].as_str() {
        Some("paid") => {
            s.toast(format!("DEMO: {}. Nothing is sent or charged.", entry["card"]["text"].as_str().unwrap_or("this runs on Assembly Pro's computers")));
            return Ok(needs_credits(&entry));
        }
        Some("none") => return Err(bad(CMD, format!("{}: no tool can run this on this Mac yet", g.title))),
        Some("no-runner") => {
            let msg = entry["message"].as_str().unwrap_or("Your default for this can't run in the app yet; nothing was run").to_string();
            s.toast(msg.clone());
            return Err(EngineError::Other(msg));
        }
        _ => {}
    }
    let env = Environment::configured().map_err(EngineError::Other)?;
    if !env.venv.join(if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" }).is_file() {
        return Err(EngineError::Other("Analysis tools are not installed. Install them first (Analyze footage); nothing was changed.".into()));
    }
    if s.analysis_jobs.iter().any(|j| j.group == g.id) {
        return Err(EngineError::Other(format!("{} is already running", g.title)));
    }
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let clips = used(&s.project, seq);
    if clips.is_empty() {
        return Err(bad(CMD, "the sequence has no clips with footage files to analyze"));
    }
    let targets: Vec<(ItemId, PathBuf, String, f64, f64)> =
        clips.iter().map(|u| (u.media, footage_log::work_dir(&env, u.path.parent().unwrap_or(Path::new("/"))), u.stem.clone(), u.a, u.b)).collect();
    // one scoped request per footage folder
    let mut folders: Vec<(PathBuf, Vec<Value>)> = Vec::new();
    for u in &clips {
        let folder = u.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = u.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let range = json!({"clip": name, "start": (u.a * 1000.0).floor() / 1000.0, "end": (u.b * 1000.0).ceil() / 1000.0});
        match folders.iter_mut().find(|(f, _)| *f == folder) {
            Some((_, r)) => r.push(range),
            None => folders.push((folder, vec![range])),
        }
    }
    let plugins: Vec<String> = g.plugins.iter().map(|p| p.to_string()).collect();
    let wait = bool_p(p, "wait").unwrap_or(false);
    let job_id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id: job_id, label: format!("Analysis: {}", g.title), progress: Default::default(), result: Default::default() };
    job.progress.total.store(folders.len().max(1) as u64, Ordering::Relaxed);
    let result: Arc<Mutex<Option<std::result::Result<Vec<String>, String>>>> = Arc::default();
    let (prog, res, out) = (job.progress.clone(), job.result.clone(), result.clone());
    let (title, work_plugins) = (g.title, plugins.clone());
    let body = move || {
        let t0 = web_time::Instant::now();
        let mut warnings = Vec::new();
        let mut r: std::result::Result<(), String> = Ok(());
        for (k, (folder, ranges)) in folders.iter().enumerate() {
            *lock(&prog.status) = format!("{title}: {}", folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            let work = footage_log::work_dir(&env, folder);
            let out_dir = work
                .join("panel-runs")
                .join(format!("{}-{job_id}", web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)));
            let settings =
                json!({"plugins": work_plugins, "clips": ranges.iter().map(|r| r["clip"].clone()).collect::<Vec<_>>(), "ranges": ranges, "force": false});
            match crate::workflow::footage_analyze::run_scoped(&env, folder, &work, &settings, &out_dir, &prog.cancel) {
                Ok(_) => {}
                Err(e) if prog.cancel.load(Ordering::Relaxed) => {
                    r = Err(format!("stopped: {e}"));
                    break;
                }
                // one folder failing (e.g. no audio for an audio tool) does not stop the others
                Err(e) => warnings.push(format!("{}: {e}", folder.display())),
            }
            prog.done.store(k as u64 + 1, Ordering::Relaxed);
        }
        if r.is_ok() && warnings.len() == folders.len() {
            r = Err(warnings.join("; "));
        }
        let secs = t0.elapsed().as_secs_f64();
        *lock(&prog.status) = match &r {
            Ok(()) => format!("{title} analyzed ({secs:.0} s)"),
            Err(e) => e.clone(),
        };
        *lock(&res) = Some(match &r {
            Ok(()) => Ok(assembly_export::Report {
                renderer: String::new(),
                decode_ahead: None,
                path: String::new(),
                frames: 0,
                seconds: secs,
                bytes: 0,
                render_fps: 0.0,
                extra_files: Vec::new(),
            }),
            Err(e) => Err(e.clone()),
        });
        *lock(&out) = Some(r.map(|()| warnings));
        prog.finished.store(true, Ordering::Relaxed);
    };
    let body = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), body);
    s.jobs.push(job);
    s.analysis_jobs.push(PendingAnalysis { job: job_id, group: g.id, plugins: plugins.clone(), targets, result, found: Arc::default() });
    if wait || cfg!(target_arch = "wasm32") {
        body();
        let pj =
            s.analysis_jobs.iter().position(|j| j.job == job_id).map(|i| s.analysis_jobs.remove(i)).ok_or_else(|| EngineError::Other("job lost".into()))?;
        let warnings = match lock(&pj.result).take() {
            Some(Ok(w)) => w,
            Some(Err(e)) => return Err(EngineError::Other(e)),
            None => return Err(EngineError::Other("the analysis gave no result".into())),
        };
        let mut r = apply(s, &pj)?;
        r["job"] = json!(job_id);
        r["warnings"] = json!(warnings);
        return Ok(r);
    }
    std::thread::Builder::new().name("assembly-analysis".into()).spawn(body).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"job": job_id, "status": "running", "type": g.id, "title": g.title, "plugins": plugins}))
}

/// `analysis.run` for the engine's own measures (beats / motion / quality, [`crate::measure`]): the
/// used range of every clip on the active sequence, as a background job, results as clip markers.
fn run_engine(s: &mut Session, g: &'static Group, p: &Value) -> Result<Value> {
    const CMD: &str = "analysis.run";
    if s.analysis_jobs.iter().any(|j| j.group == g.id) {
        return Err(EngineError::Other(format!("{} is already running", g.title)));
    }
    let kind = g.plugins.first().copied().unwrap_or_default();
    let wait = bool_p(p, "wait").unwrap_or(false);
    let mut targets = crate::measure::targets(s, &json!({}), CMD, kind != "engine.beats")?;
    // in the background, from media of its own (never seeking the monitors' decoders)
    let media = s.job_media(wait);
    for t in &mut targets {
        if let Some(src) = t.item.and_then(|i| media.source_for(&s.project, i, &*s.services)) {
            t.src = src;
        }
    }
    let job_id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id: job_id, label: format!("Analysis: {}", g.title), progress: Default::default(), result: Default::default() };
    job.progress.total.store(targets.len().max(1) as u64, Ordering::Relaxed);
    let result: Arc<Mutex<Option<std::result::Result<Vec<String>, String>>>> = Arc::default();
    let found: Arc<Mutex<Vec<(ItemId, Marker)>>> = Arc::default();
    let (prog, res, out, markers) = (job.progress.clone(), job.result.clone(), result.clone(), found.clone());
    let title = g.title;
    let body = move || {
        let t0 = web_time::Instant::now();
        let mut warnings = Vec::new();
        let mut r: std::result::Result<(), String> = Ok(());
        for (k, t) in targets.iter().enumerate() {
            *lock(&prog.status) = format!("{title}: {}", t.name);
            match crate::measure::run_markers(kind, t, &prog.cancel) {
                Ok(ms) => {
                    if let Some(item) = t.item {
                        lock(&markers).extend(ms.into_iter().map(|m| (item, m)));
                    }
                }
                Err(e) if prog.cancel.load(Ordering::Relaxed) => {
                    r = Err(format!("stopped: {e}"));
                    break;
                }
                Err(e) => warnings.push(format!("{}: {e}", t.name)),
            }
            prog.done.store(k as u64 + 1, Ordering::Relaxed);
        }
        if r.is_ok() && !targets.is_empty() && warnings.len() == targets.len() {
            r = Err(warnings.join("; "));
        }
        let secs = t0.elapsed().as_secs_f64();
        *lock(&prog.status) = match &r {
            Ok(()) => format!("{title} analyzed ({secs:.0} s)"),
            Err(e) => e.clone(),
        };
        *lock(&res) = Some(match &r {
            Ok(()) => Ok(assembly_export::Report {
                renderer: String::new(),
                decode_ahead: None,
                path: String::new(),
                frames: 0,
                seconds: secs,
                bytes: 0,
                render_fps: 0.0,
                extra_files: Vec::new(),
            }),
            Err(e) => Err(e.clone()),
        });
        *lock(&out) = Some(r.map(|()| warnings));
        prog.finished.store(true, Ordering::Relaxed);
    };
    let body = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), body);
    s.jobs.push(job);
    let plugins = vec![kind.to_string()];
    s.analysis_jobs.push(PendingAnalysis { job: job_id, group: g.id, plugins: plugins.clone(), targets: Vec::new(), result, found });
    if wait || cfg!(target_arch = "wasm32") {
        body();
        let pj =
            s.analysis_jobs.iter().position(|j| j.job == job_id).map(|i| s.analysis_jobs.remove(i)).ok_or_else(|| EngineError::Other("job lost".into()))?;
        let warnings = match lock(&pj.result).take() {
            Some(Ok(w)) => w,
            Some(Err(e)) => return Err(EngineError::Other(e)),
            None => return Err(EngineError::Other("the analysis gave no result".into())),
        };
        let mut r = apply(s, &pj)?;
        r["job"] = json!(job_id);
        r["warnings"] = json!(warnings);
        return Ok(r);
    }
    std::thread::Builder::new().name("assembly-analysis".into()).spawn(body).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"job": job_id, "status": "running", "type": g.id, "title": g.title, "plugins": plugins}))
}

/// Apply finished analyses (one Undo each) and drop finished / cancelled ones. Called once per UI frame.
pub fn poll(s: &mut Session) {
    let mut i = 0;
    while i < s.analysis_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.analysis_jobs[i].job);
        let finished = job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed));
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        if !finished {
            i += 1;
            continue;
        }
        let pj = s.analysis_jobs.remove(i);
        let title = group(pj.group).map_or("Analysis", |g| g.title);
        match lock(&pj.result).take() {
            Some(Ok(_)) if !cancelled => match apply(s, &pj) {
                Ok(r) => {
                    let n = r["added"].as_u64().unwrap_or(0);
                    s.toast(if n == 0 { format!("{title}: nothing new found") } else { format!("{title}: {n} new marker{}", if n == 1 { "" } else { "s" }) });
                }
                Err(e) => s.error_toast("analysis.run", format!("{title}: {e}")),
            },
            Some(Err(e)) if !cancelled => s.error_toast("analysis.run", format!("{title}: {e}")),
            _ => {}
        }
    }
}

/// A footage-log tag as a clip marker: (name, colour); None = not shown as a marker (scene words are for search).
pub fn marker_for(kind: &str, label: &str) -> Option<(String, Label)> {
    let named = |p: &str| if label.trim().is_empty() { p.to_string() } else { format!("{p}: {}", label.trim()) };
    let (n, c) = match kind {
        "laughter" => ("Laugh".to_string(), Label::Yellow),
        "applause" => ("Applause".into(), Label::Mango),
        "music" => ("Music".into(), Label::Purple),
        "silence" => ("Silence".into(), Label::Lavender),
        "cut" => ("Shot cut".into(), Label::Teal),
        "onscreen_text" => (named("Text"), Label::Purple),
        "active_speaker" => (named("Speaker"), Label::Iris),
        "shot" => (named("Scene"), Label::Mango),
        "face" => ("Face on screen".into(), Label::Iris),
        _ => return None,
    };
    Some((n.chars().take(60).collect(), c))
}

/// Add what the run found as clip markers on the clips' media (media time), in one Undo step. Tags outside the
/// clip's used range and repeats of a marker the media already has are skipped.
pub(crate) fn apply(s: &mut Session, pj: &PendingAnalysis) -> Result<Value> {
    let title = group(pj.group).map_or("Analysis", |g| g.title);
    let mut adds: Vec<(ItemId, Marker)> = Vec::new();
    for (media, work, stem, a, b) in &pj.targets {
        for plugin in &pj.plugins {
            for t in read_jsonl(&work.join("tags").join(plugin).join(format!("{stem}.jsonl"))) {
                let (Some(kind), Some(t0)) = (t["kind"].as_str(), t["start"].as_f64()) else { continue };
                let t1 = t["end"].as_f64().unwrap_or(t0).max(t0);
                if t0 >= *b || t1 < *a {
                    continue;
                }
                let Some((name, color)) = marker_for(kind, t["label"].as_str().unwrap_or("")) else { continue };
                let conf = t["confidence"].as_f64().map(|c| format!(" {c:.2}")).unwrap_or_default();
                let src = t["source"].as_str().map(|x| format!(" ({x})")).unwrap_or_default();
                let start = Tick::from_seconds_f64(t0.max(*a));
                let duration = Tick::from_seconds_f64(t1.min(*b) - t0.max(*a)).max(Tick::ZERO);
                let m = Marker { id: MarkerId(0), start, duration, name, comment: format!("{kind}{conf}{src}"), kind: MarkerKind::Comment, color };
                adds.push((*media, m));
            }
        }
    }
    adds.append(&mut *lock(&pj.found));
    let frame = Tick::from_seconds_f64(1.0 / 30.0);
    let close = |x: &Marker, y: &Marker| x.name == y.name && (x.start - y.start).0.abs() <= frame.0;
    let p = &s.project;
    adds.retain(|(media, m)| p.item(*media).and_then(|i| i.as_media()).is_some_and(|mc| !mc.markers.iter().any(|x| close(x, m))));
    let mut kept: Vec<(ItemId, Marker)> = Vec::new();
    for (media, m) in adds {
        if !kept.iter().any(|(k, x)| *k == media && close(x, &m)) {
            kept.push((media, m));
        }
    }
    let added = kept.len();
    if added > 0 {
        s.edit(&format!("Analysis: {title}"), |pr, _| {
            for (media, mut m) in kept {
                m.id = MarkerId(pr.alloc_id());
                if let Some(ItemKind::Media(mc)) = pr.items.get_mut(&media).map(|i| &mut i.kind) {
                    mc.markers.push(m);
                    mc.markers.sort_by_key(|x| x.start);
                }
            }
            Ok(())
        })?;
    }
    Ok(json!({"status": "done", "type": pj.group, "title": title, "plugins": pj.plugins, "added": added}))
}

fn show(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "analysis.show";
    let name = str_p(p, "group").or(str_p(p, "type")).ok_or_else(|| bad(CMD, "need `group` (see analysis.list)"))?;
    let g = group(name).ok_or_else(|| bad(CMD, format!("no analysis group `{name}`")))?;
    let hidden = s.state.hidden_analysis_groups.iter().any(|h| h == g.id);
    let visible = bool_p(p, "visible").unwrap_or(hidden);
    s.state.hidden_analysis_groups.retain(|h| h != g.id);
    if !visible {
        s.state.hidden_analysis_groups.push(g.id.to_string());
    }
    Ok(json!({"group": g.id, "visible": visible, "hidden": s.state.hidden_analysis_groups}))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "analysis.list",
            label: "Analysis Results",
            menu: &[],
            shortcut: None,
            params: r#"{"limit":int=50 (rows per group)} -> {groups:[{id,title,count,hidden,runnable,rows:[{seconds,label,provider,providerName,marker,clip?,color}]}],total}: the analysis markers on the active sequence, by type; read-only"#,
            enabled: has_seq,
            run: |s, p| list(s, u64_p(p, "limit").unwrap_or(50).clamp(1, 5000) as usize),
            journal: false,
        },
        CommandSpec {
            id: "analysis.find",
            label: "Find Footage by Describing It",
            menu: &[],
            shortcut: None,
            params: r#"{"query":str,"limit":int=100} -> {hits:[{seconds,label,source marker|captions|scene tags|on-screen text|speakers|scene captions|transcript,detail,providerName}]}: matches analysis markers, captions and the clips' analysis (every word must match); read-only"#,
            enabled: has_seq,
            run: |s, p| find(s, str_p(p, "query").unwrap_or(""), u64_p(p, "limit").unwrap_or(100).clamp(1, 1000) as usize),
            journal: false,
        },
        CommandSpec {
            id: "analysis.tools",
            label: "Analysis Tools",
            menu: &[],
            shortcut: None,
            params: r#"{} -> {types:[{type,title,tool,job (Tools Library job),plugins,kind free|paid|none|no-runner,badge ("Free on this Mac" | "N credits" | "Can't run yet"),provider,providerName,isDefault,runs ("FFmpeg scene detect, your default"),message? (no-runner),warning?,card?,upsell?}],source router|built-in,demo}: what a Run uses, following the user's Tools Library defaults"#,
            enabled: always,
            run: |s, _| Ok(tools(media_minutes(s))),
            journal: false,
        },
        CommandSpec {
            id: "analysis.run",
            label: "Run Analysis",
            menu: &[],
            shortcut: None,
            params: r#"{"type":str (an analysis.tools type: laughs|applause|music|silence|shotCuts|speakers|text|scenes|faces|beats|motion|quality),"wait":bool=false} free: background job on this computer over every clip on the active sequence (beats|motion|quality: built into the engine, bar starts / action spans / soft-shaky-dark spans), then the results as clip markers (one Undo); paid: {status:"needs-credits",card,demo:true}, nothing changes"#,
            enabled: has_seq,
            run,
            journal: true,
        },
        CommandSpec {
            id: "analysis.show",
            label: "Show Analysis Markers",
            menu: &[],
            shortcut: None,
            params: r#"{"group":str,"visible":bool? (default: toggle)} -> {hidden:[group]}: shows or hides one group's markers on the timeline; nothing is deleted"#,
            enabled: always,
            run: show,
            journal: false,
        },
    ]
}

#[cfg(test)]
#[path = "analysis_view_tests.rs"]
mod tests;
