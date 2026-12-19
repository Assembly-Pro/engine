//! Text-based editing commands (`transcript.*`): the Text panel ▸ Transcript tab.
//!
//! Transcripts belong to media items (`Project::transcripts`, media time); the sequence transcript
//! is derived from them ([`assembly_edit::transcript::sequence_words`]). Words of the sequence
//! transcript are addressed by index (`from`, `to`, inclusive), as `transcript.inspect` lists them.
//!
//! Transcripts come from `media.transcribe` (the built-in Parakeet speech-to-text, `transcribe.rs`)
//! or from outside (a service such as Deepgram) through `transcript.import`. The older built-in
//! Whisper speech-to-text was removed in V1 (code on the tag `archive/builtin-stt-20261114`).

use std::sync::Arc;

use serde_json::{Value, json};

use assembly_edit as edit;
use assembly_edit::transcript::{self as tx, CaptionRules, SeqWord};
use assembly_project::{CaptionFormat, CaptionTrack, ClipId, ItemId, ItemKind, TrackId, Transcript};
use assembly_time::{TICKS_PER_SECOND, Tick, TimeRange};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal }
}

/// `captions.setStyle` fields (`crate::captions::apply_style`); other `style` keys are look fields.
const SET_STYLE_KEYS: [&str; 16] = [
    "align",
    "anchor",
    "background",
    "backgroundColor",
    "color",
    "font",
    "highlightColor",
    "lineSpacing",
    "margin",
    "outline",
    "outlineColor",
    "reset",
    "shadow",
    "shadowColor",
    "size",
    "uppercase",
];

/// The words of the active sequence's transcript.
pub fn sequence_words(s: &Session) -> Vec<SeqWord> {
    match s.active_sequence() {
        Some(q) => tx::sequence_words(q, &s.project.transcripts),
        None => Vec::new(),
    }
}

/// The words heard through nested sequences on the active sequence (a timeline of nested shorts or
/// scenes): each enabled nest clip's own sequence transcript, mapped into this sequence's time and clamped
/// to the clip. Audio tracks first, then video tracks; a stretch is read once. Empty without nests.
pub(crate) fn nested_words(s: &Session) -> Vec<SeqWord> {
    s.active_sequence().map_or_else(Vec::new, |q| words_through_nests(&s.project, q, 0))
}

pub(crate) fn words_through_nests(project: &assembly_project::Project, q: &assembly_project::Sequence, depth: u8) -> Vec<SeqWord> {
    let mut out: Vec<SeqWord> = Vec::new();
    if depth >= 4 {
        return out;
    }
    let audio = q.audio_tracks.iter().filter(|t| !t.muted && t.enabled);
    let video = q.video_tracks.iter().filter(|t| t.enabled);
    // timeline ranges already read, per nested sequence (a nest's picture and sound clips read once)
    let mut read: Vec<(ItemId, TimeRange)> = Vec::new();
    for c in audio.chain(video).flat_map(|t| t.items.iter()) {
        if !c.enabled || c.reverse || c.frame_hold.is_some() || c.speed <= 0.0 {
            continue;
        }
        let Some(inner) = project.sequence(c.item) else { continue };
        let mut words = tx::sequence_words(inner, &project.transcripts);
        if words.is_empty() {
            words = words_through_nests(project, inner, depth + 1);
        }
        let to_tl = |t: Tick| c.start + Tick(((t - c.source_in).0 as f64 / c.speed).round() as i64);
        for w in words {
            let (a, b) = (to_tl(w.start), to_tl(w.end.max(w.start)));
            let mid = Tick(a.0 + (b.0 - a.0) / 2);
            if mid < c.start || mid >= c.end() || read.iter().any(|(item, r)| *item == c.item && r.contains(mid)) {
                continue;
            }
            out.push(SeqWord { start: a.max(c.start), end: b.min(c.end()).max(a.max(c.start)), clip: c.id, ..w });
        }
        read.push((c.item, c.range()));
    }
    out.sort_by_key(|w| (w.start, w.track));
    out
}

fn has_transcript(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if sequence_words(s).is_empty() { Err("the sequence has no transcript (import one with transcript.import first)".into()) } else { Ok(()) }
}

/// `transcript.createCaptions`: a transcript, or words heard through nested sequences (a timeline of shorts).
fn has_words_or_nests(s: &Session) -> std::result::Result<(), String> {
    if nested_words(s).is_empty() { has_transcript(s) } else { Ok(()) }
}

fn has_transcripts(s: &Session) -> std::result::Result<(), String> {
    if s.project.transcripts.is_empty() { Err("there are no transcripts".into()) } else { Ok(()) }
}

/// The media item behind a project item (subclips resolve to their parent).
pub(crate) fn media_item(s: &Session, item: ItemId) -> Option<ItemId> {
    match &s.project.item(item)?.kind {
        ItemKind::Media(_) => Some(item),
        ItemKind::Subclip { parent, .. } => media_item(s, *parent),
        _ => None,
    }
}

fn ids_p(p: &Value, k: &str) -> Option<Vec<ItemId>> {
    p.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(ItemId).collect())
}

/// `transcript.import` of one item (`{item, path|file|transcript}`): the native shape in ticks directly, anything
/// else through [`crate::edit_list::import`]. `transcript.set` (deprecated) is an alias of it.
pub(crate) fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let item = u64_p(p, "item").map(ItemId).ok_or_else(|| bad("transcript.import", "`item` is required"))?;
    let item = media_item(s, item).ok_or_else(|| bad("transcript.import", "no such media item"))?;
    // `file` (L9 name) is the same as `path`
    let aliased;
    let p = match (p.get("path"), p.get("file")) {
        (None, Some(f)) => {
            let mut q = p.clone();
            q["path"] = f.clone();
            aliased = q;
            &aliased
        }
        _ => p,
    };
    // a file, or a JSON shape other than the native one in ticks (Deepgram, Whisper, seconds…): transcript.import
    let native = p.get("transcript").and_then(|v| serde_json::from_value::<Transcript>(v.clone()).ok());
    let Some(mut t) = native.filter(|_| p.get("path").is_none()) else {
        if p.get("path").is_none() && p.get("transcript").is_none() {
            return Err(bad("transcript.import", "pass `path` (or `file`: a transcript file: Deepgram/Whisper JSON, SRT, VTT…) or `transcript` (JSON)"));
        }
        return crate::edit_list::import(s, p, "transcript.import");
    };
    if t.source.is_empty() {
        t.source = "imported".into();
    }
    t.normalize();
    t.check().map_err(|e| bad("transcript.import", e))?;
    s.edit("Set Transcript", move |pr, _| {
        pr.transcripts.insert(item, Arc::new(t));
        Ok(())
    })?;
    Ok(imported(s, item))
}

/// The `transcript.import` reply for one item: its words, span (media seconds) and speakers, and how to read it.
pub(crate) fn imported(s: &Session, item: ItemId) -> Value {
    let Some(t) = s.project.transcripts.get(&item) else { return json!({"item": item.0, "words": 0}) };
    let mut v = json!({"item": item.0, "words": t.words.len()});
    if let (Some(a), Some(b)) = (t.words.first(), t.words.last()) {
        v["span"] = json!([secs(a.start, 1), secs(b.end, 1)]);
    }
    if !t.speakers.is_empty() {
        v["speakers"] = json!(t.speakers.iter().map(|k| &k.name).collect::<Vec<_>>());
    }
    v["read"] = json!(format!("transcript.outline item={0} / transcript.search / transcript.read item={0} ranges=[[s,e],..] (source seconds)", item.0));
    v
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let items: Vec<ItemId> = match ids_p(p, "items").or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)])) {
        Some(v) => v.into_iter().filter_map(|i| media_item(s, i)).collect(),
        None => s.project.transcripts.keys().copied().collect(),
    };
    let n = items.iter().filter(|i| s.project.transcripts.contains_key(i)).count();
    if n == 0 {
        return Err(EngineError::Other("no transcript to delete".into()));
    }
    s.edit("Delete Transcript", move |pr, _| {
        for i in items {
            pr.transcripts.remove(&i);
        }
        Ok(())
    })?;
    Ok(json!({"deleted": n}))
}

fn word_json(i: usize, w: &SeqWord) -> Value {
    json!({"i": i, "text": w.text, "start": w.start.0, "end": w.end.0, "speaker": w.speaker, "clip": w.clip.0, "item": w.item.0, "confidence": w.confidence})
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let gap = Tick::from_seconds_f64(f64_p(p, "paragraphGapSeconds").unwrap_or(1.5));
    let paras: Vec<Value> = tx::paragraphs(&words, gap)
        .into_iter()
        .map(|r| {
            let text = words[r.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            json!({"from": r.start, "to": r.end - 1, "speaker": words[r.start].speaker, "start": words[r.start].start.0, "end": words[r.end - 1].end.0, "text": text})
        })
        .collect();
    let speakers: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for w in &words {
            if let Some(n) = &w.speaker
                && !v.contains(n)
            {
                v.push(n.clone());
            }
        }
        v
    };
    let current = tx::word_at(&words, s.playhead());
    Ok(json!({
        "words": words.iter().enumerate().map(|(i, w)| word_json(i, w)).collect::<Vec<_>>(),
        "paragraphs": paras,
        "speakers": speakers,
        "current": current,
        "items": s.project.transcripts.iter().map(|(i, t)| json!({"item": i.0, "words": t.words.len(), "language": t.language, "source": t.source, "speakers": t.speakers.iter().map(|k| &k.name).collect::<Vec<_>>()})).collect::<Vec<_>>(),
    }))
}

