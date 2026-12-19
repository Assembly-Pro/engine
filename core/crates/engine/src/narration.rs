//! Narration-driven timing: a voice-over's timings become sequence markers, and graphics, clips
//! and cuts are placed by marker instead of by hand-computed seconds.
//!
//! - `markers.fromTimings {path | items}` imports a timing file (the timings JSON shapes below,
//!   SRT or WebVTT) as chapter markers (named after the chapter) and sentence markers (`s1`,
//!   `s2`…, the text in the comment), in one undo step.
//! - Marker references: `"marker:<ref>"` where `<ref>` is `c3` (the 3rd chapter marker), a marker
//!   name (`s14`, `Intro`; exact, else a unique case-insensitive start), `#5` (5th marker) or a
//!   marker id. `:end` takes the marker's end; a trailing `+0.5` / `-1` shifts by seconds.
//! - `at` / `until` / `offset` on `timeline.place`, `podcast.graphic.new`, `podcast.graphic.add`
//!   and `podcast.graphic.fromSpec` (and every clip of `timeline.placeMany`) resolve to ordinary
//!   times before the command runs ([`resolve_cue_params`]): the result is an ordinary clip.
//! - `sequence.rippleDelete {from, to} | {ranges}` removes stretches of the sequence on every
//!   unlocked track and moves everything after them (clips with their keys, graphics, captions,
//!   markers) up in one undo step.

use assembly_edit as edit;
use assembly_project::{ClipId, CueLink, Label, Marker, MarkerId, MarkerKind, Sequence};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, item_p, str_p};
use crate::{EngineError, Result, Session};

const FROM: &str = "markers.fromTimings";
const RIPPLE: &str = "sequence.rippleDelete";

/// One timed line of narration (seconds from the narration start).
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub chapter: Option<String>,
}

/// Parsed timings: sentences, plus explicit chapters `(title, start)` when the file lists them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timings {
    pub cues: Vec<Cue>,
    pub chapters: Vec<(String, f64)>,
}

/// `HH:MM:SS,mmm`, `MM:SS.mmm` or plain seconds.
fn clock(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut secs = 0.0;
    for part in s.split(':') {
        secs = secs * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    secs.is_finite().then_some(secs)
}

fn num(v: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| match v.get(*k)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => clock(s),
        _ => None,
    })
}

fn text_of(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(*k)?.as_str().map(|s| s.trim().to_string()))
}

fn cue_of(v: &Value) -> Option<Cue> {
    let start = num(v, &["start_s", "start", "startTime", "start_time", "from", "in"])?;
    let end = num(v, &["end_s", "end", "endTime", "end_time", "to", "out"]).unwrap_or(start);
    let text = text_of(v, &["text", "transcript", "sentence", "caption", "name"]).unwrap_or_default();
    let chapter = text_of(v, &["chapter", "chapter_title", "chapterTitle", "section"]).filter(|c| !c.is_empty());
    Some(Cue { start, end: end.max(start), text, chapter })
}

/// SRT and WebVTT cues (`a --> b` lines, the text after them up to a blank line).
fn parse_subtitles(text: &str) -> Vec<Cue> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        let Some((a, b)) = l.split_once("-->") else { continue };
        let b = b.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (clock(a), clock(b)) else { continue };
        let mut body = Vec::new();
        while let Some(t) = lines.peek() {
            if t.trim().is_empty() {
                break;
            }
            body.push(t.trim().to_string());
            lines.next();
        }
        out.push(Cue { start, end: end.max(start), text: body.join(" "), chapter: None });
    }
    out
}

/// The list of timed lines inside a timings document: a top-level array, or the first of
/// `sentences`, `items`, `segments`, `utterances`, `cues`, `captions` (also under `results`, and a
/// Deepgram-style `results.channels[0].alternatives[0].paragraphs.paragraphs[].sentences`).
fn cue_list(v: &Value) -> Option<Vec<Value>> {
    if let Some(a) = v.as_array() {
        return Some(a.clone());
    }
    for root in [v, &v["results"]] {
        for k in ["sentences", "items", "segments", "utterances", "cues", "captions"] {
            if let Some(a) = root.get(k).and_then(Value::as_array) {
                return Some(a.clone());
            }
        }
    }
    let paras = v["results"]["channels"][0]["alternatives"][0]["paragraphs"]["paragraphs"].as_array()?;
    Some(paras.iter().flat_map(|p| p["sentences"].as_array().cloned().unwrap_or_default()).collect())
}