/// Seconds rounded to `d` decimals (compact replies).
fn secs(t: Tick, d: i32) -> f64 {
    let k = 10f64.powi(d);
    (t.0 as f64 / TICKS_PER_SECOND as f64 * k).round() / k
}

/// The word window `from`/`to` (word indices, inclusive) or `start`/`end` (seconds) as `lo..hi`, clamped to `words`.
fn window(words: &[SeqWord], p: &Value) -> (usize, usize) {
    let lo = match (u64_p(p, "from"), f64_p(p, "start")) {
        (Some(i), _) => i as usize,
        (None, Some(t)) => words.partition_point(|w| w.end <= Tick::from_seconds_f64(t)),
        _ => 0,
    }
    .min(words.len());
    let hi = match (u64_p(p, "to"), f64_p(p, "end")) {
        (Some(i), _) => (i as usize).saturating_add(1),
        (None, Some(t)) => words.partition_point(|w| w.start < Tick::from_seconds_f64(t)),
        _ => words.len(),
    }
    .min(words.len());
    (lo, hi)
}

/// Speaker names in order of first appearance (`sp` in compact replies indexes this list).
fn speaker_names(words: &[SeqWord]) -> Vec<String> {
    let mut speakers: Vec<String> = Vec::new();
    for n in words.iter().filter_map(|w| w.speaker.as_ref()) {
        if !speakers.contains(n) {
            speakers.push(n.clone());
        }
    }
    speakers
}

/// One space-free token per word, so word indices can be counted in compact `text`.
fn token(w: &SeqWord) -> String {
    match w.text.split_whitespace().collect::<Vec<_>>().join("\u{a0}") {
        t if t.is_empty() => "_".to_string(),
        t => t,
    }
}

fn sp_index(speakers: &[String], w: &SeqWord) -> Option<usize> {
    w.speaker.as_ref().and_then(|n| speakers.iter().position(|x| x == n))
}

/// Paragraphs for `transcript.read`: a speaker change or a pause of `gap` ends one, and so does a sentence end
/// once it is 15 s long (30 s at most), so a long monologue still has times every so often.
fn read_paragraphs(words: &[SeqWord], gap: Tick) -> Vec<std::ops::Range<usize>> {
    let (long, max) = (Tick::from_seconds_f64(15.0), Tick::from_seconds_f64(30.0));
    let mut out = Vec::new();
    for r in tx::paragraphs(words, gap) {
        let mut a = r.start;
        for i in r.start + 1..r.end {
            let len = words[i].start - words[a].start;
            if len >= max || (len >= long && words[i - 1].text.ends_with(['.', '?', '!'])) {
                out.push(a..i);
                a = i;
            }
        }
        out.push(a..r.end);
    }
    out
}

/// The word windows `transcript.read` returns, as sorted, merged `lo..hi` index ranges: `ranges` (several
/// `[start, end]` seconds at once), else the one `from`/`to` (word indices) or `start`/`end` (seconds) window.
fn read_windows(words: &[SeqWord], p: &Value) -> Result<Vec<(usize, usize)>> {
    let Some(rs) = p.get("ranges") else {
        let (lo, hi) = window(words, p);
        if hi < lo {
            return Err(bad("transcript.read", "the window ends before it starts (`to` < `from` or `end` < `start`)"));
        }
        return Ok(vec![(lo, hi)]);
    };
    let pair = |r: &Value| match r {
        Value::Array(a) if a.len() == 2 => Some((a[0].as_f64()?, a[1].as_f64()?)),
        Value::Object(_) => Some((f64_p(r, "start")?, f64_p(r, "end")?)),
        _ => None,
    };
    let mut out: Vec<(usize, usize)> = Vec::new();
    for r in rs.as_array().into_iter().flatten() {
        let (a, b) = pair(r).filter(|(a, b)| a <= b).ok_or_else(|| bad("transcript.read", format!("`ranges` are [start, end] seconds pairs, not {r}")))?;
        out.push(window(words, &json!({"start": a, "end": b})));
    }
    if out.is_empty() {
        return Err(bad("transcript.read", "`ranges` is a list of [start, end] seconds pairs"));
    }
    out.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (lo, hi) in out {
        match merged.last_mut() {
            Some(m) if lo <= m.1 => m.1 = m.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    Ok(merged)
}

/// `transcript.read` of `words` (one sequence or one media transcript) sized for an LLM. Paragraphs carry the
/// index of their first word, so word `i + k` is the k-th space-separated token of `text`; `t` (`times`) lists the
/// tokens' start times, `words` each word as `[text, start, end]`. `maxWords` caps the reply; `next` is the first
/// word left out (`from=next`).
fn read_words(words: &[SeqWord], p: &Value) -> Result<Value> {
    let gap = Tick::from_seconds_f64(f64_p(p, "paragraphGapSeconds").unwrap_or(1.5).clamp(0.1, 60.0));
    let windows = read_windows(words, p)?;
    let mut left = u64_p(p, "maxWords").map_or(5000, |n| n.clamp(1, 20_000) as usize);
    let with_words = bool_p(p, "words").unwrap_or(false);
    let times = !with_words && bool_p(p, "times").unwrap_or(true);
    let speakers = speaker_names(words);
    let mut paras: Vec<Value> = Vec::new();
    let mut next = None;
    for (lo, hi) in windows {
        let cap = lo.saturating_add(left).min(hi);
        left -= cap - lo;
        let part = words.get(lo..cap).unwrap_or_default();
        for r in read_paragraphs(part, gap) {
            let ws = &part[r.clone()];
            let (first, last) = (&ws[0], &ws[ws.len() - 1]);
            let mut v = json!({"i": lo + r.start, "s": secs(first.start, 2), "e": secs(last.end, 2),
                "text": ws.iter().map(token).collect::<Vec<_>>().join(" ")});
            if let Some(k) = sp_index(&speakers, first) {
                v["sp"] = json!(k);
            }
            if times {
                v["t"] = json!(ws.iter().map(|w| secs(w.start, 2)).collect::<Vec<_>>());
            }
            if with_words {
                v["words"] = json!(ws.iter().map(|w| json!([w.text, secs(w.start, 2), secs(w.end, 2)])).collect::<Vec<_>>());
            }
            paras.push(v);
        }
        if cap < hi {
            next = Some(cap);
            break;
        }
    }
    let mut key = "p = paragraphs: i = index of the first word (word i+k is token k of text), sp = index into speakers, s/e = start/end seconds".to_string();
    key.push_str(match (times, with_words) {
        (true, _) => ", t = each word's start",
        (_, true) => ", words = [text, start, end] each: lists in each p's words (the top-level words = how many)",
        _ => "; words=true adds each word's start/end",
    });
    Ok(json!({"key": key, "words": words.len(), "speakers": speakers, "p": paras, "next": next}))
}

/// `transcript.search`: matches of `query` (or, without one, the speaker turns) limited to `speaker`
/// and a `from`/`to` or `start`/`end` window, each with `context` words either side (`c` = index of the
/// first snippet word, so word `c + k` is token `k` of `text`; the match is in [brackets]). `from`/`to`
/// of a match can go straight into `sequence.cutList` `remove`/`keep`.
fn search(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.search";
    // `query`: a phrase, or several phrasings of one moment (each match says which: `q`)
    let queries: Vec<String> = match p.get("query") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(q)) => vec![q.clone()],
        Some(Value::Array(a)) if a.len() <= 10 => a
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| bad(CMD, "query: a phrase or a list of up to 10 phrases"))?,
        Some(_) => return Err(bad(CMD, "query: a phrase or a list of up to 10 phrases")),
    };
    let queries: Vec<String> = queries.into_iter().filter(|q| !q.trim().is_empty()).collect();
    let q = queries.first().map(String::as_str);
    let words = sequence_words(s);
    let speakers = speaker_names(&words);
    let speaker = match p.get("speaker") {
        None | Some(Value::Null) => None,
        Some(Value::String(n)) => Some(speakers.iter().position(|x| x == n).ok_or_else(|| bad(CMD, format!("no speaker `{n}` (speakers: {speakers:?})")))?),
        Some(v) => Some(
            v.as_u64()
                .map(|k| k as usize)
                .filter(|k| *k < speakers.len())
                .ok_or_else(|| bad(CMD, format!("`speaker` is a name or an index below {}", speakers.len())))?,
        ),
    };
    let windowed = ["from", "to", "start", "end"].iter().any(|k| p.get(*k).is_some());
    if q.is_none() && speaker.is_none() && !windowed {
        return Err(bad(CMD, "pass `query`, `speaker` or a window (`start`/`end` seconds, `from`/`to` words)"));
    }
    let (lo, hi) = window(&words, p);
    let context = u64_p(p, "context").map_or(6, |n| n.min(50) as usize);
    let limit = u64_p(p, "limit").map_or(20, |n| n.clamp(1, 500) as usize);
    let gap = Tick::from_seconds_f64(1.5);
    let found: Vec<(usize, std::ops::Range<usize>)> = if queries.is_empty() {
        tx::paragraphs(&words, gap).into_iter().map(|r| (0, r)).collect()
    } else {
        queries.iter().enumerate().flat_map(|(k, q)| tx::search(&words, q).into_iter().map(move |r| (k, r))).collect()
    };
    let (which, hits): (Vec<usize>, Vec<std::ops::Range<usize>>) =
        found.into_iter().filter(|(_, r)| r.start >= lo && r.end <= hi && speaker.is_none_or(|k| sp_index(&speakers, &words[r.start]) == Some(k))).unzip();
    let matches: Vec<Value> = hits
        .iter()
        .zip(&which)
        .take(limit)
        .map(|(r, k)| {
            // a speaker turn shows its first words only
            let (c, end) = match q {
                Some(_) => (r.start.saturating_sub(context), (r.end + context).min(words.len())),
                None => (r.start, (r.start + 2 * context.max(1)).min(r.end)),
            };
            let mut text: Vec<String> = words[c..end].iter().map(token).collect();
            text[r.start - c].insert(0, '[');
            let last = (r.end.min(end) - 1) - c;
            text[last].push(']');
            if end < r.end {
                text[last].push('…');
            }
            let mut v = json!({"from": r.start, "to": r.end - 1, "start": words[r.start].start.0, "end": words[r.end - 1].end.0,
                "s": secs(words[r.start].start, 2), "e": secs(words[r.end - 1].end, 2), "c": c, "text": text.join(" ")});
            if let Some(k) = sp_index(&speakers, &words[r.start]) {
                v["sp"] = json!(k);
            }
            // where it is in the footage: media item, source seconds, and the clip it is heard through
            let w = &words[r.start];
            if let Some(src) = s.project.transcripts.get(&w.item).and_then(|t| t.words.get(w.index)) {
                v["src"] = json!(secs(src.start, 2));
            }
            let l = &words[r.end - 1];
            if l.item == w.item
                && let Some(src) = s.project.transcripts.get(&l.item).and_then(|t| t.words.get(l.index))
            {
                v["srcEnd"] = json!(secs(src.end, 2));
            }
            v["m"] = json!(w.item.0);
            v["clip"] = json!(w.clip.0);
            if queries.len() > 1 {
                v["q"] = json!(queries.get(*k));
            }
            v
        })
        .collect();
    let mut out = json!({"speakers": speakers, "total": hits.len(), "more": hits.len().saturating_sub(limit), "matches": matches});
    // `footage: true` (or a query the sequence does not say): the media transcripts too, with where
    // each match is on the open sequence (`timeline`, empty = cut out / never placed).
    let footage = match p.get("footage") {
        None | Some(Value::Null) => q.is_some() && hits.is_empty() && !s.project.transcripts.is_empty(),
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "footage: true (search every media transcript too)"))?,
    };
    if footage {
        if q.is_none() {
            return Err(bad(CMD, "footage: needs a `query`"));
        }
        let tag = |q: &String, mut v: Vec<Value>| {
            if queries.len() > 1 {
                v.iter_mut().for_each(|h| h["q"] = json!(q));
            }
            v
        };
        let mut hits: Vec<Value> = queries.iter().flat_map(|q| tag(q, footage_hits(s, q, context, limit, false))).take(limit).collect();
        // nothing says it word for word: the closest stretches (most of the phrase's words), marked `close`
        if hits.is_empty() {
            hits = queries.iter().flat_map(|q| tag(q, footage_hits(s, q, context, limit, true))).take(limit).collect();
        }
        out["footage"] = json!(hits);
    }
    Ok(out)
}

/// Words never counted when matching a phrase loosely.
const LOOSE_SKIP: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "at", "is", "it", "its", "this", "that", "i", "you", "he", "she", "we", "they", "was",
    "were", "be", "so", "um", "uh", "like", "just", "for", "with", "as", "do", "did", "have", "has", "had", "my", "your",
];

/// Stretches that say most of a phrase's words (60%, at least two) close together, best first:
/// "the part where he talks about the refund" finds "...had to refund somebody...". A one-word phrase
/// has no close form (the exact search already matches its longer forms).
fn close_search(words: &[SeqWord], query: &str) -> Vec<std::ops::Range<usize>> {
    let q: Vec<String> = query.split_whitespace().map(assembly_project::transcript::normalize_word).filter(|w| !w.is_empty()).collect();
    let mut key: Vec<&String> = q.iter().filter(|w| !LOOSE_SKIP.contains(&w.as_str())).collect();
    key.dedup();
    if key.len() < 2 {
        return Vec::new();
    }
    let need = (key.len() * 6).div_ceil(10).max(2);
    let win = (q.len() * 2 + 4).max(8);
    let norm: Vec<String> = words.iter().map(SeqWord::normalized).collect();
    let same = |w: &str, k: &str| w == k || (k.len() >= 4 && w.starts_with(k));
    let is_key = |w: &str| key.iter().any(|k| same(w, k));
    let mut out: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    let mut i = 0;
    while i < norm.len() {
        if is_key(&norm[i]) {
            let end = (i + win).min(norm.len());
            let got = key.iter().filter(|k| norm[i..end].iter().any(|w| same(w, k))).count();
            if got >= need {
                let last = (i..end).rev().find(|&j| is_key(&norm[j])).unwrap_or(i);
                out.push((got, i..last + 1));
                i = last + 1;
                continue;
            }
        }
        i += 1;
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.0));
    out.into_iter().map(|(_, r)| r).collect()
}

/// `transcript.search {footage}`: matches in every media transcript (source seconds), each with the
/// timeline seconds and clips of the open sequence that show that moment.
fn footage_hits(s: &Session, q: &str, context: usize, limit: usize, close: bool) -> Vec<Value> {
    let mut out = Vec::new();
    for (item, tr) in &s.project.transcripts {
        let words: Vec<SeqWord> = tr
            .words
            .iter()
            .enumerate()
            .map(|(index, w)| SeqWord {
                text: w.text.clone(),
                start: w.start,
                end: w.end,
                clip: assembly_project::ClipId(0),
                item: *item,
                index,
                track: 0,
                speaker: tr.speaker_name(w),
                confidence: w.confidence,
            })
            .collect();
        for r in if close { close_search(&words, q) } else { tx::search(&words, q) } {
            if out.len() >= limit {
                return out;
            }
            let (c, end) = (r.start.saturating_sub(context), (r.end + context).min(words.len()));
            let mut text: Vec<String> = words[c..end].iter().map(token).collect();
            text[r.start - c].insert(0, '[');
            text[r.end - 1 - c].push(']');
            let t = words[r.start].start;
            let mut on = Vec::new();
            let mut clips = Vec::new();
            if let Some(seq) = s.active_sequence() {
                for it in seq.video_tracks.iter().chain(&seq.audio_tracks).flat_map(|t| &t.items) {
                    let speed = if it.speed > 0.0 { it.speed } else { 1.0 };
                    let src_end = it.source_in + Tick((it.duration.0 as f64 * speed) as i64);
                    let same = it.item == *item || media_item(s, it.item) == Some(*item);
                    if same && it.enabled && !it.reverse && t >= it.source_in && t < src_end {
                        let at = secs(it.start + Tick(((t - it.source_in).0 as f64 / speed) as i64), 2);
                        if !on.contains(&json!(at)) {
                            on.push(json!(at));
                        }
                        clips.push(it.id.0);
                    }
                }
            }
            let mut v = json!({"m": item.0, "src": secs(t, 2), "srcEnd": secs(words[r.end - 1].end, 2), "text": text.join(" "), "timeline": on});
            if close {
                v["close"] = json!(true);
            }
            if !clips.is_empty() {
                v["clips"] = json!(clips);
            }
            if let Some(n) = &words[r.start].speaker {
                v["speaker"] = json!(n);
            }
            out.push(v);
        }
    }
    out
}

/// Common words (4+ letters) never picked as outline keywords.
#[rustfmt::skip]
const STOP: &[&str] = &[
    "about", "actually", "also", "because", "been", "being", "could", "does", "doing", "even", "from", "going", "gonna", "have", "here",
    "into", "just", "kind", "know", "like", "mean", "more", "much", "only", "other", "over", "really", "right", "said", "some", "sort",
    "that", "that's", "their", "them", "then", "there", "there's", "these", "they", "they're", "thing", "things", "think", "this", "those",
    "very", "want", "well", "were", "what", "what's", "when", "where", "which", "will", "with", "would", "yeah", "your", "you're", "okay",
    "it's", "don't", "can't", "didn't", "doesn't", "maybe", "pretty", "something", "stuff", "than", "through", "while",
];