/// Parse timings from JSON (see [`cue_list`]; optional `chapters: [{title|name, start_s|start}]`)
/// or from SRT / WebVTT text.
pub fn parse_timings(text: &str) -> std::result::Result<Timings, String> {
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.starts_with('{') || t.starts_with('[') {
        let v: Value = serde_json::from_str(t).map_err(|e| format!("not valid JSON: {e}"))?;
        return timings_of(&v);
    }
    let cues = parse_subtitles(t);
    if cues.is_empty() {
        return Err("no timed lines found (expected timings JSON, SRT or WebVTT)".into());
    }
    Ok(Timings { cues, chapters: Vec::new() })
}

fn timings_of(v: &Value) -> std::result::Result<Timings, String> {
    let list = cue_list(v).ok_or("no list of timed lines (sentences, items, segments, utterances or cues)")?;
    let mut cues: Vec<Cue> = list.iter().filter_map(cue_of).collect();
    if cues.is_empty() {
        return Err("the timed lines need a start (start_s or start) in seconds".into());
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    let chapters = v["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((text_of(c, &["title", "name", "text", "chapter"])?, num(c, &["start_s", "start", "time", "from"])?)))
        .collect();
    Ok(Timings { cues, chapters })
}

/// Chapters as `(title, start, end)`: the explicit list, else where the cues' `chapter` changes.
fn chapter_spans(t: &Timings) -> Vec<(String, f64, f64)> {
    let mut starts: Vec<(String, f64)> = t.chapters.clone();
    if starts.is_empty() {
        for c in &t.cues {
            if let Some(ch) = &c.chapter
                && starts.last().is_none_or(|(l, _)| l != ch)
            {
                starts.push((ch.clone(), c.start));
            }
        }
    }
    starts.sort_by(|a, b| a.1.total_cmp(&b.1));
    let last = t.cues.iter().map(|c| c.end).fold(0.0, f64::max);
    (0..starts.len())
        .map(|i| {
            let end = starts.get(i + 1).map(|n| n.1).unwrap_or(last).max(starts[i].1);
            (starts[i].0.clone(), starts[i].1, end)
        })
        .collect()
}

/// `markers.fromTimings`.
fn from_timings(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(seq) = item_p(p, "sequence")
        && s.state.active_sequence != Some(seq)
    {
        s.execute("sequence.open", json!({"item": seq.0}))?;
    }
    let timings = match (str_p(p, "path"), p.get("items")) {
        (Some(path), _) => {
            let len = std::fs::metadata(path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?.len();
            if len > 32 << 20 {
                return Err(bad(FROM, "the timings file is too large"));
            }
            let text = std::fs::read_to_string(path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
            parse_timings(&text).map_err(|e| bad(FROM, format!("{path}: {e}")))?
        }
        (None, Some(items)) => timings_of(&json!({"items": items, "chapters": p.get("chapters").filter(|c| c.is_array())})).map_err(|e| bad(FROM, e))?,
        _ => return Err(bad(FROM, "need `path` (timings JSON, SRT or WebVTT) or `items: [{start_s, end_s, text, chapter?}]`")),
    };
    let offset = f64_p(p, "offset").unwrap_or(0.0);
    let want_chapters = p.get("chapters").and_then(Value::as_bool).unwrap_or(true);
    let want_sentences = bool_p(p, "sentences").unwrap_or(true);
    let replace = bool_p(p, "replace").unwrap_or(false);
    let rate = s.sequence_rate();
    let tick = |secs: f64| rate.snap_nearest(Tick::from_seconds_f64((secs + offset).max(0.0)));
    let chapters = chapter_spans(&timings);
    let mut new: Vec<(Tick, Tick, String, String, MarkerKind, Label)> = Vec::new();
    if want_chapters {
        for (title, a, b) in &chapters {
            new.push((tick(*a), tick(*b) - tick(*a), title.clone(), String::new(), MarkerKind::Chapter, Label::Mango));
        }
    }
    if want_sentences {
        for (i, c) in timings.cues.iter().enumerate() {
            new.push((tick(c.start), tick(c.end) - tick(c.start), format!("s{}", i + 1), c.text.clone(), MarkerKind::Comment, Label::Green));
        }
    }
    let ids = s.edit_sequence("Markers from Timings", |q, ctx, _| {
        if replace {
            q.markers.clear();
        }
        let ids: Vec<MarkerId> = new
            .into_iter()
            .map(|(start, duration, name, comment, kind, color)| {
                let id = MarkerId(ctx.alloc());
                q.markers.push(Marker { id, start, duration, name, comment, kind, color });
                id
            })
            .collect();
        q.markers.sort_by_key(|m| m.start);
        Ok(ids)
    })?;
    let r2 = |x: f64| (x * 1000.0).round() / 1000.0;
    let n_ch = if want_chapters { chapters.len() } else { 0 };
    let mut out = json!({
        "sentences": if want_sentences { timings.cues.len() } else { 0 },
        "chapters": chapters.iter().enumerate().take(n_ch).map(|(i, (title, a, b))| {
            let inside: Vec<usize> = timings.cues.iter().enumerate().filter(|(_, c)| c.start >= *a && c.start < *b).map(|(j, _)| j + 1).collect();
            let mut c = json!({"ref": format!("c{}", i + 1), "id": ids[i].0, "name": title, "start_s": r2(a + offset), "end_s": r2(b + offset)});
            if want_sentences && let (Some(f), Some(l)) = (inside.first(), inside.last()) {
                c["sentences"] = json!(format!("s{f}-s{l}"));
            }
            c
        }).collect::<Vec<_>>(),
        "use": "at/until: \"marker:c2\", \"marker:s14\", \"marker:s14:end\", \"marker:c2+0.5\"",
    });
    if n_ch == 0 && want_sentences {
        let (f, l) = (timings.cues.first(), timings.cues.last());
        out["span_s"] = json!([f.map(|c| r2(c.start + offset)), l.map(|c| r2(c.end + offset))]);
    }
    Ok(out)
}

/// The marker a reference names (see the module docs).
fn find_marker<'a>(q: &'a Sequence, r: &str) -> std::result::Result<&'a Marker, String> {
    let r = r.trim();
    let ms = &q.markers;
    if let Some(m) = ms.iter().find(|m| m.name == r) {
        return Ok(m);
    }
    if let Some(n) = r.strip_prefix(['c', 'C']).and_then(|n| n.parse::<usize>().ok()) {
        let chapters: Vec<&Marker> = ms.iter().filter(|m| m.kind == MarkerKind::Chapter).collect();
        return chapters.get(n.wrapping_sub(1)).copied().ok_or_else(|| format!("chapter c{n} does not exist ({} chapter markers)", chapters.len()));
    }
    if let Some(n) = r.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
        return ms.get(n.wrapping_sub(1)).ok_or_else(|| format!("marker #{n} does not exist ({} markers)", ms.len()));
    }
    if let Ok(id) = r.parse::<u64>()
        && let Some(m) = ms.iter().find(|m| m.id.0 == id)
    {
        return Ok(m);
    }
    let low = r.to_lowercase();
    if let Some(m) = ms.iter().find(|m| m.name.to_lowercase() == low) {
        return Ok(m);
    }
    let hits: Vec<&Marker> = ms.iter().filter(|m| m.name.to_lowercase().starts_with(&low)).collect();
    match hits.as_slice() {
        [m] => Ok(m),
        [] => Err(format!("no marker named `{r}`")),
        many => Err(format!("`{r}` matches {} markers: {}", many.len(), many.iter().take(5).map(|m| format!("`{}`", m.name)).collect::<Vec<_>>().join(", "))),
    }
}

/// A time param: seconds (a number) or a `"marker:<ref>[:end][+/-seconds]"` string, snapped to a frame.
pub fn resolve_time(s: &Session, cmd: &str, v: &Value) -> Result<Tick> {
    let rate = s.sequence_rate();
    if let Some(x) = v.as_f64() {
        if !x.is_finite() || x < 0.0 {
            return Err(bad(cmd, format!("a time must be seconds of at least 0, got {x}")));
        }
        return Ok(rate.snap_nearest(Tick::from_seconds_f64(x)));
    }
    let Some(text) = v.as_str() else { return Err(bad(cmd, format!("a time is seconds or \"marker:<ref>\", got {v}"))) };
    if let Some(t) = crate::notes::resolve_quote(s, cmd, text) {
        return t.map(|t| rate.snap_nearest(t));
    }
    let Some(r) = text.strip_prefix("marker:") else {
        return Err(bad(cmd, format!("`{text}`: a time is seconds, \"marker:<ref>\" (c3, s14, a marker name, #5; :end; +0.5) or \"quote:<words>\" (:end)")));
    };
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    // a name may itself hold `+` / `-` / `:end`: try the whole reference first
    let mut tries: Vec<(&str, f64)> = vec![(r, 0.0)];
    if let Some(i) = r.rfind(['+', '-'])
        && let Ok(d) = r[i..].parse::<f64>()
    {
        tries.push((&r[..i], d));
    }
    let mut err = String::new();
    for (name, shift) in tries {
        let (name, end) = match name.strip_suffix(":end") {
            Some(n) => (n, true),
            None => (name, false),
        };
        match find_marker(q, name) {
            Ok(m) => {
                let t = if end { m.start + m.duration } else { m.start };
                let t = Tick::from_seconds_f64((t.seconds() + shift).max(0.0));
                return Ok(rate.snap_nearest(t));
            }
            Err(e) if err.is_empty() => err = e,
            Err(_) => {}
        }
    }
    Err(bad(cmd, format!("`{text}`: {err}")))
}

/// Commands whose `at` / `until` / `offset` become their own time and duration params.
/// Second element: the duration param's unit (`true` = seconds, `false` = ticks, `None` = no
/// duration param).
fn cue_target(id: &str) -> Option<Option<bool>> {
    match id {
        "timeline.place" => Some(Some(false)),
        "podcast.graphic.new" | "podcast.graphic.add" => Some(Some(true)),
        "podcast.graphic.fromSpec" => Some(None),
        _ => None,
    }
}

/// Rewrite `at` (+ `offset` seconds) to `time` ticks and `until` to `duration` before `id` runs;
/// other commands and params are left alone.
/// Returns the link to record on the placed clip when `at` or `until` named a marker.
pub(crate) fn resolve_cue_params(s: &Session, id: &str, p: &mut Value) -> Result<Option<CueLink>> {
    let Some(dur_secs) = cue_target(id) else { return Ok(None) };
    let Some(o) = p.as_object_mut() else { return Ok(None) };
    if !o.contains_key("at") && !o.contains_key("until") {
        return Ok(None);
    }
    let marker_ref = |k: &str| o.get(k).and_then(Value::as_str).filter(|r| r.starts_with("marker:")).map(str::to_string);
    let (at_ref, until_ref) = (marker_ref("at"), marker_ref("until"));
    let offset = o.remove("offset").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let link = (at_ref.is_some() || until_ref.is_some()).then_some(CueLink { at: at_ref, offset, until: until_ref });
    let start = match o.remove("at") {
        Some(v) => {
            let t = resolve_time(s, id, &v)?;
            let t = s.sequence_rate().snap_nearest(Tick::from_seconds_f64((t.seconds() + offset).max(0.0)));
            for k in ["time", "frame", "seconds", "timecode"] {
                o.remove(k);
            }
            o.insert("time".into(), json!(t.0));
            t
        }
        None => crate::commands::time_p(s, &Value::Object(o.clone()), "").unwrap_or_else(|| s.playhead()),
    };
    if let Some(v) = o.remove("until") {
        let end = resolve_time(s, id, &v)?;
        if end <= start {
            return Err(bad(id, format!("`until` ({:.3} s) must be after the start ({:.3} s)", end.seconds(), start.seconds())));
        }
        let d = end - start;
        let Some(secs) = dur_secs else {
            // a spec: the root composition's duration is the graphic's length
            let root = o.get("spec").and_then(|sp| sp["root"].as_str()).map(str::to_string);
            let comp = root.and_then(|r| o.get_mut("spec")?.get_mut("comps")?.get_mut(&r)?.as_object_mut());
            let comp = comp.ok_or_else(|| bad(id, "`until` needs a `spec` with `root` and `comps`"))?;
            comp.insert("duration".into(), json!(d.seconds()));
            return Ok(link);
        };
        for k in ["duration", "durationSeconds"] {
            o.remove(k);
        }
        o.insert("duration".into(), if secs { json!(d.seconds()) } else { json!(d.0) });
    }
    Ok(link)
}

/// Record `link` on the clips a placing command returned (`clip`, or `clips`).
pub(crate) fn record_link(s: &mut Session, result: &Value, link: CueLink) {
    let ids: Vec<u64> = result["clip"].as_u64().into_iter().chain(result["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64)).collect();
    let Some(q) = s.active_sequence() else { return };
    let ids: Vec<ClipId> = ids.into_iter().map(ClipId).filter(|c| q.find_item(*c).is_some()).collect();
    if ids.is_empty() {
        return;
    }
    let p = std::sync::Arc::make_mut(&mut s.project);
    for c in ids {
        p.cue_links.insert(c, link.clone());
    }
}

/// `timeline.reflow`: clips placed on markers move back onto them (after the markers moved, e.g.
/// timings imported again with `replace`). A clip's `until` shortens it; a longer span keeps the
/// clip's length (reported). One undo step.
fn reflow(s: &mut Session, _: &Value) -> Result<Value> {
    const CMD: &str = "timeline.reflow";
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut moves = Vec::new();
    let mut lengths = Vec::new();
    let mut kept = Vec::new();
    let mut errors = Vec::new();
    for (clip, link) in &s.project.cue_links {
        let Some((track, ti)) = q.find_item(*clip) else { continue };
        let start = match &link.at {
            Some(r) => match resolve_time(s, CMD, &json!(r)) {
                Ok(t) => s.sequence_rate().snap_nearest(Tick::from_seconds_f64((t.seconds() + link.offset).max(0.0))),
                Err(e) => {
                    errors.push(format!("clip {}: {e}", clip.0));
                    continue;
                }
            },
            None => ti.start,
        };
        let mut dur = ti.duration;
        if let Some(r) = &link.until {
            match resolve_time(s, CMD, &json!(r)) {
                Ok(end) if end > start && end - start <= ti.duration => dur = end - start,
                Ok(end) if end > start => kept.push(clip.0),
                Ok(_) => errors.push(format!("clip {}: `{r}` is not after its start", clip.0)),
                Err(e) => errors.push(format!("clip {}: {e}", clip.0)),
            }
        }
        if start != ti.start {
            moves.push((*clip, track, start));
        }
        if dur != ti.duration {
            lengths.push((*clip, dur));
        }
    }
    let (n_moved, n_len) = (moves.len(), lengths.len());
    if n_moved + n_len > 0 {
        s.edit_sequence("Reflow to Markers", |q, ctx, _| {
            // lengths first (shorter never overlaps), then the moves (overwrite, like a drag)
            for (c, d) in &lengths {
                if let Some(ti) = q.all_tracks_mut().flat_map(|t| t.items.iter_mut()).find(|i| i.id == *c) {
                    ti.duration = *d;
                }
            }
            if !moves.is_empty() {
                edit::move_items_with_lineage(q, &moves, false, ctx)?;
            }
            Ok(())
        })?;
    }
    let mut out = json!({"moved": n_moved, "resized": n_len});
    if !kept.is_empty() {
        out["keptLength"] = json!(kept);
    }
    if !errors.is_empty() {
        out["errors"] = json!(errors);
    }
    Ok(out)
}

/// Ranges of `sequence.rippleDelete`: `{from, to}` or `ranges: [{from, to}]`.
fn ripple_ranges(s: &Session, p: &Value) -> Result<Vec<TimeRange>> {
    let one = |r: &Value| -> Result<TimeRange> {
        let (Some(a), Some(b)) = (r.get("from"), r.get("to")) else { return Err(bad(RIPPLE, "each range needs `from` and `to`")) };
        // a quote as `to` ends after its words (`:start`: where they start)
        let b = match b.as_str().and_then(|t| t.strip_prefix("quote:")).filter(|t| !t.ends_with(":end") && !t.ends_with(":start")) {
            Some(q) => crate::notes::quote_range(s, RIPPLE, q)?.end(),
            None => resolve_time(s, RIPPLE, b)?,
        };
        let a = resolve_time(s, RIPPLE, a)?;
        // a range that snaps to nothing (under a frame) is skipped, not an error
        if b < a {
            return Err(bad(RIPPLE, format!("`to` ({:.3} s) must be after `from` ({:.3} s)", b.seconds(), a.seconds())));
        }
        Ok(TimeRange::new(a, b - a))
    };
    match p.get("ranges").and_then(Value::as_array) {
        Some(list) if !list.is_empty() && list.len() <= 500 => list.iter().map(one).collect(),
        Some(_) => Err(bad(RIPPLE, "`ranges` is a list of 1-500 {from, to}")),
        None if p.get("from").is_some() => Ok(vec![one(p)?]),
        None if p.get("quote").is_some() => {
            let q = p["quote"].as_str().ok_or_else(|| bad(RIPPLE, "`quote` is the words to remove"))?;
            Ok(vec![crate::notes::quote_range(s, RIPPLE, q)?])
        }
        None => Err(bad(RIPPLE, "need `from` and `to` (seconds, \"marker:<ref>\" or \"quote:<words>\"), `quote`, or `ranges`")),
    }
}

/// Ripple the sequence markers for removing `r`: markers after it move up, a marker crossing it
/// shrinks, a marker inside it (or a point marker strictly inside) goes. Returns how many went.
pub fn ripple_markers_range(markers: &mut Vec<Marker>, r: TimeRange) -> usize {
    let (a, b) = (r.start, r.end());
    let map = |t: Tick| {
        if t <= a {
            t
        } else if t < b {
            a
        } else {
            t - r.duration
        }
    };
    let before = markers.len();
    markers.retain(|m| {
        let end = m.start + m.duration;
        let gone = if m.duration > Tick::ZERO { m.start >= a && end <= b } else { m.start > a && m.start < b };
        !gone
    });
    for m in markers.iter_mut() {
        let (s0, e0) = (map(m.start), map(m.start + m.duration));
        m.start = s0;
        m.duration = e0 - s0;
    }
    markers.sort_by_key(|m| m.start);
    before - markers.len()
}

/// `sequence.rippleDelete`.
/// Range edges within 2 frames of a clip edge move onto it, and ranges under 2 frames apart join:
/// a cut never leaves a 1-frame sliver of a clip or a 1-frame gap behind.
pub(crate) fn snap_ranges_to_edits(q: &assembly_project::Sequence, ranges: Vec<TimeRange>) -> Vec<TimeRange> {
    let fd = q.settings.frame_rate.tick_of(1);
    let tol = fd + fd;
    let mut edges: Vec<Tick> = q.all_tracks().filter(|t| !t.locked).flat_map(|t| t.items.iter().flat_map(|c| [c.start, c.end()])).collect();
    edges.push(Tick::ZERO);
    edges.sort();
    edges.dedup();
    let near = |t: Tick| edges.iter().copied().filter(|e| (*e - t).0.abs() < tol.0).min_by_key(|e| (*e - t).0.abs()).unwrap_or(t);
    let mut out: Vec<TimeRange> = Vec::new();
    for r in ranges {
        let (a, b) = (near(r.start), near(r.end()));
        if b <= a {
            continue;
        }
        match out.last_mut() {
            Some(last) if a - last.end() < tol => {
                let end = last.end().max(b);
                last.duration = end - last.start;
            }
            _ => out.push(TimeRange::new(a, b - a)),
        }
    }
    out
}

/// Gaps under 2 frames between neighbouring clips (left by edges that were off the frame grid)
/// close: the earlier clip runs on to the next one. Returns how many closed.
pub(crate) fn close_tiny_gaps(q: &mut Sequence) -> usize {
    let fd = q.settings.frame_rate.tick_of(1);
    let mut n = 0;
    for t in q.all_tracks_mut().filter(|t| !t.locked) {
        t.items.sort_by_key(|c| c.start);
        for i in 1..t.items.len() {
            let gap = t.items[i].start - t.items[i - 1].end();
            if gap > Tick::ZERO && gap < fd + fd {
                t.items[i - 1].duration += gap;
                n += 1;
            }
        }
    }
    n
}

/// A range that starts where a run of clips starts (the opening of a short or of the cut) and ends inside a
/// sentence would leave the cut opening mid-sentence: its end moves back to that sentence's start, and one
/// line further when the opening leans on it ("so ...", "he ..."). `apply` false only warns.
fn keep_openings(s: &Session, ranges: Vec<TimeRange>, apply: bool, notes: &mut Vec<String>) -> Vec<TimeRange> {
    let Some(q) = s.active_sequence() else { return ranges };
    let fd = q.settings.frame_rate.tick_of(1);
    let tol = fd + fd;
    let head = |a: Tick| {
        q.video_tracks
            .iter()
            .any(|t| t.items.iter().any(|c| (c.start - a).abs() <= tol && !t.items.iter().any(|o| o.start + tol < c.start && o.end() + tol > c.start)))
    };
    let words = crate::transcript::sequence_words(s);
    let said: Vec<crate::talk::Said> =
        words.iter().map(|w| crate::talk::Said { text: &w.text, start: w.start, end: w.end, speaker: w.speaker.as_deref() }).collect();
    ranges
        .into_iter()
        .filter_map(|r| {
            let (a, b) = (r.start, r.end());
            if !head(a) {
                return Some(r);
            }
            let (Some(i), Some(floor)) = (said.iter().position(|w| w.end > b), said.iter().position(|w| w.start >= a)) else { return Some(r) };
            if i <= floor {
                return Some(r);
            }
            let o = crate::talk::opening(&said, i, floor, Tick::from_seconds_f64(15.0));
            // a clean opening has nothing to say: the range stays as asked
            let Some(note) = crate::make_short::opening_note(&said, i, &o, b.seconds(), apply) else { return Some(r) };
            notes.push(note);
            if !apply || o.index == i {
                return Some(r);
            }
            let nb = crate::talk::lead_in(&said, o.index).max(a);
            if nb - a < tol {
                notes.push("(so nothing was removed there)".into());
                return None;
            }
            Some(TimeRange::new(a, nb - a))
        })
        .collect()
}

/// A range that would leave a piece of a picture clip shorter than a flash (qc's short-clip frames) beside it takes
/// that piece too: a remove never leaves a flash on screen. Graphics keep their own edges.
fn take_slivers(s: &Session, ranges: Vec<TimeRange>) -> Vec<TimeRange> {
    let Some(q) = s.active_sequence() else { return ranges };
    let short = Tick((q.settings.frame_rate.tick_of(1).0 as f64 * crate::qc::SHORT_CLIP_FRAMES) as i64);
    let clips: Vec<_> = q
        .video_tracks
        .iter()
        .filter(|t| t.enabled && !t.locked)
        .flat_map(|t| &t.items)
        .filter(|c| c.enabled && !s.project.podcast_graphics.contains_key(&c.item))
        .collect();
    ranges
        .into_iter()
        .map(|r| {
            let (mut a, mut b) = (r.start, r.end());
            for c in &clips {
                if c.start < a && a < c.end() && a - c.start < short {
                    a = c.start;
                }
                if c.start < b && b < c.end() && c.end() - b < short {
                    b = c.end();
                }
            }
            TimeRange::new(a, b - a)
        })
        .collect()
}

fn ripple_delete(s: &mut Session, p: &Value) -> Result<Value> {
    let ranges = edit::transcript::merge_ranges(ripple_ranges(s, p)?.into_iter().filter(|r| r.duration > Tick::ZERO).collect());
    let ranges = snap_ranges_to_edits(s.active_sequence().ok_or(EngineError::NoSequence)?, ranges);
    let mut opening = vec![];
    let ranges = keep_openings(s, ranges, p.get("sentenceStart") != Some(&json!(false)), &mut opening);
    let ranges = edit::transcript::merge_ranges(take_slivers(s, ranges));
    if ranges.is_empty() {
        let d = s.active_sequence().map_or(0.0, |q| (q.duration().seconds() * 1000.0).round() / 1000.0);
        let note = if opening.is_empty() { "the range(s) are under a frame long: nothing removed".to_string() } else { opening.join(" ") };
        // asked from outside (a line, a verb): nothing removed is a miss, said loudly with the fix
        if s.exec_depth == 1 {
            let fix = if opening.is_empty() { "give a range of at least 2 frames" } else { "\"sentenceStart\":false removes the range as asked" };
            return Err(bad(RIPPLE, format!("nothing removed (the sequence stays {d} s): {note}; {fix}")));
        }
        return Ok(json!({"removed_s": 0.0, "ranges": [], "markersRemoved": 0, "duration_s": d, "note": note}));
    }
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    // what the cut loses, not what was asked (a range past the end removes only up to the end)
    let d0 = s.active_sequence().map_or(Tick::ZERO, |q| q.duration());
    let mut markers_removed = 0;
    crate::podcast_sources::atomic(s, "Ripple Delete", |work| {
        let lineage = work.edit_sequence("Ripple Delete", |q, ctx, _| {
            let tracks: Vec<_> = q.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
            let mut lineage = Vec::new();
            for r in ranges.iter().rev() {
                lineage.extend(edit::extract_with_lineage(q, &tracks, *r, ctx).1);
                // captions that `extract` leaves alone (not sync-locked) move too
                for ct in q.caption_tracks.iter_mut().filter(|c| !c.locked && !c.sync_lock) {
                    edit::captions::extract_range(ct, *r);
                }
                markers_removed += ripple_markers_range(&mut q.markers, *r);
            }
            close_tiny_gaps(q);
            Ok(lineage)
        })?;
        crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
        Ok(Value::Null)
    })?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let mut out = json!({
        "removed_s": r3((d0 - q.duration()).max(Tick::ZERO).seconds()),
        "ranges": ranges.iter().map(|r| [r3(r.start.seconds()), r3(r.end().min(d0).seconds())]).collect::<Vec<_>>(),
        "markersRemoved": markers_removed,
        "duration_s": r3(q.duration().seconds()),
    });
    if !opening.is_empty() {
        out["opening"] = json!(opening);
    }
    Ok(out)
}

const GAP: &str = "sequence.insertGap";

/// `sequence.insertGap`: room at a time (default the start): everything from there on every unlocked track (clips,
/// graphics, music, captions) and the markers move later by `duration`; a clip across that time is split there.
fn insert_gap(s: &mut Session, p: &Value) -> Result<Value> {
    let d = f64_p(p, "duration")
        .or_else(|| f64_p(p, "durationSeconds"))
        .filter(|d| d.is_finite() && *d > 0.0 && *d <= 3600.0)
        .ok_or_else(|| bad(GAP, "need `duration`: the seconds of room to open (0-3600), e.g. {\"at\":0,\"duration\":3}"))?;
    let at = match p.get("at").or_else(|| p.get("seconds")) {
        Some(v) => resolve_time(s, GAP, v)?,
        None => Tick::ZERO,
    };
    let rate = s.sequence_rate();
    let dur = rate.snap_nearest(Tick::from_seconds_f64(d)).max(rate.tick_of(1));
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if at >= q.duration() {
        return Err(bad(
            GAP,
            format!("at={:.2}: the cut ends at {:.2} s; room opens before something (at=0 = the start)", at.seconds(), q.duration().seconds()),
        ));
    }
    let across = q.all_tracks().filter(|t| !t.locked).flat_map(|t| &t.items).any(|c| c.start < at && c.end() > at);
    let moved = q.all_tracks().filter(|t| !t.locked).flat_map(|t| &t.items).filter(|c| c.start >= at).count();
    crate::podcast_sources::atomic(s, "Insert Gap", |work| {
        if across {
            work.execute("timeline.razor", json!({"seconds": at.seconds()}))?;
        }
        work.edit_sequence("Insert Gap", |q, ctx, _| {
            for t in q.all_tracks_mut().filter(|t| !t.locked) {
                edit::shift_track_from(t, at, dur);
            }
            for ct in q.caption_tracks.iter_mut().filter(|c| !c.locked) {
                edit::captions::insert_gap(ct, at, dur, ctx);
            }
            for m in q.markers.iter_mut().filter(|m| m.start >= at) {
                m.start += dur;
            }
            Ok(())
        })?;
        Ok(Value::Null)
    })?;
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    Ok(json!({"at": r3(at.seconds()), "inserted_s": r3(dur.seconds()), "moved": moved, "split": across, "duration_s": r3(q.duration().seconds())}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: GAP,
            label: "Insert Gap (Make Room)",
            menu: &[],
            shortcut: None,
            params: r#"{"at":f64|"marker:<ref>"|"quote:<words>" (default 0, the start),"duration":f64 (seconds of room)} opens room at that time: everything from there on every unlocked track (clips, graphics, music, captions) and the markers moves later, a clip across it is split there; one undo step (e.g. a 3 s title before the talk: {"duration":3}); returns at, inserted_s, moved, duration_s"#,
            enabled: has_seq,
            run: insert_gap,
            journal: true,
        },
        CommandSpec {
            id: FROM,
            label: "Markers from Narration Timings",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str (timings JSON: sentences|items|segments|utterances [{start_s|start, end_s|end, text, chapter?}] + chapters? [{title, start_s}]; or SRT / WebVTT)?,"items":[{start_s, end_s, text, chapter?}]?,"chapters":bool? (true),"sentences":bool? (true),"offset":f64? (seconds where the narration starts on the timeline),"replace":bool? (clear the sequence markers first),"sequence":id?} chapter markers (named after the chapter, ref c1, c2...) and sentence markers (s1, s2..., text in the comment) in one undo step; returns chapters [{ref, id, name, start_s, end_s, sentences}] and the sentence count"#,
            enabled: has_seq,
            run: from_timings,
            journal: true,
        },
        CommandSpec {
            id: RIPPLE,
            label: "Ripple Delete Range",
            menu: &[],
            shortcut: None,
            params: r#"{"from":f64|"marker:<ref>"|"quote:<words>","to":(same; a quote ends after its words)|"quote":"<the words to remove>"|"ranges":[{from, to}] (1-500)} removes the time range(s) on every unlocked track (narration, clips, graphics, captions) and moves everything after up, markers too, in one undo step; seconds or "marker:s12", "marker:s12:end", "marker:c4+30"; a range starting at the opening of a run of clips (a short's start) that would leave it opening mid-sentence ends at that sentence's start instead (plus the line before when the opening leans on it; "sentenceStart":false only warns); returns removed_s, ranges, markersRemoved, duration_s, opening? (what moved and why)"#,
            enabled: has_seq,
            run: ripple_delete,
            journal: true,
        },
        CommandSpec {
            id: "timeline.reflow",
            label: "Reflow Clips to Markers",
            menu: &[],
            shortcut: None,
            params: r#"{} clips placed with at/until "marker:<ref>" move back onto those markers after the markers changed (e.g. markers.fromTimings {path, replace: true} with new timings); until shortens a clip, a longer span keeps its length (keptLength); one undo step; returns moved, resized"#,
            enabled: has_seq,
            run: reflow,
            journal: true,
        },
    ]
}