/// `transcript.outline`: the sequence transcript in blocks of about `seconds` (paragraphs are never
/// split), one line each: first/last word index, start/end seconds, speakers, the block's most
/// distinctive words (`kw`, tf-idf across blocks) and its first `head` words. Computed locally.
fn outline(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.outline";
    number_params(p, CMD, &["start", "end", "from", "to", "seconds", "head"])?;
    let media = match read_items_p(s, p, CMD)? {
        Some(items) => match items.as_slice() {
            [one] => Some(*one),
            _ => return Err(bad(CMD, "outline one media item at a time (`item`)")),
        },
        None => None,
    };
    let words = match media {
        Some(i) => media_words(s, i, CMD)?,
        None => Some(sequence_words(s)).filter(|w| !w.is_empty()).unwrap_or_else(|| nested_words(s)),
    };
    let (lo, hi) = window(&words, p);
    let part = words.get(lo..hi.max(lo)).unwrap_or_default();
    let block = Tick::from_seconds_f64(f64_p(p, "seconds").unwrap_or(60.0).clamp(1.0, 3600.0));
    let head = u64_p(p, "head").map_or(12, |n| n.min(100) as usize);
    let speakers = speaker_names(&words);
    let mut blocks: Vec<std::ops::Range<usize>> = Vec::new();
    for r in tx::paragraphs(part, Tick::from_seconds_f64(1.5)) {
        match blocks.last_mut() {
            Some(b) if part[r.start].start - part[b.start].start < block => b.end = r.end,
            _ => blocks.push(r),
        }
    }
    let norm: Vec<String> = part.iter().map(SeqWord::normalized).collect();
    let terms = |b: &std::ops::Range<usize>| {
        let mut m: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for w in &norm[b.clone()] {
            if w.chars().count() >= 4 && !STOP.contains(&w.as_str()) {
                *m.entry(w.as_str()).or_default() += 1;
            }
        }
        m
    };
    let tfs: Vec<_> = blocks.iter().map(terms).collect();
    let mut df: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for t in &tfs {
        for k in t.keys() {
            *df.entry(k).or_default() += 1;
        }
    }
    let n = blocks.len() as f64;
    let lines: Vec<Value> = blocks
        .iter()
        .zip(&tfs)
        .map(|(b, tf)| {
            let mut kw: Vec<(&str, f64)> = tf.iter().map(|(k, c)| (*k, *c as f64 * (1.0 + (n / df[k] as f64).ln()))).collect();
            kw.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
            let mut sp: Vec<usize> = Vec::new();
            for k in part[b.clone()].iter().filter_map(|w| sp_index(&speakers, w)) {
                if !sp.contains(&k) {
                    sp.push(k);
                }
            }
            let mut text = part[b.start..(b.start + head).min(b.end)].iter().map(token).collect::<Vec<_>>().join(" ");
            if b.len() > head {
                text.push('…');
            }
            json!({"i": lo + b.start, "to": lo + b.end - 1, "s": secs(part[b.start].start, 1), "e": secs(part[b.end - 1].end, 1), "sp": sp,
                "kw": kw.iter().take(4).map(|k| k.0).collect::<Vec<_>>(), "text": text})
        })
        .collect();
    let mut v = json!({
        "key": "lines: i/to = first/last word index (as transcript.read and sequence.cutList take), s/e = seconds, sp = speakers (indices), kw = distinctive words, text = first words",
        "words": words.len(), "speakers": speakers, "lines": lines,
    });
    if let Some(i) = media {
        v["item"] = json!(i.0);
        v["time"] = json!("media seconds");
    }
    Ok(v)
}

/// Timeline range of the words `from..=to` (frame-snapped outward).
fn range_p(s: &Session, p: &Value, cmd: &str) -> Result<TimeRange> {
    let words = sequence_words(s);
    let from = u64_p(p, "from").ok_or_else(|| bad(cmd, "`from` (word index) is required"))? as usize;
    let to = u64_p(p, "to").map(|n| n as usize).unwrap_or(from);
    tx::word_range(&words, from, to, s.sequence_rate()).ok_or_else(|| bad(cmd, format!("word index out of range (the transcript has {} words)", words.len())))
}

fn range_json(r: TimeRange) -> Value {
    json!({"start": r.start.0, "end": r.end().0})
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let r = range_p(s, p, "transcript.select")?;
    let fd = s.sequence_rate().frame_duration();
    s.edit_sequence("Mark Transcript Selection", |q, _, _| {
        q.mark_in = Some(r.start);
        q.mark_out = Some(r.end() - fd);
        Ok(())
    })?;
    s.set_playhead(r.start);
    Ok(range_json(r))
}

fn extract_or_lift(s: &mut Session, p: &Value, extract: bool) -> Result<Value> {
    let cmd = if extract { "transcript.extract" } else { "transcript.lift" };
    let r = range_p(s, p, cmd)?;
    let tg = s.targeting().targeted;
    let label = if extract { "Extract Text" } else { "Lift Text" };
    crate::podcast_sources::atomic(s, label, |work| {
        let seq = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let lineage = work.edit_sequence(label, |q, ctx, _| {
            let (_, lineage) = if extract { edit::extract_with_lineage(q, &tg, r, ctx) } else { edit::lift_with_lineage(q, &tg, r, ctx) };
            q.mark_in = None;
            q.mark_out = None;
            Ok(lineage)
        })?;
        crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
        work.set_playhead(r.start);
        Ok(Value::Null)
    })?;
    Ok(range_json(r))
}

/// Correct one word of the sequence transcript in its media transcript (every clip of that media
/// shows the fix); timing and speaker are kept.
fn edit_word(s: &mut Session, p: &Value) -> Result<Value> {
    let i = u64_p(p, "word").ok_or_else(|| bad("transcript.editWord", "`word` (index from transcript.inspect) is required"))? as usize;
    let text = str_p(p, "text")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| bad("transcript.editWord", "`text` is required (to remove a word, extract or lift it)"))?
        .to_string();
    let words = sequence_words(s);
    let w = words.get(i).ok_or_else(|| bad("transcript.editWord", "no such word"))?;
    let (item, index) = (w.item, w.index);
    let reply = json!({"word": i, "text": text});
    s.edit("Correct Transcript Word", move |pr, _| {
        let t = pr.transcripts.get_mut(&item).ok_or_else(|| bad("transcript.editWord", "no transcript for that clip"))?;
        let w = Arc::make_mut(t).words.get_mut(index).ok_or_else(|| bad("transcript.editWord", "no such word"))?;
        w.text = text;
        Ok(())
    })?;
    Ok(reply)
}

fn rename_speaker(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad("transcript.renameSpeaker", "`name` is required"))?.to_string();
    let item = u64_p(p, "item").map(ItemId).and_then(|i| media_item(s, i));
    // `speaker`: the current name (every transcript), or an index (needs `item`)
    let (old_name, index) = match p.get("speaker") {
        Some(Value::String(n)) => (Some(n.clone()), None),
        Some(v) if v.is_u64() => (None, v.as_u64().map(|n| n as usize)),
        _ => return Err(bad("transcript.renameSpeaker", "`speaker` (name, or index with `item`) is required")),
    };
    if index.is_some() && item.is_none() {
        return Err(bad("transcript.renameSpeaker", "a speaker index needs `item`"));
    }
    let mut n = 0;
    let mut next = s.project.transcripts.clone();
    for (i, t) in next.iter_mut() {
        if item.is_some_and(|x| x != *i) {
            continue;
        }
        let tt = Arc::make_mut(t);
        for (k, sp) in tt.speakers.iter_mut().enumerate() {
            if old_name.as_ref().is_some_and(|o| *o == sp.name) || index == Some(k) {
                sp.name = name.clone();
                n += 1;
            }
        }
    }
    if n == 0 {
        return Err(EngineError::Other("no such speaker".into()));
    }
    s.edit("Rename Speaker", move |pr, _| {
        pr.transcripts = next;
        Ok(())
    })?;
    Ok(json!({"renamed": n}))
}

/// The cuts `ranges` would make (merged), at most 50 with the words each removes, for dry runs.
fn cut_list(words: &[SeqWord], ranges: &[TimeRange]) -> Value {
    let merged = tx::merge_ranges(ranges.to_vec());
    let list: Vec<Value> = merged
        .iter()
        .take(50)
        .map(|r| {
            let text: Vec<&str> = words.iter().filter(|w| r.contains(w.start + (w.end - w.start).mul_ratio(1, 2))).map(|w| w.text.as_str()).collect();
            json!({"start": secs(r.start, 3), "end": secs(r.end(), 3), "text": text.join(" ")})
        })
        .collect();
    json!({"cuts": list, "more": merged.len().saturating_sub(50)})
}

fn remove_ranges(s: &mut Session, label: &str, ranges: Vec<TimeRange>, dry_run: bool) -> Result<Value> {
    let n = ranges.len();
    if dry_run {
        let total = tx::merge_ranges(ranges.clone()).iter().fold(Tick::ZERO, |a, r| a + r.duration);
        let mut v = cut_list(&sequence_words(s), &ranges);
        v["dryRun"] = json!(true);
        v["removed"] = json!(n);
        v["seconds"] = json!(secs(total, 3));
        return Ok(v);
    }
    if n == 0 {
        return Ok(json!({"removed": 0, "ticks": 0}));
    }
    let total = s.edit_sequence(label, |q, ctx, _| Ok(tx::ripple_delete_ranges(q, ranges, ctx)))?;
    Ok(json!({"removed": n, "ticks": total.0, "seconds": total.0 as f64 / TICKS_PER_SECOND as f64}))
}

fn remove_pauses(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let (ranges, kept) = find_pauses(s, &words, p);
    let mut v = remove_ranges(s, "Remove Pauses", ranges, bool_p(p, "dryRun").unwrap_or(false))?;
    if !kept.is_empty() {
        v["pausesKept"] = json!(kept);
    }
    Ok(v)
}

/// The pauses to shorten (`p`: {minSeconds?, keepSeconds?}): the clean-cut rules on the pauses heard in the sound
/// ([`crate::clean_cut`]: by class unless `minSeconds` is given) when every clip the words come from is analysed,
/// else the transcript's gaps (minSeconds 1 s, keepSeconds 0.15 s) that are quiet in the sound too.
fn find_pauses(s: &Session, words: &[SeqWord], p: &Value) -> (Vec<TimeRange>, Vec<Value>) {
    let rules = pause_rules(p);
    if let Some(r) = sound_pauses(s, words, &rules) {
        return (r, Vec::new());
    }
    let min = Tick::from_seconds_f64(f64_p(p, "minSeconds").unwrap_or(1.0));
    let keep = Tick::from_seconds_f64(f64_p(p, "keepSeconds").unwrap_or(0.15));
    quiet_pauses(s, words, tx::find_pauses(words, min, keep, s.sequence_rate()))
}

/// The clean-cut rules of a pause pass (`p`: {minSeconds?, keepSeconds?}).
fn pause_rules(p: &Value) -> crate::clean_cut::Rules {
    crate::clean_cut::Rules { pauses: Some(f64_p(p, "minSeconds").filter(|x| *x > 0.0)), keep: f64_p(p, "keepSeconds"), fillers: vec![] }
}

/// The pause cuts of the clean-cut rules in every clip the words come from, as sequence ranges on whole frames
/// (each edge sits >= 60 ms inside the quiet, so the rounding stays in it); the snap leaves those joins. None: a
/// clip's sound is not analysed, or it plays reversed.
fn sound_pauses(s: &Session, words: &[SeqWord], rules: &crate::clean_cut::Rules) -> Option<Vec<TimeRange>> {
    let rate = s.sequence_rate();
    let (mut out, mut marks) = (Vec::new(), Vec::new());
    for (it, an) in analysed_clips(s, words)? {
        let a = it.source_in.seconds();
        let b = a + it.duration.seconds() * it.speed;
        let to_seq = |src: f64| rate.snap_nearest(it.start + Tick::from_seconds_f64((src - a) / it.speed));
        let to_src = |t: Tick| a + (t - it.start).seconds() * it.speed;
        for (o, i) in crate::clean_cut::pause_cuts(&an, a, b, rules) {
            let (so, si) = (to_seq(o), to_seq(i));
            if si > so {
                out.push(TimeRange::from_bounds(so, si));
                marks.push((it.item.0, to_src(so), to_src(si)));
            }
        }
    }
    crate::audio_snap::PLANNED.with(|m| m.borrow_mut().extend(marks));
    Some(out)
}

/// Each clip the words come from with its sound analysis (clean-cut version). None: a clip's sound is not analysed,
/// or it plays reversed.
fn analysed_clips(s: &Session, words: &[SeqWord]) -> Option<Vec<(assembly_project::TrackItem, Arc<crate::audio_analysis::Analysis>)>> {
    let q = s.active_sequence()?;
    let mut clips: Vec<ClipId> = Vec::new();
    for w in words {
        if !clips.contains(&w.clip) {
            clips.push(w.clip);
        }
    }
    let mut out = Vec::new();
    for c in clips {
        let (_, it) = q.find_item(c)?;
        if it.reverse || !it.speed.is_finite() || it.speed <= 0.0 {
            return None;
        }
        let an = crate::audio_analysis::for_item(s, it.item).filter(|an| an.version >= crate::audio_analysis::CLEAN_CUT_VERSION)?;
        out.push((it.clone(), an));
    }
    Some(out)
}

/// The pauses heard in the open cut where the pause pass looks for them ([`sound_pauses`]: inside each clip the
/// words come from), as (sequence seconds, seconds long), and how many of them pass `p` (a pause pass's params)
/// would still shorten. None: a clip's sound is not analysed, or it plays reversed.
pub(crate) fn heard_pauses(s: &Session, words: &[SeqWord], p: &Value) -> Option<(Vec<(f64, f64)>, usize)> {
    let rules = pause_rules(p);
    let (mut out, mut left) = (Vec::new(), 0);
    for (it, an) in analysed_clips(s, words)? {
        let a = it.source_in.seconds();
        let b = a + it.duration.seconds() * it.speed;
        for (o, i) in crate::clean_cut::inner_pauses(&an, a, b) {
            out.push((it.start.seconds() + (o - a) / it.speed, (i - o) / it.speed));
        }
        left += crate::clean_cut::pause_cuts(&an, a, b, &rules).len();
    }
    Some((out, left))
}

/// The longest kept stretch with no word in it that is cut together with the cuts on both sides.
const WORDLESS_GAP: f64 = 0.4;

/// Two cuts with only a short stretch with no word between them (the air left after a cut filler, the pause between
/// two cut fillers) become one cut. Kept alone, that stretch is a sliver of sound with no word the snap can place
/// its cuts against, so both cuts stayed where the transcript put them, often inside the filler's sound. The one
/// cut left gets its pause from the snap. Only next to a cut the command found itself (`found`: fillers, pauses);
/// a stretch kept between two given ranges stays. `ranges` are merged and sorted.
fn join_wordless_gaps(ranges: Vec<TimeRange>, words: &[SeqWord], found: &[TimeRange]) -> Vec<TimeRange> {
    let ours = |r: &TimeRange| found.iter().any(|f| f.start < r.end() && r.start < f.end());
    let mut out: Vec<TimeRange> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = out.last_mut() {
            let (a, b) = (last.end(), r.start);
            let wordless = !words.iter().any(|w| {
                let mid = w.start + Tick((w.end - w.start).0 / 2);
                a <= mid && mid < b
            });
            if b >= a && (b - a).seconds() <= WORDLESS_GAP && wordless && (ours(last) || ours(&r)) {
                *last = TimeRange::from_bounds(last.start, r.end().max(last.end()));
                continue;
            }
        }
        out.push(r);
    }
    out
}

/// Loud sound in a pause that keeps it (seconds, and share of the pause).
const PAUSE_SOUND: (f64, f64) = (0.2, 0.3);

/// The pauses (gaps between words) that are quiet in the AUDIO too. A gap with no words that sounds as loud
/// as the voice (the other person talking over, words the transcriber dropped) is not a pause: it stays,
/// and is listed `{at, seconds, loudSeconds, why}` (sequence seconds). Pauses with no analysis (no sound,
/// no file) or across an edit are cut as before.
fn quiet_pauses(s: &Session, words: &[SeqWord], ranges: Vec<TimeRange>) -> (Vec<TimeRange>, Vec<Value>) {
    let (mut cut, mut kept) = (Vec::new(), Vec::new());
    for r in ranges {
        let pair = words.windows(2).find(|w| w[0].end <= r.start && w[1].start >= r.end() && w[0].clip == w[1].clip && w[0].item == w[1].item);
        let src = |w: &SeqWord, end: bool| {
            s.project.transcripts.get(&w.item).and_then(|t| t.words.get(w.index)).map(|x| if end { x.end.seconds() } else { x.start.seconds() })
        };
        let loud = pair.and_then(|w| {
            let (a, b) = (&w[0], &w[1]);
            let (sa, sb) = (src(a, true)?, src(b, false)?);
            let span = (b.start - a.end).seconds();
            if span <= 0.0 {
                return None;
            }
            // sequence time -> source time, linearly between the two words (sped clips too)
            let at = |t: Tick| sa + (t - a.end).seconds() / span * (sb - sa);
            let (s0, s1) = (at(r.start), at(r.end()));
            let an = crate::audio_analysis::for_item(s, a.item)?;
            let loud: f64 = an.untranscribed.iter().map(|q| (q[1].min(s1) - q[0].max(s0)).max(0.0)).sum();
            Some((loud, s1 - s0))
        });
        match loud {
            Some((loud, len)) if loud >= PAUSE_SOUND.0 && loud >= PAUSE_SOUND.1 * len => kept.push(json!({
                "at": secs(r.start, 3),
                "seconds": secs(r.duration, 3),
                "loudSeconds": (loud * 100.0).round() / 100.0,
                "why": "as loud as the voice with no words in the transcript (crosstalk or missed speech): kept",
            })),
            _ => cut.push(r),
        }
    }
    (cut, kept)
}

fn remove_fillers(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let fillers: Vec<String> = match p.get("fillers").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        None => tx::DEFAULT_FILLERS.iter().map(|f| f.to_string()).collect(),
    };
    let hits = tx::find_fillers(&words, &fillers);
    let ranges = tx::filler_ranges(&words, &hits, s.sequence_rate());
    remove_ranges(s, "Remove Filler Words", ranges, bool_p(p, "dryRun").unwrap_or(false))
}

/// Ranges of a cut list entry list: `{"from":word,"to":word?}` (frame-snapped outward) or
/// `{"start":s,"end":s}` seconds (snapped to the nearest frames).
fn cut_ranges(s: &Session, words: &[SeqWord], p: &Value, key: &str) -> Result<Vec<TimeRange>> {
    const CMD: &str = "sequence.cutList";
    let rate = s.sequence_rate();
    let list = match p.get(key) {
        None => return Ok(Vec::new()),
        Some(Value::Array(a)) if !a.is_empty() => a,
        Some(_) => return Err(bad(CMD, format!("`{key}` must be a non-empty list of ranges, e.g. [{{\"from\":3,\"to\":5}}]"))),
    };
    let mut out = Vec::new();
    for (i, e) in list.iter().enumerate() {
        let r = if let Some(a) = u64_p(e, "from") {
            let b = u64_p(e, "to").unwrap_or(a);
            tx::word_range(words, a as usize, b as usize, rate)
                .ok_or_else(|| bad(CMD, format!("{key}[{i}]: word index out of range (the transcript has {} words)", words.len())))?
        } else if e["start"].is_string() || e["end"].is_string() {
            // "marker:<ref>" (narration markers, see `narration`) or seconds
            let t = |k: &str| e.get(k).ok_or_else(|| bad(CMD, format!("{key}[{i}] needs `{k}`"))).and_then(|v| crate::narration::resolve_time(s, CMD, v));
            let (a, b) = (t("start")?, t("end")?);
            if b <= a {
                return Err(bad(CMD, format!("{key}[{i}]: end must be after start")));
            }
            TimeRange::from_bounds(a, b)
        } else {
            let (a, b) = (f64_p(e, "start").filter(|x| x.is_finite()), f64_p(e, "end").filter(|x| x.is_finite()));
            let (a, b) = a
                .zip(b)
                .filter(|(a, b)| b > a && *a >= 0.0)
                .ok_or_else(|| bad(CMD, format!("{key}[{i}] needs from/to word indices or start < end seconds")))?;
            TimeRange::from_bounds(rate.snap_nearest(Tick::from_seconds_f64(a)), rate.snap_nearest(Tick::from_seconds_f64(b)))
        };
        out.push(r);
    }
    Ok(out)
}

/// `sequence.cutList`: a whole cut list in one command and one Undo. Every range is resolved against
/// the sequence as it is now (so word indices from one `transcript.read` stay valid), then all are
/// removed together: `remove` ranges, everything outside `keep` ranges (a paper edit), filler words
/// (`fillers`: true or a list) and long pauses (`pauses`: true or {minSeconds, keepSeconds}).
/// `ripple: false` lifts instead (leaves gaps); `dryRun` only reports the cuts (the list of them comes only with a dry run).
fn cut_list_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(key) =
        p.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !matches!(k.as_str(), "remove" | "keep" | "fillers" | "pauses" | "ripple" | "dryRun"))
    {
        return Err(bad("sequence.cutList", format!("unknown parameter `{key}` (remove, keep, fillers, pauses, ripple, dryRun)")));
    }
    let words = sequence_words(s);
    let rate = s.sequence_rate();
    let before = s.active_sequence().map(|q| q.duration()).ok_or(EngineError::NoSequence)?;
    let mut ranges = cut_ranges(s, &words, p, "remove")?;
    if p.get("keep").is_some() {
        let keep = tx::merge_ranges(cut_ranges(s, &words, p, "keep")?);
        let mut at = Tick::ZERO;
        for k in keep.iter().chain(std::iter::once(&TimeRange::from_bounds(before, before))) {
            if k.start > at {
                ranges.push(TimeRange::from_bounds(at, k.start.min(before)));
            }
            at = at.max(k.end());
        }
    }
    let fillers: Option<Vec<String>> = match p.get("fillers") {
        Some(Value::Bool(true)) => Some(tx::DEFAULT_FILLERS.iter().map(|f| f.to_string()).collect()),
        Some(Value::Array(a)) => Some(a.iter().filter_map(Value::as_str).map(str::to_string).collect()),
        _ => None,
    };
    // the cuts this command finds itself (fillers, pauses), as opposed to the ranges it was given
    let mut found: Vec<TimeRange> = Vec::new();
    if let Some(f) = fillers {
        found.extend(tx::filler_ranges(&words, &tx::find_fillers(&words, &f), rate));
    }
    let mut pauses_kept = Vec::new();
    if let Some(ps) = p.get("pauses").filter(|v| v.as_bool() != Some(false) && !v.is_null()) {
        let (quiet, kept) = find_pauses(s, &words, ps);
        found.extend(quiet);
        pauses_kept = kept;
    }
    ranges.extend(found.iter().copied());
    // clamped to the sequence, so the reported totals are what is really removed
    let ranges: Vec<TimeRange> = tx::merge_ranges(ranges)
        .into_iter()
        .filter(|r| r.start < before)
        .map(|r| TimeRange::from_bounds(r.start, r.end().min(before)))
        .filter(|r| r.duration > Tick::ZERO)
        .collect();
    let ranges = join_wordless_gaps(ranges, &words, &found);
    let ripple = bool_p(p, "ripple").unwrap_or(true);
    // no 1-frame slivers or gaps next to the existing edits
    let ranges = if ripple { crate::narration::snap_ranges_to_edits(s.active_sequence().ok_or(EngineError::NoSequence)?, ranges) } else { ranges };
    let total = ranges.iter().fold(Tick::ZERO, |a, r| a + r.duration);
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    // the cut list itself only on a dry run; applying replies with the totals
    let mut v = if dry_run { cut_list(&words, &ranges) } else { json!({}) };
    let after = if ripple { before - total } else { before };
    v["removedSeconds"] = json!(secs(total, 3));
    v["durationBefore"] = json!(secs(before, 3));
    v["durationAfter"] = json!(secs(after, 3));
    v["count"] = json!(ranges.len());
    if !pauses_kept.is_empty() {
        v["pausesKept"] = json!(pauses_kept);
    }
    if dry_run || ranges.is_empty() {
        v["dryRun"] = json!(dry_run);
        return Ok(v);
    }
    s.edit_sequence("Apply Cut List", |q, ctx, _| {
        if ripple {
            // sequence markers ride along (narration chapters / sentences stay on their words)
            for r in tx::merge_ranges(ranges.clone()).iter().rev() {
                crate::narration::ripple_markers_range(&mut q.markers, *r);
            }
            tx::ripple_delete_ranges(q, ranges, ctx);
            crate::narration::close_tiny_gaps(q);
        } else {
            let tracks: Vec<TrackId> = q.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
            for r in ranges {
                edit::lift(q, &tracks, r, ctx);
            }
        }
        Ok(())
    })?;
    Ok(v)
}

/// `transcript.createCaptions` `cuts` (default on): the speaker's shot changes no caption crosses.
fn caption_cuts(s: &Session, words: &[SeqWord], p: &Value) -> Vec<Tick> {
    match s.active_sequence() {
        Some(q) if bool_p(p, "cuts").unwrap_or(true) => tx::speaker_cuts(q, words),
        _ => Vec::new(),
    }
}

/// `transcript.createCaptions` `numbers` (default on): spoken numbers as numerals, only when every
/// transcript the words come from is English.
fn caption_numbers(s: &Session, words: &[SeqWord], p: &Value) -> bool {
    bool_p(p, "numbers").unwrap_or(true) && words.iter().all(|w| s.project.transcripts.get(&w.item).is_some_and(|t| tx::is_english(&t.language)))
}

fn create_captions(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.createCaptions";
    // `style.y` in frame pixels (over 1) is that height as a share of the frame
    let mut px_y = p.clone();
    if let (Some(y), Some(h)) = (p.pointer("/style/y").and_then(Value::as_f64).filter(|y| *y > 1.0), s.active_sequence().map(|q| q.settings.height))
        && let Some(o) = px_y.get_mut("style").and_then(Value::as_object_mut)
    {
        o.insert("y".into(), json!(y / f64::from(h.max(1))));
    }
    let p = &px_y;
    let mut words = sequence_words(s);
    // a timeline of nested sequences (shorts, scenes) is captioned from the words heard through its nests
    if words.is_empty() {
        words = nested_words(s);
    }
    let d = CaptionRules::default();
    // the look: a bundled preset (`"karaoke"`, `"pill-pop:yellow"`), else the default look for the frame (`presets::default_look`)
    let base = match str_p(p, "preset") {
        None => s.active_sequence().map(|q| assembly_captions::presets::default_look(q.settings.width, q.settings.height)).unwrap_or_default(),
        Some(n) => assembly_captions::presets::look(n, str_p(p, "variant")).map_err(|e| bad(CMD, e))?,
    };
    // Captions made again into a track of the same name with the same look (the same preset, or
    // none again) start from that track's look, so changes made by hand (size, place, colours)
    // stay; another preset gives that preset's look.
    let name = str_p(p, "name").unwrap_or("Transcript").to_string();
    let replace = bool_p(p, "replace").unwrap_or(true);
    let kept = replace
        .then(|| s.active_sequence().and_then(|q| q.caption_tracks.iter().find(|t| t.name == name && !t.locked)).map(|t| t.style.clone()))
        .flatten()
        .filter(|o| o.preset == base.preset);
    let mut style = kept.unwrap_or(base);
    if let Some(o) = p.get("style").and_then(Value::as_object) {
        crate::captions::apply_style(&mut style, &Value::Object(o.clone()))?;
        // any other key is a look field (captions.setLook: "active", "key", "weight", "y"...), so one call sets a whole look
        let look: serde_json::Map<String, Value> =
            o.iter().filter(|(k, _)| !SET_STYLE_KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        if !look.is_empty() {
            style = assembly_project::merge_look(&style, &Value::Object(look)).map_err(|e| bad("transcript.createCaptions", e))?;
        }
    }
    if let Some(c) = p.get("highlight").filter(|v| v.is_string()) {
        crate::captions::apply_style(&mut style, &json!({"highlightColor": c}))?;
        // a look with its own active-word style takes the colour there
        if !style.active.is_empty() {
            style.active.color = style.highlight;
        }
    }
    match p.get("highlight") {
        // the spoken word drawn bold in the text colour, unless the look already lights words
        Some(Value::Bool(true)) if !style.lights_words() => style.highlight = Some(style.color),
        Some(Value::Bool(false)) => {
            style.highlight = None;
            style.active = Default::default();
            style.upcoming = Default::default();
            style.spoken = Default::default();
        }
        _ => {}
    }
    let highlight = style.lights_words();
    let g = style.group;
    let (max_chars, lines) = (g.max_chars.map_or(d.max_chars, |n| n as usize), g.lines.map_or(d.lines, |n| n as usize));
    let mut rules = CaptionRules {
        max_chars: u64_p(p, "maxChars").map(|n| n.clamp(1, 200) as usize).unwrap_or(max_chars),
        lines: u64_p(p, "lines").map(|n| n.clamp(1, 4) as usize).unwrap_or(lines),
        min_duration: f64_p(p, "minSeconds").map(|x| Tick::from_seconds_f64(x.clamp(0.0, 60.0))).unwrap_or(d.min_duration),
        max_duration: f64_p(p, "maxSeconds").map(|x| Tick::from_seconds_f64(x.clamp(0.1, 60.0))).unwrap_or(d.max_duration),
        gap_frames: p.get("gapFrames").and_then(Value::as_i64).map(|n| n.clamp(0, 300)).unwrap_or(d.gap_frames),
        break_pause: d.break_pause,
        cuts: caption_cuts(s, &words, p),
        numbers: caption_numbers(s, &words, p),
        max_words: u64_p(p, "maxWords").or(g.max_words.map(u64::from)).map_or(0, |n| n.min(1000) as usize),
    };
    let mut blocks = tx::caption_blocks(&words, &rules, s.sequence_rate());
    // a size the call sets: every page draws in the lines it was given (a bigger size would wrap a line onto more,
    // too tall to place clear of faces): fewer characters per line until it does
    let sized = p.pointer("/style/size").is_some_and(Value::is_number);
    if let Some((w, h)) = s.active_sequence().filter(|_| sized).map(|q| (q.settings.width as usize, q.settings.height as usize)) {
        // measured in the safe zone the captions are drawn in (placement gives a tall frame every app's zone)
        let mut drawn = style.clone();
        if let Some(v) = p.get("safe").filter(|v| !v.is_null()) {
            drawn.reserve = crate::caption_place::safe_reserve(v, h as u32, CMD)?;
            drawn.platform = None;
        } else if drawn.platform.is_none() && drawn.reserve.is_none() && h > w {
            drawn.platform = Some(assembly_project::safe_zone::SafePlatform::All);
        }
        while rules.max_chars > 1 && blocks.iter().any(|b| assembly_captions::draw::drawn_lines(&b.text, &drawn, w, h) > b.text.lines().count().max(1)) {
            rules.max_chars -= 1;
            blocks = tx::caption_blocks(&words, &rules, s.sequence_rate());
        }
    }
    let format = str_p(p, "format").and_then(CaptionFormat::from_name).unwrap_or_default();
    let n = blocks.len();
    let speaker_colors = bool_p(p, "speakerColors").unwrap_or(false);
    // key words: one per caption, picked automatically, when the look styles key words (or `keyWords: "auto"`)
    let auto_keys = match p.get("keyWords") {
        None => !style.key.is_empty(),
        Some(Value::String(k)) if k == "auto" => true,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(k)) if k == "none" => false,
        Some(v) => return Err(bad(CMD, format!("`keyWords` is \"auto\" or \"none\", not {v}"))),
    };
    // Captions made again (after an edit) replace the track of the same name in place, with its
    // hand corrections; `replace: false` adds a new track instead.
    let mut fixed = 0;
    // word fixes saved with `captions fix=` (kept in the project, so a cut made again still gets them)
    let saved = crate::captions::saved_fixes(&s.project);
    let mut saved_hits = 0;
    let (tid, replaced) = s.edit_sequence("Create Captions", |q, ctx, st| {
        let old = if replace { q.caption_tracks.iter().position(|t| t.name == name && !t.locked) } else { None };
        let tid = old.map_or_else(|| TrackId(ctx.alloc()), |i| q.caption_tracks[i].id);
        let mut t = CaptionTrack::new(tid, name, format);
        t.style = style;
        if let Some(o) = old.map(|i| &q.caption_tracks[i]) {
            t.corrections = o.corrections.clone();
            t.enabled = o.enabled;
            t.sync_lock = o.sync_lock;
            t.language = o.language.clone();
        }
        t.captions = tx::blocks_to_captions(&blocks, &words, rules.numbers, ctx);
        fixed = crate::captions::apply_corrections(&mut t);
        saved_hits = crate::captions::fix_track(&mut t, &saved).iter().sum::<usize>();
        if speaker_colors {
            assembly_edit::caption_speech::color_speakers(&mut t, None);
        }
        if auto_keys {
            assembly_edit::captions::auto_key_words(&mut t);
        }
        match old {
            Some(i) => q.caption_tracks[i] = t,
            None => q.caption_tracks.insert(0, t),
        }
        st.caption_selection.clear();
        Ok((tid, old.is_some()))
    })?;
    let mut out = json!({"track": tid.0, "captions": n, "highlight": highlight});
    if saved_hits > 0 {
        out["fixed"] = json!(saved_hits);
    }
    if replaced {
        out["replaced"] = json!(true);
        out["corrected"] = json!(fixed);
    }
    match p.get("position") {
        None | Some(Value::Null) => {}
        Some(Value::String(x)) if x == "auto" => out["placed"] = crate::caption_place::auto_place(s, tid, p, CMD)?,
        // a fixed spot ("bottom", "lower", 0.86...): the same as captions.position at=<it> right after
        Some(v) => out["placed"] = s.execute("captions.position", json!({"track": tid.0, "at": v}))?,
    }
    Ok(out)
}

/// A media transcript as words in media seconds (the shape `read_words` and `outline` take).
pub(crate) fn media_words(s: &Session, item: ItemId, cmd: &str) -> Result<Vec<SeqWord>> {
    let t = s.project.transcripts.get(&item).ok_or_else(|| bad(cmd, format!("item {} has no transcript (import one with transcript.import)", item.0)))?;
    Ok(t.words
        .iter()
        .enumerate()
        .map(|(index, w)| SeqWord {
            text: w.text.clone(),
            start: w.start,
            end: w.end,
            clip: ClipId(0),
            item,
            index,
            track: 0,
            speaker: t.speaker_name(w),
            confidence: w.confidence,
        })
        .collect())
}

/// The media items a read asks for: `item` / `items` (ids), or `footage` (true = every media transcript, an id =
/// that item), as their media items. `None` = read the open sequence. A value that is not an id is an error (a
/// silently ignored `item` would read the whole sequence instead).
fn read_items_p(s: &Session, p: &Value, cmd: &str) -> Result<Option<Vec<ItemId>>> {
    let not_id = |k: &str, v: &Value| bad(cmd, format!("`{k}` is a media item id (a number; `@file.mov` names resolve in scripts and exec), not {v}"));
    let ids = match (p.get("items"), p.get("item"), p.get("footage")) {
        (Some(v), _, _) => v.as_array().and_then(|a| a.iter().map(|x| x.as_u64().map(ItemId)).collect::<Option<Vec<_>>>()).ok_or_else(|| not_id("items", v))?,
        (None, Some(v), _) => vec![v.as_u64().map(ItemId).ok_or_else(|| not_id("item", v))?],
        (None, None, Some(Value::Bool(true))) => {
            let mut all: Vec<ItemId> = s.project.transcripts.keys().copied().collect();
            all.sort();
            all
        }
        (None, None, Some(Value::Bool(false)) | None) => return Ok(None),
        (None, None, Some(v)) => vec![v.as_u64().map(ItemId).ok_or_else(|| not_id("footage", v))?],
    };
    Ok(Some(ids.into_iter().map(|i| media_item(s, i).unwrap_or(i)).collect()))
}

/// Seconds params must be numbers: a shell that did not split `start=66 140` would otherwise read from the start.
fn number_params(p: &Value, cmd: &str, keys: &[&str]) -> Result<()> {
    for k in keys {
        if let Some(v) = p.get(*k).filter(|v| !v.is_null() && !v.is_number()) {
            return Err(bad(cmd, format!("`{k}` is a number, not {v}")));
        }
    }
    Ok(())
}

/// Why a timeline read found no words, and the call that reads source seconds instead.
fn empty_hint(s: &Session, words: &[SeqWord], p: &Value) -> Option<String> {
    let name = s.project.item(s.state.active_sequence?).map(|i| i.name.clone()).unwrap_or_default();
    let asked = match (f64_p(p, "start"), f64_p(p, "end")) {
        (Some(a), Some(b)) => format!("{a}-{b} s"),
        (Some(a), None) => format!("after {a} s"),
        (None, Some(b)) => format!("before {b} s"),
        _ if p.get("ranges").is_some() => "those ranges".into(),
        _ => return None,
    };
    let span = match (words.first(), words.last()) {
        (Some(a), Some(b)) => format!("its words run {}-{} s", secs(a.start, 1), secs(b.end, 1)),
        _ => "it has no words".into(),
    };
    let mut items: Vec<u64> = words.iter().map(|w| w.item.0).collect();
    if items.is_empty() {
        items = s.project.transcripts.keys().map(|i| i.0).collect();
    }
    items.sort_unstable();
    items.dedup();
    let src = match items.as_slice() {
        [] => String::new(),
        [one] => format!(". Source seconds: transcript.read item={one} (+ the same start/end)"),
        many => format!(". Source seconds: transcript.read item=<id> (media transcripts: {many:?})"),
    };
    Some(format!("no words {asked} on the open sequence \"{name}\" (timeline seconds; {span}){src}"))
}

/// `transcript.read`: a compact transcript for agents, one shape for both: the open sequence (timeline seconds,
/// a timeline of nested shorts reads their words) or, with `item`/`items`/`footage`, media transcripts
/// (media = source seconds; whichever sequence is open).
fn read(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.read";
    number_params(p, CMD, &["start", "end", "from", "to", "maxWords"])?;
    if let Some(items) = read_items_p(s, p, CMD)? {
        let mut out = Vec::new();
        for i in &items {
            let mut v = read_words(&media_words(s, *i, CMD)?, p)?;
            v["item"] = json!(i.0);
            out.push(v);
        }
        return Ok(match <[Value; 1]>::try_from(out) {
            Ok([mut one]) => {
                one["time"] = json!("media seconds");
                one
            }
            Err(many) => {
                let key = many.first().map(|v| v["key"].clone()).unwrap_or_default();
                let many: Vec<Value> = many
                    .into_iter()
                    .map(|mut v| {
                        v.as_object_mut().map(|o| o.remove("key"));
                        v
                    })
                    .collect();
                json!({"key": key, "time": "media seconds", "items": many})
            }
        });
    }
    has_seq(s).map_err(|e| bad(CMD, format!("{e}; pass `item` (a media item id)")))?;
    let mut words = sequence_words(s);
    if words.is_empty() {
        words = nested_words(s);
    }
    let mut v = read_words(&words, p)?;
    if v["p"].as_array().is_some_and(Vec::is_empty)
        && let Some(h) = empty_hint(s, &words, p)
    {
        v["empty"] = json!(h);
    }
    Ok(v)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("transcript.delete", "Delete Transcript", &["Sequence", "Transcript"], r#"{"items":[id]?}"#, has_transcripts, delete, true),
        spec("transcript.inspect", "Inspect Transcript", &[], r#"{"paragraphGapSeconds":f?}"#, always, inspect, false),
        spec(
            "transcript.read",
            "Read Transcript (compact)",
            &[],
            r#"{"start":seconds?,"end":seconds?,"ranges":[[start,end],...]? (several windows in one call),"from":word?,"to":word?,"maxWords":n?,"times":bool?,"words":bool? ([text,start,end] per word),"paragraphGapSeconds":f?,"item":id|"items":[id]|"footage":true? (media transcripts: source seconds, whatever sequence is open)} -> {p:[{i,s,e,sp,text}], speakers, next, empty? (why nothing was found)}; without item: the open sequence (timeline seconds)"#,
            always,
            read,
            false,
        ),
        spec(
            "transcript.search",
            "Search Transcript",
            &[],
            r#"{"query":str|[phrasings]?,"speaker":name|index?,"start":seconds?,"end":seconds?,"from":word?,"to":word?,"context":words=6?,"limit":n=20?,"footage":bool? (also every media transcript; on when the sequence has no match)} -> matches [{s,e timeline seconds, from/to words, src/srcEnd source seconds, m media item, clip, q}], footage [{m, src, srcEnd, text, timeline:[seconds on the open sequence; empty = not in the cut], clips, close (no exact match anywhere: the stretch with most of the words)}]. CLI: exec transcript.search "few words" ["other words"]"#,
            always,
            search,
            false,
        ),
        spec(
            "transcript.outline",
            "Outline Transcript",
            &[],
            r#"{"seconds":block=60?,"head":words=12?,"start":seconds?,"end":seconds?,"from":word?,"to":word?,"item":id? (a media transcript: source seconds)}"#,
            always,
            outline,
            false,
        ),
        spec("transcript.select", "Mark Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, select, true),
        spec("transcript.extract", "Extract Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, |s, p| extract_or_lift(s, p, true), true),
        spec("transcript.lift", "Lift Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, |s, p| extract_or_lift(s, p, false), true),
        spec("transcript.editWord", "Correct Transcript Word", &[], r#"{"word":n,"text":str}"#, has_transcript, edit_word, true),
        spec(
            "transcript.renameSpeaker",
            "Rename Speaker…",
            &[],
            r#"{"speaker":"Speaker 1"|index,"name":str,"item":id?}"#,
            has_transcripts,
            rename_speaker,
            true,
        ),
        spec(
            "transcript.removePauses",
            "Remove Pauses",
            &["Sequence", "Transcript"],
            r#"{"minSeconds":f?,"keepSeconds":f?,"dryRun":bool?}"#,
            has_transcript,
            remove_pauses,
            true,
        ),
        spec(
            "transcript.removeFillers",
            "Remove Filler Words",
            &["Sequence", "Transcript"],
            r#"{"fillers":[str]?,"dryRun":bool?}"#,
            has_transcript,
            remove_fillers,
            true,
        ),
        spec(
            "transcript.createCaptions",
            "Create Captions from Transcript…",
            &["Sequence", "Transcript"],
            r##"{"preset":"id"|"id:variant" (captions.presets; e.g. "vertical" (bold, outlined, one key-word colour, clear of app UI: the pick for 9:16),"subtitle","karaoke","social","pill-pop:yellow")?,"variant":str?,"highlight":bool|"#rrggbb" (light the spoken word; a colour sets it)?,"maxWords":n?,"style":{captions.setStyle fields, or any captions.setLook field: "active", "key", "weight", "y"...}?,"maxChars":n?,"lines":1|2?,"minSeconds":f?,"maxSeconds":f?,"gapFrames":n?,"cuts":bool (break pages at shot changes, not jump cuts in one shot; default true)?,"numbers":bool (spoken numbers as numerals, English only, default true)?,"speakerColors":bool (each speaker its own colour, as captions.colorSpeakers)?,"keyWords":"auto"|"none" (one key word per caption, picked automatically; default auto when the look styles key words)?,"position":"auto"|"top"|"upper"|"middle"|"lower"|"bottom"|0..1? (a fixed spot = captions.position at=<it>; "auto": place them clear of the faces inside the safe zone and check them, as captions.position at=auto; the reply's `placed` is its report),"safe":{"top","bottom","left","right"}? (with position=auto: pixels kept clear from each edge; default the look's platform zone),"format":str?,"name":str?,"replace":bool? (default true: a track of the same name is made again in place, with its hand corrections from captions.replace / setText re-applied; the same preset again (or none again) keeps the track's look as changed by hand, another preset gives that look; false adds a new track)}"##,
            has_words_or_nests,
            create_captions,
            true,
        ),
        spec(
            "sequence.cutList",
            "Apply Cut List",
            &[],
            r#"{"remove":[{"from":word,"to":word?}|{"start":s|"marker:<ref>","end":s|"marker:<ref>"}]?,"keep":[same; removes everything else]?,"fillers":true|[str]?,"pauses":true|{"minSeconds":f,"keepSeconds":f}?,"ripple":bool?,"dryRun":bool?}"#,
            has_seq,
            cut_list_cmd,
            true,
        ),
    ]
}
