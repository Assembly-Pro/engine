//! Transcript-first editing in a few calls:
//!
//! - `transcript.import`: load transcripts from files in the common formats (Deepgram, Whisper,
//!   per-clip sentences/tokens, the native shape in seconds or ticks, SRT / WebVTT), one item, or a
//!   whole folder matched to the media by file name. `transcript.set` (deprecated) is an alias.
//! - `sequence.fromTranscript`: a new sequence from source ranges (seconds, quoted text, or text
//!   from .. to), word-snapped, from one or many clips, with pauses and filler words removed.
//! - `sequence.editList` / `sequence.applyEditList`: the timeline as a small list of rows
//!   `[start, end, item, in, clip id, linked audio track?]` per track, and the same shape written back,
//!   so a revision is one read and one write.
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use assembly_edit::transcript::{self as tx, SeqWord};
use assembly_project::{ClipId, ItemId, ItemKind, MediaRef, Speaker, TrackItem, Transcript, Word};
use assembly_time::{Tick, TimeRange};

use crate::commands::{CommandSpec, always, bad, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

const IMPORT: &str = "transcript.import";
const FROM: &str = "sequence.fromTranscript";
const LIST: &str = "sequence.editList";
const APPLY: &str = "sequence.applyEditList";

fn r3(t: Tick) -> f64 {
    (t.seconds() * 1000.0).round() / 1000.0
}

// ---------------------------------------------------------------- transcript formats

fn word(text: &str, start: f64, end: f64, speaker: Option<u32>, confidence: Option<f64>) -> Word {
    Word {
        text: text.trim().to_string(),
        start: Tick::from_seconds_f64(start.max(0.0)),
        end: Tick::from_seconds_f64(end.max(start).max(0.0)),
        speaker,
        confidence: confidence.unwrap_or(1.0) as f32,
    }
}

/// Words spread over `start..end` in proportion to their length (for formats without word times).
fn spread(text: &str, start: f64, end: f64, speaker: Option<u32>, out: &mut Vec<Word>) {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let total: usize = tokens.iter().map(|t| t.chars().count() + 1).sum();
    let mut at = start;
    for t in tokens {
        let d = (end - start) * (t.chars().count() + 1) as f64 / total.max(1) as f64;
        out.push(word(t, at, at + d, speaker, None));
        at += d;
    }
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite())
}

fn spk(v: &Value) -> Option<u32> {
    v.get("speaker").and_then(Value::as_u64).map(|x| x as u32)
}

/// A transcript from any JSON shape we know. Times are media seconds, except the native shape,
/// whose integer ticks are recognised by size (a word at 1e7 ticks would be 40 µs in).
pub(crate) fn parse_json(v: &Value) -> std::result::Result<Transcript, String> {
    let mut t = Transcript { language: str_p(v, "language").unwrap_or("en").to_string(), ..Default::default() };
    if let Some(s) = str_p(v, "source") {
        t.source = s.to_string();
    }
    if let Some(a) = v.get("speakers").and_then(Value::as_array) {
        t.speakers = a.iter().filter_map(|s| s.get("name").and_then(Value::as_str).or(s.as_str())).map(|n| Speaker { name: n.into() }).collect();
    }
    // Deepgram's raw response keeps the words under results.channels[0].alternatives[0].
    let dg = v.pointer("/results/channels/0/alternatives/0");
    let words = dg.and_then(|a| a.get("words")).or_else(|| v.get("words")).and_then(Value::as_array);
    if let Some(ws) = words.filter(|w| !w.is_empty()) {
        let native = ws[0].get("text").is_some() && ws[0].get("word").is_none();
        let ticks = native && v.get("units").and_then(Value::as_str) != Some("seconds") && ws.iter().all(|w| w["start"].is_i64() && w["end"].is_i64()) && {
            let max = ws.iter().filter_map(|w| w["end"].as_i64()).max().unwrap_or(0);
            max >= 10_000_000
        };
        for (i, w) in ws.iter().enumerate() {
            let text = ["punctuated_word", "text", "word"].iter().find_map(|k| w.get(*k).and_then(Value::as_str)).unwrap_or("");
            let conf = num(w, "confidence").or_else(|| num(w, "probability"));
            if ticks {
                let (a, b) = (w["start"].as_i64().unwrap_or(0), w["end"].as_i64().unwrap_or(0));
                t.words.push(Word { text: text.trim().into(), start: Tick(a), end: Tick(b), speaker: spk(w), confidence: conf.unwrap_or(1.0) as f32 });
            } else {
                let (a, b) = num(w, "start").zip(num(w, "end")).ok_or_else(|| format!("words[{i}] needs numeric start and end"))?;
                t.words.push(word(text, a, b, spk(w), conf));
            }
        }
        if t.source.is_empty() && !native {
            t.source = "deepgram".into();
        }
    } else if let Some(segs) = v.get("segments").and_then(Value::as_array) {
        // Whisper (openai-whisper, faster-whisper, whisper.cpp JSON): words inside segments when present.
        for s in segs {
            let sp = spk(s);
            match s.get("words").and_then(Value::as_array).filter(|w| !w.is_empty()) {
                Some(ws) => {
                    for w in ws {
                        let text = w.get("word").or_else(|| w.get("text")).and_then(Value::as_str).unwrap_or("");
                        if let Some((a, b)) = num(w, "start").zip(num(w, "end")) {
                            t.words.push(word(text, a, b, sp, num(w, "probability").or_else(|| num(w, "confidence"))));
                        }
                    }
                }
                None => {
                    if let Some((a, b)) = num(s, "start").zip(num(s, "end")) {
                        spread(s.get("text").and_then(Value::as_str).unwrap_or(""), a, b, sp, &mut t.words);
                    }
                }
            }
        }
        t.source = if t.source.is_empty() { "whisper".into() } else { t.source };
    } else if let Some(sents) = v.get("sentences").and_then(Value::as_array) {
        // Per-clip `{text, sentences: [{text, start, end, tokens: [{text, start, end, confidence}]}]}`.
        // The local analysis helper (Parakeet) gives word pieces (" ch", "ic", "ken"): a leading
        // space starts a word, a piece without one continues it (as `podcast.episode.prepare`
        // reads them). Tokens that never carry a leading space are whole words each.
        let text_of = |w: &Value| w.get("text").and_then(Value::as_str).unwrap_or("").to_string();
        let tokens_of = |s: &Value| s.get("tokens").and_then(Value::as_array).cloned().unwrap_or_default();
        // decided per file, so a one-word sentence of pieces (" En", "jo", "y", ".") still joins
        let file_pieces = sents.iter().any(|s| tokens_of(s).iter().skip(1).any(|w| text_of(w).starts_with(char::is_whitespace)));
        for s in sents {
            match s.get("tokens").and_then(Value::as_array).filter(|w| !w.is_empty()) {
                Some(ws) => {
                    let pieces = file_pieces;
                    let first = t.words.len();
                    // a blank token (" " before a number: " for", " ", "5", "0") ends the word before it
                    let mut boundary = false;
                    for w in ws {
                        let text = text_of(w);
                        if text.trim().is_empty() {
                            boundary = true;
                            continue;
                        }
                        let after_blank = std::mem::take(&mut boundary);
                        if let Some((a, b)) = num(w, "start").zip(num(w, "end")) {
                            if pieces
                                && !after_blank
                                && !text.starts_with(char::is_whitespace)
                                && t.words.len() > first
                                && let Some(prev) = t.words.last_mut()
                            {
                                prev.text.push_str(text.trim());
                                prev.end = prev.end.max(Tick::from_seconds_f64(b.max(0.0)));
                                if let Some(c) = num(w, "confidence") {
                                    prev.confidence = prev.confidence.min(c as f32);
                                }
                                continue;
                            }
                            t.words.push(word(&text, a, b, spk(w).or(spk(s)), num(w, "confidence")));
                        }
                    }
                }
                None => {
                    if let Some((a, b)) = num(s, "start").zip(num(s, "end")) {
                        spread(s.get("text").and_then(Value::as_str).unwrap_or(""), a, b, spk(s), &mut t.words);
                    }
                }
            }
        }
    } else if let Some(us) = v.get("utterances").or_else(|| v.pointer("/results/utterances")).and_then(Value::as_array) {
        for u in us {
            if let Some((a, b)) = num(u, "start").zip(num(u, "end")) {
                spread(u.get("transcript").or_else(|| u.get("text")).and_then(Value::as_str).unwrap_or(""), a, b, spk(u), &mut t.words);
            }
        }
    } else if let Some(segs) = v.get("transcription").and_then(Value::as_array) {
        // whisper.cpp `whisper-cli -ojf` (full JSON): segments with `offsets` {from, to} in ms and `tokens` (word pieces:
        // a leading space starts a word; `[_BEG_]`, `[_TT_..]` are timing marks, not words).
        let ms = |o: &Value, k: &str| o.pointer(&format!("/offsets/{k}")).and_then(Value::as_f64).filter(|x| x.is_finite()).map(|x| x / 1000.0);
        if let Some(l) = v.pointer("/result/language").and_then(Value::as_str) {
            t.language = l.to_string();
        }
        for s in segs {
            let toks: Vec<&Value> = s
                .get("tokens")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|w| w.get("text").and_then(Value::as_str).is_some_and(|x| !x.trim().is_empty() && !x.trim_start().starts_with("[_")))
                        .collect()
                })
                .unwrap_or_default();
            if toks.is_empty() {
                if let Some((a, b)) = ms(s, "from").zip(ms(s, "to")).filter(|(a, b)| b > a) {
                    spread(s.get("text").and_then(Value::as_str).unwrap_or(""), a, b, None, &mut t.words);
                }
                continue;
            }
            let first = t.words.len();
            for w in toks {
                let text = w["text"].as_str().unwrap_or("");
                let Some((a, b)) = ms(w, "from").zip(ms(w, "to")) else { continue };
                if !text.starts_with(char::is_whitespace)
                    && t.words.len() > first
                    && let Some(prev) = t.words.last_mut()
                {
                    prev.text.push_str(text.trim());
                    prev.end = prev.end.max(Tick::from_seconds_f64(b.max(0.0)));
                    continue;
                }
                t.words.push(word(text, a, b, None, num(w, "p")));
            }
        }
        t.source = if t.source.is_empty() { "whisper.cpp".into() } else { t.source };
    } else {
        return Err("unknown transcript shape: expected `words` (Deepgram or native), `segments` (Whisper), `transcription` (whisper.cpp -ojf), `sentences` with `tokens`, or `utterances`".into());
    }
    if t.source.is_empty() {
        t.source = "imported".into();
    }
    t.normalize();
    t.check()?;
    Ok(t)
}

/// SRT / WebVTT (any caption format the captions importer reads): each cue's words, timed by
/// the cue's word timing when it has some, otherwise spread over the cue.
fn parse_captions(bytes: &[u8], ext: Option<&str>) -> std::result::Result<Transcript, String> {
    let format = assembly_captions::detect(bytes, ext).ok_or("not JSON and not a caption file (SRT, WebVTT, …)")?;
    let doc = assembly_captions::parse(bytes, format).map_err(|e| e.to_string())?;
    let mut t = Transcript { language: "en".into(), source: "captions".into(), ..Default::default() };
    let mut names: Vec<String> = Vec::new();
    for c in &doc.cues {
        let sp = c.speaker.as_ref().map(|n| {
            if let Some(i) = names.iter().position(|x| x == n) {
                i as u32
            } else {
                names.push(n.clone());
                (names.len() - 1) as u32
            }
        });
        let text = assembly_project::caption::plain_text(&c.text);
        if !c.words.is_empty() && c.words.len() == text.split_whitespace().count() {
            for (w, tok) in c.words.iter().zip(text.split_whitespace()) {
                t.words.push(Word { text: tok.into(), start: w.start, end: w.end, speaker: sp, confidence: 1.0 });
            }
        } else {
            spread(&text, c.start.seconds(), c.end.seconds(), sp, &mut t.words);
        }
    }
    t.speakers = names.into_iter().map(|name| Speaker { name }).collect();
    t.normalize();
    t.check()?;
    Ok(t)
}

pub(crate) fn parse_file(path: &str) -> std::result::Result<Transcript, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) => parse_json(&v),
        Err(_) => parse_captions(&bytes, Path::new(path).extension().and_then(|e| e.to_str())),
    }
}

fn file_stem(p: &str) -> String {
    Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase()
}

/// A transcript file given next to a media file (bundle-11, 2026-12-09), so `add` uses it instead of transcribing
/// again: `<stem>.json|srt|vtt` or `<stem>-transcript.json` (also `_transcript`, `.transcript`) in the media's own
/// folder, in a folder inside it, or in a folder beside it, whose name says "transcript" (`soup/` +
/// `soup-transcripts/`). Only a file that parses to words counts.
pub(crate) fn sidecar_transcript(media: &str) -> Option<std::path::PathBuf> {
    let m = Path::new(media);
    let (dir, stem) = (m.parent()?, m.file_stem()?.to_str()?);
    let names: Vec<String> = ["json", "srt", "vtt"]
        .iter()
        .map(|e| format!("{stem}.{e}"))
        .chain(["-transcript", "_transcript", ".transcript"].iter().map(|x| format!("{stem}{x}.json")))
        .collect();
    let is_tx = |p: &Path| p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_lowercase().contains("transcript"));
    let mut dirs = vec![dir.to_path_buf()];
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        let mut found: Vec<_> = std::fs::read_dir(d).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_tx(p)).collect();
        found.sort();
        dirs.extend(found);
    }
    for d in dirs {
        for n in &names {
            let f = d.join(n);
            if f.is_file() && f != m && parse_file(&f.to_string_lossy()).is_ok_and(|t| !t.words.is_empty()) {
                return Some(f);
            }
        }
    }
    None
}

/// Media items whose file (or item name) has this stem.
fn items_by_stem(s: &Session) -> HashMap<String, ItemId> {
    let mut m = HashMap::new();
    for it in s.project.items.values() {
        if let ItemKind::Media(mc) = &it.kind {
            if let MediaRef::File { path } = &mc.media {
                m.entry(file_stem(path)).or_insert(it.id);
            }
            m.entry(file_stem(&it.name)).or_insert(it.id);
        }
    }
    m
}

fn store(s: &mut Session, label: &str, list: Vec<(ItemId, Transcript)>) -> Result<()> {
    s.edit(label, move |pr, _| {
        for (i, t) in list {
            pr.transcripts.insert(i, Arc::new(t));
        }
        Ok(())
    })
}

/// Two files for one media item (parts of one recording) make one transcript: `b`'s words join `a`'s in time
/// order, its speakers matched to `a`'s by name; a word both files have is kept once.
fn merge_transcript(a: &mut Transcript, b: Transcript) {
    for w in &b.words {
        let mut w = w.clone();
        w.speaker = b.speaker_name(&w).map(|name| match a.speakers.iter().position(|k| k.name == name) {
            Some(k) => k as u32,
            None => {
                a.speakers.push(Speaker { name });
                (a.speakers.len() - 1) as u32
            }
        });
        a.words.push(w);
    }
    a.normalize();
    a.words.dedup_by(|x, y| x.start == y.start && x.text == y.text);
}

/// `transcript.import {item, path}` | `{item, transcript: <any known JSON shape>}` | `{folder}` |
/// `{files: [{item, path}]}`. One Undo for all.
pub(crate) fn import(s: &mut Session, p: &Value, cmd: &str) -> Result<Value> {
    let item_of = |s: &Session, v: &Value| -> Result<ItemId> {
        let id = u64_p(v, "item").map(ItemId).ok_or_else(|| bad(cmd, "`item` is required (or pass `folder` to match files to media by name)"))?;
        crate::transcript::media_item(s, id).ok_or_else(|| bad(cmd, format!("item {} is not a media item", id.0)))
    };
    let mut list: Vec<(ItemId, Transcript)> = Vec::new();
    let mut report = Vec::new();
    let mut unmatched = Vec::new();
    if let Some(dir) = str_p(p, "folder") {
        let by = items_by_stem(s);
        let mut files: Vec<_> =
            std::fs::read_dir(dir).map_err(|e| bad(cmd, format!("cannot read folder {dir}: {e}")))?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            if !matches!(ext.as_str(), "json" | "srt" | "vtt") {
                continue;
            }
            let path = f.to_string_lossy().to_string();
            let Some(&item) = by.get(&file_stem(&path)) else {
                unmatched.push(f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
                continue;
            };
            let t = parse_file(&path).map_err(|e| bad(cmd, format!("{path}: {e}")))?;
            report.push(json!([item.0, f.file_name().map(|n| n.to_string_lossy().to_string()), t.words.len()]));
            list.push((item, t));
        }
        if list.is_empty() {
            return Err(bad(cmd, format!("no transcript in {dir} matches a media item by file name (unmatched: {unmatched:?})")));
        }
    } else {
        let entries: Vec<Value> = match p.get("files").and_then(Value::as_array) {
            Some(a) => a.clone(),
            None => vec![p.clone()],
        };
        for (i, e) in entries.iter().enumerate() {
            let item = item_of(s, e)?;
            let t = match (str_p(e, "path"), e.get("transcript")) {
                (Some(path), _) => parse_file(path),
                (None, Some(v)) => parse_json(v),
                (None, None) => Err("pass `path` (a transcript file) or `transcript` (JSON)".into()),
            }
            .map_err(|m| bad(cmd, if entries.len() > 1 { format!("files[{i}]: {m}") } else { m }))?;
            report.push(json!([item.0, str_p(e, "path"), t.words.len()]));
            match list.iter_mut().find(|(i, _)| *i == item) {
                Some((_, into)) => merge_transcript(into, t),
                None => list.push((item, t)),
            }
        }
    }
    let n = list.len();
    let words: usize = list.iter().map(|(_, t)| t.words.len()).sum();
    let single = (n == 1).then(|| list[0].0);
    store(s, if n == 1 { "Set Transcript" } else { "Import Transcripts" }, list)?;
    let mut v = match single {
        Some(item) => crate::transcript::imported(s, item),
        None => json!({"imported": report, "words": words}),
    };
    if !unmatched.is_empty() {
        v["unmatchedCount"] = json!(unmatched.len());
        unmatched.truncate(10);
        v["unmatched"] = json!(unmatched);
    }
    Ok(v)
}

// ---------------------------------------------------------------- sequence.fromTranscript

/// The item's words as a "sequence" in media time, so the transcript search helpers apply.
fn media_words(t: &Transcript, item: ItemId) -> Vec<SeqWord> {
    t.words
        .iter()
        .enumerate()
        .map(|(i, w)| SeqWord {
            text: w.text.clone(),
            start: w.start,
            end: w.end,
            clip: ClipId(0),
            item,
            index: i,
            track: 0,
            speaker: t.speaker_name(w),
            confidence: w.confidence,
        })
        .collect()
}

/// Where a quote is in the words, and whether it was only an approximate match (`near`). An approximate match must come
/// within `NEAR_WINDOW` after `anchor` (the "from" end of a range, or the end of the previous quote), or, for a quote
/// that does not end a range (`ends_range` false), be the only place those words are said. A phrase minutes later is
/// never taken for the end of a cut (review H2): the caller says the quote is not there and Chat asks.
fn find(words: &[SeqWord], q: &str, after: Tick, anchor: Option<Tick>, ends_range: bool) -> Option<(std::ops::Range<usize>, bool)> {
    let exact = |q: &str| {
        let hits = tx::search(words, q);
        hits.iter().find(|r| words.get(r.start).is_some_and(|w| w.start >= after)).or(hits.first()).cloned()
    };
    let strict = |q: &str| {
        let hits = tx::search(words, q);
        if hits.len() == 1 && !ends_range {
            return hits.first().cloned();
        }
        let a = anchor?;
        hits.iter().find(|r| words.get(r.start).is_some_and(|w| w.start >= a && w.start <= a + Tick::from_seconds_f64(NEAR_WINDOW))).cloned()
    };
    exact(q).map(|r| (r, false)).or_else(|| near(q, strict).map(|r| (r, true)))
}

/// Seconds after the anchor an approximate quote may start.
const NEAR_WINDOW: f64 = 60.0;

/// A quote an agent wrote slightly off (an extra "Yeah." in front, a word changed at the end) still lands: the longest
/// run of at least 4 of its words, trying the front words dropped first, then the end words.
fn near(q: &str, exact: impl Fn(&str) -> Option<std::ops::Range<usize>>) -> Option<std::ops::Range<usize>> {
    let w: Vec<&str> = q.split_whitespace().collect();
    let n = w.len();
    if n < 5 {
        return None;
    }
    for keep in (4..n).rev() {
        for drop_front in [n - keep, 0] {
            if let Some(r) = w.get(drop_front..drop_front + keep).and_then(|part| exact(&part.join(" "))) {
                return Some(r);
            }
        }
    }
    None
}

/// `k` as quoted words (a number written as text is seconds, not words).
fn quote_p<'a>(e: &'a Value, k: &str) -> Option<&'a str> {
    str_p(e, k).filter(|t| t.trim().parse::<f64>().is_err())
}

/// `k` as seconds: a number, or a number written as text.
fn secs_p(e: &Value, k: &str) -> Option<f64> {
    f64_p(e, k).or_else(|| str_p(e, k).and_then(|t| t.trim().parse().ok()))
}

/// keep[i] with no `item` and no default: the one source whose transcript says the quote (or the only source);
/// else an error naming the sources to pick from.
fn which_source(s: &Session, p: &Value, e: &Value, i: usize) -> Result<ItemId> {
    let mut ids: Vec<ItemId> = match p.get("items").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| crate::verbs::item_ref(s, v, "items").ok()).map(ItemId).collect(),
        None => s.project.transcripts.keys().copied().collect(),
    };
    ids.retain(|id| crate::transcript::media_item(s, *id) == Some(*id));
    ids.sort_unstable();
    ids.dedup();
    if let Some(q) = e.as_str().or_else(|| str_p(e, "text")).or_else(|| quote_p(e, "from")) {
        let says: Vec<ItemId> =
            ids.iter().copied().filter(|id| s.project.transcripts.get(id).is_some_and(|t| !tx::search(&media_words(t, *id), q).is_empty())).collect();
        if !says.is_empty() {
            ids = says;
        }
    }
    if let [one] = ids[..] {
        return Ok(one);
    }
    let why = if ids.is_empty() {
        crate::verbs::empty_hint(s).to_string()
    } else {
        let list: Vec<u64> = ids.iter().map(|id| id.0).collect();
        format!("say which source in the entry, {{\"item\": \"m{}\", ...}}: {}", list[0], crate::verbs::sources(s, &list))
    };
    Err(bad(FROM, format!("keep[{i}]: no `item` here and no default `item` ({why})")))
}

struct Piece {
    item: ItemId,
    range: TimeRange,
    /// The quote, when only an approximate match placed this piece.
    approximate: Option<String>,
    /// Given in source seconds: the range is a hard limit (its edges never land outside it).
    exact: bool,
}

fn resolve(s: &Session, p: &Value) -> Result<Vec<Piece>> {
    let default = u64_p(p, "item").map(ItemId);
    let pad = Tick::from_seconds_f64(f64_p(p, "pad").unwrap_or(0.1).clamp(0.0, 2.0));
    let entries: Vec<Value> = match (p.get("keep"), p.get("items")) {
        (Some(Value::Array(a)), _) if !a.is_empty() => a.clone(),
        (Some(_), _) => return Err(bad(FROM, "`keep` is a non-empty list: [start, end] seconds, \"text\", or {item?, start?, end?, text?, from?, to?}")),
        (None, Some(Value::Array(a))) if !a.is_empty() => a.iter().map(|i| json!({"item": i})).collect(),
        (None, _) => match default {
            Some(i) => vec![json!({"item": i.0})],
            None => return Err(bad(FROM, "need `item` (a clip) with `keep` ranges, or `items` (whole clips in order)")),
        },
    };
    let mut last_end: HashMap<ItemId, Tick> = HashMap::new();
    let mut out = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let at = |m: String| bad(FROM, format!("keep[{i}]: {m}"));
        let item = match (e.get("item"), e.get("item").and_then(Value::as_u64)) {
            (_, Some(id)) => ItemId(id),
            // `"item": "@take.mov"` / `"m3"`: a name, as everywhere else
            (Some(v @ Value::String(_)), _) => ItemId(crate::verbs::item_ref(s, v, &format!("keep[{i}] item"))?),
            _ => match default {
                Some(d) => d,
                None => which_source(s, p, e, i)?,
            },
        };
        let media = crate::transcript::media_item(s, item).ok_or_else(|| at(format!("item {} is not a media item", item.0)))?;
        let len = crate::media_duration(&s.project, &s.media, media).ok_or_else(|| at(format!("item {} has no duration (a still?)", item.0)))?;
        let tr = s.project.transcripts.get(&media);
        let words = tr.map(|t| media_words(t, media)).unwrap_or_default();
        let need_words =
            |what: &str| if words.is_empty() { Err(at(format!("{what} needs a transcript on item {} (transcript.import first)", item.0))) } else { Ok(()) };
        let after = last_end.get(&item).copied().unwrap_or(Tick::ZERO);
        let anchor = (after > Tick::ZERO).then_some(after);
        let mut approximate = None;
        let mut text_range = |q: &str, after: Tick, anchor: Option<Tick>, ends_range: bool| -> Result<std::ops::Range<usize>> {
            find(&words, q, after, anchor, ends_range)
                .map(|(r, near)| {
                    if near {
                        approximate = Some(q.to_string());
                    }
                    r
                })
                .ok_or_else(|| {
                    at(format!("\"{q}\" is not in item {}'s transcript (try fewer words, or read the words with transcript.read {{item, start, end}})", item.0))
                })
        };
        let (mut a, mut b, padded) = if let Some(arr) = e.as_array() {
            let (x, y) = (arr.first().and_then(Value::as_f64), arr.get(1).and_then(Value::as_f64));
            let (x, y) = x.zip(y).filter(|(x, y)| y > x && *x >= 0.0).ok_or_else(|| at("a range is [start, end] in source seconds, start < end".into()))?;
            (Tick::from_seconds_f64(x), Tick::from_seconds_f64(y), false)
        } else if let Some(q) = e.as_str().or_else(|| str_p(e, "text")) {
            need_words("text")?;
            let r = text_range(q, after, anchor, false)?;
            (words[r.start].start, words[r.end - 1].end, true)
        } else if let (Some(f), Some(t)) = (quote_p(e, "from"), quote_p(e, "to")) {
            need_words("from/to")?;
            let r1 = text_range(f, after, anchor, false)?;
            let from = words[r1.start].start;
            let r2 = text_range(t, from, Some(from), true)?;
            if r2.end <= r1.start {
                return Err(at(format!("\"{t}\" does not come after \"{f}\"")));
            }
            (words[r1.start].start, words[r2.end - 1].end, true)
        } else if e.is_object() {
            // `from`/`to` given as seconds (`3.5` or `"3.5"`) are `start`/`end`
            let (start, end) = (secs_p(e, "start").or(secs_p(e, "from")), secs_p(e, "end").or(secs_p(e, "to")));
            let x = Tick::from_seconds_f64(start.unwrap_or(0.0).max(0.0));
            let y = end.map_or(len, Tick::from_seconds_f64);
            if y <= x {
                return Err(at("`end` must be after `start`".into()));
            }
            // a whole clip (no times given) starts at its first word and ends after its last (plus `pad`)
            let whole = start.is_none() && end.is_none();
            match (whole, words.first(), words.last()) {
                (true, Some(f), Some(l)) => (f.start, l.end, true),
                _ => (x, y, false),
            }
        } else {
            return Err(at(format!("unknown range {e}")));
        };
        // whole words: an edge inside a word moves out to the word's edge; the start of a range given in seconds goes
        // to the word's nearer edge (a transcript word stretched over a pause can be a second long: a start near its
        // end means the word after it, and moving out would take a second from before the range)
        let whole = |nearer: bool| {
            let (mut a, mut b) = (a, b);
            for w in &words {
                if w.start < a && a < w.end {
                    a = if nearer && w.end - a < a - w.start { w.end } else { w.start };
                }
                if w.start < b && b < w.end {
                    b = w.end;
                }
            }
            (a, b)
        };
        (a, b) = match whole(!padded) {
            (x, y) if y > x => (x, y),
            _ => whole(false), // a range inside one word keeps that word
        };
        if padded {
            // air around the words, never into the word before or after
            let prev = words.iter().rev().find(|w| w.end <= a).map_or(Tick::ZERO, |w| w.end);
            let next = words.iter().find(|w| w.start >= b).map_or(len, |w| w.start);
            a = (a - pad).max(prev).max(Tick::ZERO);
            b = (b + pad).min(next);
        }
        b = b.min(len);
        if b <= a {
            return Err(at("the range is empty or past the end of the clip".into()));
        }
        last_end.insert(item, b);
        out.push(Piece { item, range: TimeRange::from_bounds(a, b), approximate, exact: !padded });
    }
    Ok(out)
}

/// `{from: "first words", to: "last words"}` on the open sequence (`cut remove=`): the timeline seconds of those words,
/// found the way `keep` finds them (exact, else the longest run of the quote; `to` after `from`).
pub(crate) fn said_range(s: &Session, from: &str, to: &str, cmd: &str) -> Result<(f64, f64)> {
    let words = crate::transcript::sequence_words(s);
    let miss = |q: &str| bad(cmd, format!("\"{q}\" is not said in this sequence (try fewer words; transcript.search finds them)"));
    let (r1, _) = find(&words, from, Tick::ZERO, None, false).ok_or_else(|| miss(from))?;
    let a = words[r1.start].start;
    let (r2, _) = find(&words, to, a, Some(a), true).ok_or_else(|| miss(to))?;
    if r2.end <= r1.start {
        return Err(bad(cmd, format!("\"{to}\" does not come after \"{from}\"")));
    }
    let r = tx::word_range(&words, r1.start, r2.end - 1, s.sequence_rate()).ok_or_else(|| miss(from))?;
    Ok((r.start.seconds(), r.end().seconds()))
}

/// `keep` entries (the `sequence.fromTranscript` shapes) as word-snapped source ranges in seconds, for the job commands.
pub(crate) fn keep_ranges(s: &Session, p: &Value) -> Result<Vec<(ItemId, f64, f64)>> {
    Ok(resolve(s, p)?.into_iter().map(|r| (r.item, r.range.start.seconds(), r.range.end().seconds())).collect())
}

fn from_transcript(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(k) = p.as_object().into_iter().flat_map(|o| o.keys()).find(|k| {
        !matches!(
            k.as_str(),
            "item" | "items" | "keep" | "removePauses" | "removeFillers" | "keepSeconds" | "pad" | "name" | "width" | "height" | "fps" | "rebuild"
        )
    }) {
        return Err(bad(
            FROM,
            format!("unknown parameter `{k}` (item, items, keep, removePauses, removeFillers, keepSeconds, pad, name, width, height, fps, rebuild)"),
        ));
    }
    let pieces = resolve(s, p)?;
    let first = pieces[0].item;
    let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| "Transcript Cut".into());
    // `rebuild`: the cut this name made before is rebuilt in place (same sequence), else the new one is marked + v1
    let rebuild = p.get("rebuild").and_then(Value::as_bool) == Some(true);
    let into = if rebuild { living_cut(s, &name) } else { None };
    let mut seq_p = json!({"name": name, "fromItem": first.0});
    for k in ["width", "height", "fps"] {
        if let Some(v) = p.get(k) {
            seq_p[k] = v.clone();
        }
    }
    let pauses = match p.get("removePauses") {
        None | Some(Value::Bool(false)) | Some(Value::Null) => None,
        Some(Value::Bool(true)) => Some(1.0),
        Some(v) => Some(v.as_f64().filter(|x| *x > 0.0).ok_or_else(|| bad(FROM, "`removePauses` is seconds (pauses longer than this go) or true (1 s)"))?),
    };
    let fillers = p.get("removeFillers").filter(|v| !matches!(v, Value::Bool(false) | Value::Null)).cloned();
    let keep_air = f64_p(p, "keepSeconds").unwrap_or(0.15);
    // the clean-cut rules: `true` = the pause rules by class; seconds = pauses over that (any class)
    let listed: Vec<String> = match &fillers {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(_) => tx::DEFAULT_FILLERS.iter().map(|f| f.to_string()).collect(),
        None => Vec::new(),
    };
    let (sound, words): (Vec<String>, Vec<String>) = listed.into_iter().partition(|f| crate::clean_cut::is_sound_filler(f));
    let rules = crate::clean_cut::Rules {
        pauses: match p.get("removePauses") {
            None | Some(Value::Bool(false)) | Some(Value::Null) => None,
            Some(Value::Bool(true)) => Some(None),
            Some(_) => Some(pauses),
        },
        keep: f64_p(p, "keepSeconds"),
        fillers: sound.iter().map(|f| f.to_lowercase()).collect(),
    };
    let word_fillers = (!words.is_empty()).then(|| json!(words));
    // run as the outer command, this command's own snap takes every cut (or `"snap": false` keeps them
    // exact): the cut list inside must not snap first (a second snap of the same joins left slivers, and
    // its put-back fillers never reached the reply)
    let inner_snap = s.exec_depth > 1;
    let outer = !inner_snap;
    let r = crate::podcast_sources::atomic(s, "Sequence From Transcript", |work| {
        let seq = work.execute("file.newSequence", seq_p)?["sequence"].clone();
        // `fromItem` gives the clip's settings and places the whole clip: keep the settings only
        work.edit_sequence("Clear", |q, _, _| {
            for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
                t.items.clear();
                t.transitions.clear();
            }
            Ok(())
        })?;
        // phone clips report variable rates such as 30.303: the cut uses the nearest standard rate
        if p.get("fps").is_none() {
            let f = work.sequence_rate().as_f64();
            let std = [23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0];
            let near = std.iter().copied().min_by(|a, b| (a - f).abs().total_cmp(&(b - f).abs())).unwrap_or(30.0);
            if (near - f).abs() > 0.01
                && let (Some(r), Some(id)) = (crate::commands::fps_p(&json!({"fps": near}), FROM)?, seq.as_u64())
                && let Some(q) = Arc::make_mut(&mut work.project).sequence_mut(ItemId(id))
            {
                q.settings.frame_rate = r;
            }
        }
        let rate = work.sequence_rate();
        // the clean-cut rules (pauses heard in the sound, um's cut only where clean), when every piece's sound is
        // analysed; else the transcript's gaps and filler words below
        let planned = if rules.pauses.is_some() || !rules.fillers.is_empty() {
            pieces
                .iter()
                .map(|pc| {
                    crate::audio_analysis::for_item(work, pc.item)
                        .filter(|an| an.version >= crate::audio_analysis::CLEAN_CUT_VERSION)
                        .map(|an| (pc.item, crate::clean_cut::plan(&an, pc.range.start.seconds(), pc.range.end().seconds(), &rules, rate.as_f64())))
                })
                .collect::<Option<Vec<_>>>()
        } else {
            None
        };
        let mut at = Tick::ZERO;
        let mut clips = Vec::new();
        let mut v = json!({"sequence": seq});
        if let Some(plans) = &planned {
            let fps = rate.as_f64();
            let (mut asked, mut joins, mut pauses_cut, mut fillers_cut) = (0.0, 0usize, 0usize, 0usize);
            let mut left_in: Vec<Value> = Vec::new();
            let mut marks = Vec::new();
            for (pc, (item, plan)) in pieces.iter().zip(plans) {
                asked += pc.range.duration.seconds();
                for (k, (src, n)) in plan.pieces.iter().enumerate() {
                    let d = rate.tick_of(*n);
                    clips.push(json!({"item": item.0, "track": "V1", "audioTrack": "A1", "time": at.0, "insert": false, "sourceIn": Tick::from_seconds_f64(*src).0, "duration": d.0}));
                    at += d;
                    if let Some((next, _)) = plan.pieces.get(k + 1) {
                        marks.push((item.0, src + *n as f64 / fps, *next));
                        joins += 1;
                    }
                }
                pauses_cut += plan.pauses_cut;
                fillers_cut += plan.fillers_cut;
                left_in.extend(plan.left_in.iter().cloned());
            }
            crate::audio_snap::PLANNED.with(|m| m.borrow_mut().extend(marks));
            v["cuts"] = json!(joins);
            v["removedSeconds"] = json!(((asked - at.seconds()).max(0.0) * 1000.0).round() / 1000.0);
            v["pauses"] = json!({"cut": pauses_cut});
            if !rules.fillers.is_empty() {
                let mut f = json!({"removed": fillers_cut, "left": left_in.len()});
                if !left_in.is_empty() {
                    f["leftIn"] = json!(left_in);
                }
                v["fillers"] = f;
            }
        } else {
            for pc in &pieces {
                let a = rate.snap_nearest(pc.range.start);
                let d = rate.snap_nearest(pc.range.end()) - a;
                if d <= Tick::ZERO {
                    continue;
                }
                clips.push(json!({"item": pc.item.0, "track": "V1", "audioTrack": "A1", "time": at.0, "insert": false, "sourceIn": a.0, "duration": d.0}));
                at += d;
            }
        }
        // ranges given in seconds by the caller (not ones a job command worked out) are hard limits for the snap
        crate::audio_snap::RANGES
            .with(|m| m.borrow_mut().extend(pieces.iter().map(|pc| (pc.item.0, pc.range.start.seconds(), pc.range.end().seconds(), pc.exact && outer))));
        work.execute("timeline.placeMany", json!({"clips": clips}))?;
        // filler words the clean-cut rules do not take ("like", "you know": they need meaning, not sound) and
        // everything when the sound is not analysed: the transcript's cut list
        let (pauses, fillers) = if planned.is_some() { (None, word_fillers) } else { (pauses, fillers) };
        if pauses.is_some() || fillers.is_some() {
            let mut c = json!({});
            if let Some(m) = pauses {
                c["pauses"] = json!({"minSeconds": m, "keepSeconds": keep_air});
            }
            if let Some(f) = fillers {
                c["fillers"] = f;
            }
            if !inner_snap {
                c["snap"] = json!(false);
            }
            if !crate::transcript::sequence_words(work).is_empty() {
                let r = work.execute("sequence.cutList", c)?;
                let add = |a: &Value, b: &Value| json!(((a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0)) * 1000.0).round() / 1000.0);
                v["cuts"] = json!(v["cuts"].as_u64().unwrap_or(0) + r["count"].as_u64().unwrap_or(0));
                v["removedSeconds"] = add(&v["removedSeconds"], &r["removedSeconds"]);
                if let Some(k) = r.get("pausesKept") {
                    v["pausesKept"] = k.clone();
                }
            }
        }
        let q = work.active_sequence().ok_or(EngineError::NoSequence)?;
        v["duration"] = json!(r3(q.duration()));
        v["clips"] = json!(q.video_tracks.first().map_or(0, |t| t.items.len()));
        if let Some(new) = seq.as_u64().map(ItemId).filter(|_| rebuild) {
            match into {
                Some(old) => {
                    rebuild_into(work, new, old);
                    v["sequence"] = json!(old.0);
                    v["rebuilt"] = json!("in place: same sequence, one undo step (new=true makes another)");
                }
                None => mark_living(work, new, &name),
            }
        }
        Ok(v)
    })?;
    if let Some(id) = r["sequence"].as_u64() {
        s.events.push(crate::Event::OpenSequence(ItemId(id)));
    }
    // what each kept range says, so the agent can check its picks without another read
    let mut r = r;
    let ranges: Vec<Value> = pieces
        .iter()
        .take(60)
        .map(|pc| {
            let text = s.project.transcripts.get(&pc.item).map(|t| {
                let w: Vec<&str> = t.words[t.words_in(pc.range)].iter().map(|w| w.text.as_str()).collect();
                if w.len() <= 12 { w.join(" ") } else { format!("{} … {}", w[..7].join(" "), w[w.len() - 4..].join(" ")) }
            });
            json!([pc.item.0, r3(pc.range.start), r3(pc.range.end()), text.unwrap_or_default()])
        })
        .collect();
    r["ranges"] = json!(ranges);
    let approximate: Vec<&String> = pieces.iter().filter_map(|pc| pc.approximate.as_ref()).collect();
    if !approximate.is_empty() {
        // tell the user: these quotes were not word for word, `ranges` says what was really matched
        r["approximate"] = json!(approximate);
    }
    // a keep piece's key the cut does not read (`"speed":4`) is said, never silently dropped
    let warn: Vec<String> = p["keep"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, e)| Some((i, e.as_object()?)))
        .flat_map(|(i, o)| o.keys().filter(|k| !matches!(k.as_str(), "item" | "text" | "from" | "to" | "start" | "end")).map(move |k| (i, k.clone())))
        .map(|(i, k)| match crate::param_check::own_command(&k) {
            Some(c) => format!("keep[{i}] `{k}` ignored; {c}"),
            None => format!("keep[{i}] `{k}` ignored (a piece takes from/to, start/end, text, item)"),
        })
        .collect();
    if !warn.is_empty() {
        r["paramWarnings"] = json!(warn);
    }
    r["next"] = json!("sequence.editList to read the cut; transcript.createCaptions for captions");
    Ok(r)
}

/// Sequence metadata: the name a `cut` (the verb) made this sequence under; the same build run again rebuilds it.
pub const META_CUT: &str = "assembly.cut.name";
/// Sequence metadata: v1 was tagged by the first build, not by `version save` (whose first save names it in place).
pub const META_AUTO_VERSION: &str = "assembly.autoVersion";

/// The sequence an earlier `cut name=<name>` made, or a later version of its edit (`version save` copies): the open
/// one when it is one of them, else the newest version, else the newest.
fn living_cut(s: &Session, name: &str) -> Option<ItemId> {
    let edits: Vec<String> = s
        .project
        .sequences()
        .filter(|i| i.metadata.get(META_CUT).map(String::as_str) == Some(name))
        .filter_map(|i| crate::edit_versions::edit_of(&s.project, i.id))
        .collect();
    let marked: Vec<ItemId> = s
        .project
        .sequences()
        .filter(|i| {
            i.metadata.get(META_CUT).map(String::as_str) == Some(name) || crate::edit_versions::edit_of(&s.project, i.id).is_some_and(|e| edits.contains(&e))
        })
        .map(|i| i.id)
        .collect();
    if let Some(open) = s.state.active_sequence.filter(|a| marked.contains(a)) {
        return Some(open);
    }
    let version = |id: &ItemId| s.project.item(*id).and_then(|i| i.metadata.get("appa.version")).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    marked.into_iter().max_by_key(|id| (version(id), id.0))
}

/// A first build's cut: marked as this name's living cut and tagged v1 of an edit of that name (its name stays, so
/// `@name` keeps finding it).
fn mark_living(s: &mut Session, seq: ItemId, name: &str) {
    let pr = Arc::make_mut(&mut s.project);
    let stage = crate::edit_versions::STAGES[0];
    if crate::edit_versions::edit_of(pr, seq).is_none() {
        let v = crate::edit_versions::NewVersion { edit: name, number: 1, parent: None, stage, name: stage, note: "", option: "" };
        crate::edit_versions::tag_new(pr, seq, &v);
    }
    if let Some(it) = pr.items.get_mut(&seq) {
        it.name = name.to_string();
        it.metadata.insert(crate::edit_versions::TIER.into(), crate::edit_versions::MILESTONE.into());
        it.metadata.insert(META_AUTO_VERSION.into(), "1".into());
        it.metadata.insert(META_CUT.into(), name.into());
    }
}

/// The cut just built in `new` replaces what `old` shows (its id, name, version tags, review notes and tab stay), and
/// `new` goes. What the old cut's pages made (their graphics, the page records) goes with the old cut: the same
/// build's `page` lines place them again.
fn rebuild_into(s: &mut Session, new: ItemId, old: ItemId) {
    let pr = Arc::make_mut(&mut s.project);
    let Some(mut built) = pr.sequence(new).cloned() else { return };
    let Some(was) = pr.sequence(old).cloned() else { return };
    let before: Vec<ItemId> = was.all_tracks().flat_map(|t| &t.items).map(|c| c.item).collect();
    built.notes = was.notes;
    built.flags = was.flags;
    built.plans = was.plans;
    built.changes = was.changes;
    if let Some(q) = pr.sequence_mut(old) {
        *q = built;
    }
    if let Some(it) = pr.items.get_mut(&old) {
        // the build's own `page` and `cut join=` lines make these again
        it.metadata
            .retain(|k, _| k != crate::page_layout::META_CLIPS && !k.starts_with(crate::page_layout::META_PAGE) && k != crate::cut_framework::SET_BY_YOU);
    }
    crate::commands::clear_items(pr, &[new]);
    // engine-made graphics (layout bands, recorded pages) nothing shows any more
    let used: std::collections::HashSet<ItemId> =
        pr.sequences().filter_map(|i| i.as_sequence()).flat_map(|q| q.all_tracks()).flat_map(|t| &t.items).map(|c| c.item).collect();
    let mut gone: Vec<ItemId> = before
        .into_iter()
        .filter(|i| !used.contains(i))
        .filter(|i| pr.podcast_graphics.contains_key(i) || pr.item(*i).is_some_and(|it| it.metadata.contains_key("capture.dir")))
        .collect();
    gone.sort();
    gone.dedup();
    crate::commands::clear_items(pr, &gone);
    crate::edit_versions::swap_tab(&mut s.state, new, old);
}

// ---------------------------------------------------------------- edit list

fn track_label(video: bool, i: usize) -> String {
    format!("{}{}", if video { "V" } else { "A" }, i + 1)
}

pub(crate) fn edit_list(s: &mut Session, p: &Value) -> Result<Value> {
    let id = u64_p(p, "sequence").map(ItemId).or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    let q = s.project.sequence(id).ok_or_else(|| bad(LIST, format!("item {} is not a sequence", id.0)))?;
    let mut items: BTreeMap<u64, String> = BTreeMap::new();
    let mut out = json!({
        "sequence": id.0,
        "name": s.project.item(id).map(|i| i.name.clone()).unwrap_or_default(),
        "fps": (q.settings.frame_rate.as_f64() * 1000.0).round() / 1000.0,
        "size": [q.settings.width, q.settings.height],
        "duration": r3(q.duration()),
    });
    // audio clips that only mirror their linked video clip are folded into its row
    let mut folded: std::collections::HashSet<ClipId> = Default::default();
    let mut tracks = serde_json::Map::new();
    let row = |c: &TrackItem, items: &mut BTreeMap<u64, String>| {
        items.entry(c.item.0).or_insert_with(|| s.project.item(c.item).map(|i| i.name.clone()).unwrap_or_default());
        vec![json!(r3(c.start)), json!(r3(c.end())), json!(c.item.0), json!(r3(c.source_in)), json!(c.id.0)]
    };
    for (vi, t) in q.video_tracks.iter().enumerate() {
        let mut rows = Vec::new();
        for c in &t.items {
            let mut r = row(c, &mut items);
            if let Some(link) = c.link {
                let partner = q.audio_tracks.iter().enumerate().find_map(|(ai, at)| {
                    at.items
                        .iter()
                        .find(|a| {
                            a.link == Some(link)
                                && a.start == c.start
                                && a.duration == c.duration
                                && a.source_in == c.source_in
                                && a.item == c.item
                                && a.speed == c.speed
                        })
                        .map(|a| (ai, a.id))
                });
                if let Some((ai, aid)) = partner {
                    folded.insert(aid);
                    r.push(json!(track_label(false, ai)));
                }
            }
            extras(s, (q.settings.width, q.settings.height), c, &mut r);
            rows.push(Value::Array(r));
        }
        if !rows.is_empty() {
            tracks.insert(track_label(true, vi), Value::Array(rows));
        }
    }
    for (ai, t) in q.audio_tracks.iter().enumerate() {
        let mut rows = Vec::new();
        for c in t.items.iter().filter(|c| !folded.contains(&c.id)) {
            let mut r = row(c, &mut items);
            extras(s, (q.settings.width, q.settings.height), c, &mut r);
            rows.push(Value::Array(r));
        }
        if !rows.is_empty() {
            tracks.insert(track_label(false, ai), Value::Array(rows));
        }
    }
    // `track` / `from`..`to`: only those tracks / the rows overlapping that span (a window is marked
    // `partial`: sequence.applyEditList refuses it, since it would remove every row left out)
    let only: Option<Vec<String>> = match p.get("track") {
        Some(Value::String(t)) => Some(vec![t.clone()]),
        Some(Value::Array(a)) => Some(a.iter().filter_map(Value::as_str).map(String::from).collect()),
        _ => None,
    };
    let (from, to) = (f64_p(p, "from"), f64_p(p, "to"));
    if only.is_some() || from.is_some() || to.is_some() {
        let (a, b) = (from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY));
        let at = |r: &Value, k: usize| r.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        tracks.retain(|k, _| only.as_ref().is_none_or(|o| o.iter().any(|x| x == k)));
        for rows in tracks.values_mut() {
            if let Value::Array(rs) = rows {
                rs.retain(|r| at(r, 1) > a && at(r, 0) < b);
            }
        }
        tracks.retain(|_, rows| rows.as_array().is_some_and(|r| !r.is_empty()));
        let used: std::collections::HashSet<u64> =
            tracks.values().filter_map(Value::as_array).flatten().filter_map(|r| r.get(2).and_then(Value::as_u64)).collect();
        items.retain(|k, _| used.contains(k));
        if from.is_some() || to.is_some() {
            out["window"] = json!([from, to]);
            out["partial"] = json!(true);
        }
    }
    out["tracks"] = Value::Object(tracks);
    out["items"] = json!(items);
    let caps: Vec<Value> = q.caption_tracks.iter().map(|t| json!([t.name, t.captions.len()])).collect();
    if !caps.is_empty() {
        out["captions"] = json!(caps);
    }
    Ok(out)
}

fn extras(s: &Session, size: (u32, u32), c: &TrackItem, r: &mut Vec<Value>) {
    let mut x = json!({});
    if (c.speed - 1.0).abs() > 1e-9 {
        x["speed"] = json!(c.speed);
    }
    if !c.enabled {
        x["off"] = json!(true);
    }
    // only effects changed from their defaults count (every clip carries Motion / Opacity / Time Remapping)
    let center = (f64::from(size.0) / 2.0, f64::from(size.1) / 2.0);
    let source = assembly_render::source_size(&s.project, c.item).map_or(center, |(w, h)| (w as f64 / 2.0, h as f64 / 2.0));
    let fx = crate::commands::compact_effects(&c.effects, center, source);
    if !fx.is_empty() {
        x["fx"] = json!(fx.len());
    }
    if x.as_object().is_some_and(|o| !o.is_empty()) {
        r.push(x);
    }
}

struct Row {
    start: Tick,
    end: Tick,
    item: ItemId,
    source_in: Tick,
    id: Option<ClipId>,
    link: Option<String>,
    off: Option<bool>,
}

fn parse_row(track: &str, i: usize, v: &Value) -> Result<Row> {
    let at = |m: &str| bad(APPLY, format!("{track}[{i}]: {m}; a row is [start, end, item, in, clip id or null, \"A1\"?]"));
    let a = v.as_array().ok_or_else(|| at("not a list"))?;
    let f = |k: usize| a.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0);
    let (start, end, item, sin) = match (f(0), f(1), a.get(2).and_then(Value::as_u64), f(3)) {
        (Some(s), Some(e), Some(it), Some(i)) if e > s => (s, e, it, i),
        _ => return Err(at("needs start < end seconds, an item id and a source in (seconds)")),
    };
    let mut row = Row {
        start: Tick::from_seconds_f64(start),
        end: Tick::from_seconds_f64(end),
        item: ItemId(item),
        source_in: Tick::from_seconds_f64(sin),
        id: None,
        link: None,
        off: None,
    };
    for x in &a[4..] {
        match x {
            Value::Number(n) => row.id = n.as_u64().map(ClipId),
            Value::String(t) if t.starts_with('A') => row.link = Some(t.clone()),
            Value::Object(o) => row.off = o.get("off").and_then(Value::as_bool),
            Value::Null => {}
            other => return Err(at(&format!("unexpected {other}"))),
        }
    }
    Ok(row)
}

fn track_index(q: &assembly_project::Sequence, label: &str) -> Option<(bool, usize)> {
    let video = label.starts_with('V');
    let n: usize = label.get(1..)?.parse().ok()?;
    let len = if video {
        q.video_tracks.len()
    } else if label.starts_with('A') {
        q.audio_tracks.len()
    } else {
        return None;
    };
    (n >= 1 && n <= len).then_some((video, n - 1))
}

/// A picture clip as captions see it: timeline span, media item, source in (seconds), speed.
#[derive(Clone, Copy)]
struct Span {
    id: ClipId,
    start: f64,
    end: f64,
    item: ItemId,
    src: f64,
    speed: f64,
}

fn spans(items: &[TrackItem]) -> Vec<Span> {
    items
        .iter()
        .filter(|c| c.enabled && !c.reverse && c.speed > 0.0)
        .map(|c| Span { id: c.id, start: c.start.seconds(), end: c.end().seconds(), item: c.item, src: c.source_in.seconds(), speed: c.speed })
        .collect()
}

/// Where (source item, source seconds) sequence time `t` shows on `old` (`end`: a span's end
/// counts as inside, for a caption's out point).
fn source_at(old: &[Span], t: f64, end: bool) -> Option<(ClipId, ItemId, f64)> {
    const E: f64 = 1e-6;
    old.iter()
        .find(|c| if end { t > c.start + E && t <= c.end + E } else { t >= c.start - E && t < c.end - E })
        .map(|c| (c.id, c.item, c.src + (t - c.start) * c.speed))
}

/// The new sequence time of a source moment: on the same clip when it is still there, else the
/// first clip of that item showing it.
fn time_of(new: &[Span], id: ClipId, item: ItemId, src: f64, end: bool) -> Option<(usize, f64)> {
    const E: f64 = 1e-6;
    let shows = |c: &Span| {
        let (a, b) = (c.src, c.src + (c.end - c.start) * c.speed);
        c.item == item && if end { src > a + E && src <= b + E } else { src >= a - E && src < b - E }
    };
    let i = new.iter().position(|c| c.id == id && shows(c)).or_else(|| new.iter().position(shows))?;
    let c = new[i];
    Some((i, c.start + (src - c.src) / c.speed))
}

/// Re-time captions over the picture track after its clips moved, were trimmed or removed: each
/// caption keeps the words it showed (cut words drop out, a fully cut caption goes). Captions
/// that were not over a clip stay where they are. Returns how many captions changed.
fn captions_follow(q: &mut assembly_project::Sequence, vi: usize, before: &[Span]) -> usize {
    let after = spans(&q.video_tracks[vi].items);
    let rate = q.settings.frame_rate;
    let tick = |x: f64| rate.snap_nearest(Tick::from_seconds_f64(x.max(0.0)));
    let mut changed = 0;
    for t in q.caption_tracks.iter_mut().filter(|t| !t.locked) {
        let mut out = Vec::with_capacity(t.captions.len());
        for mut c in t.captions.drain(..) {
            let (a, b) = (c.start.seconds(), c.end().seconds());
            let (sa, sb) = (source_at(before, a, false), source_at(before, b, true));
            if sa.is_none() && sb.is_none() {
                out.push(c);
                continue;
            }
            let na = sa.and_then(|(id, it, x)| time_of(&after, id, it, x, false));
            let nb = sb.and_then(|(id, it, x)| time_of(&after, id, it, x, true));
            let (ns, ne) = match (na, nb) {
                (Some((i, x)), Some((j, y))) if i == j => (x, y),
                // the tail or the middle was cut: keep the part on the start's clip
                (Some((i, x)), _) => (x, after[i].end),
                (None, Some((j, y))) => (after[j].start, y),
                (None, None) => {
                    changed += 1;
                    continue;
                }
            };
            let (s0, e0) = (tick(ns), tick(ne));
            if e0 <= s0 {
                changed += 1;
                continue;
            }
            if s0 != c.start || e0 != c.end() {
                // a cut head keeps the caption's last words, a cut tail its first ones
                let (wa, wb) = if na.is_some() { (Tick::ZERO, e0 - s0) } else { ((c.duration - (e0 - s0)).max(Tick::ZERO), c.duration) };
                let words = c.words_window(wa, wb);
                c.set_words(words, e0 - s0);
                c.start = s0;
                c.duration = e0 - s0;
                changed += 1;
            }
            out.push(c);
        }
        out.sort_by_key(|c| c.start);
        // no overlaps: an earlier caption ends where the next begins
        for i in 1..out.len() {
            let next = out[i].start;
            let prev = &mut out[i - 1];
            if prev.end() > next {
                prev.duration = (next - prev.start).max(Tick::ZERO);
            }
        }
        out.retain(|c| c.duration > Tick::ZERO);
        t.captions = out;
    }
    changed
}

/// Sequence markers over the picture track follow it the way captions do: each keeps the source moment it
/// marked; one on cut material goes to where the cut closed (the next kept moment). Markers off the picture
/// (in a gap, past the end) stay. Returns how many moved.
fn markers_follow(q: &mut assembly_project::Sequence, vi: usize, before: &[Span]) -> usize {
    let after = spans(&q.video_tracks[vi].items);
    let rate = q.settings.frame_rate;
    let mut moved = 0;
    for m in q.markers.iter_mut() {
        let t = m.start.seconds();
        let Some(k) = before.iter().position(|c| t >= c.start - 1e-6 && t < c.end - 1e-6) else { continue };
        let Some((id, item, x)) = source_at(before, t, false) else { continue };
        let here = time_of(&after, id, item, x, false).map(|(_, nt)| nt);
        // cut: where the kept material right after it now starts (the same source, a little later), else the
        // next old clip that is still there
        let closed =
            || after.iter().filter(|c| c.item == item && c.src >= x - 1e-6 && c.src - x < 30.0).min_by(|a, b| a.src.total_cmp(&b.src)).map(|c| c.start);
        let next = || before[k + 1..].iter().find_map(|c| time_of(&after, c.id, c.item, c.src, false)).map(|(_, nt)| nt);
        let Some(nt) = here.or_else(closed).or_else(next) else { continue };
        let nt = rate.snap_nearest(Tick::from_seconds_f64(nt.max(0.0)));
        if nt != m.start {
            m.start = nt;
            moved += 1;
        }
    }
    q.markers.sort_by_key(|m| m.start);
    moved
}

pub(crate) fn apply_edit_list(s: &mut Session, p: &Value) -> Result<Value> {
    let list = p.get("list").unwrap_or(p);
    if list.get("partial").and_then(Value::as_bool) == Some(true) {
        return Err(bad(
            APPLY,
            "this list is a window (sequence.editList from/to): applying it would remove every clip outside the window; read the whole track (sequence.editList track=V1, no from/to) and apply that",
        ));
    }
    let tracks =
        list.get("tracks").and_then(Value::as_object).ok_or_else(|| bad(APPLY, "need `list` with `tracks` (the shape sequence.editList returns)"))?.clone();
    let seq_id = u64_p(list, "sequence").or_else(|| u64_p(p, "sequence")).map(ItemId).or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    if s.project.sequence(seq_id).is_none() {
        return Err(bad(APPLY, format!("item {} is not a sequence", seq_id.0)));
    }
    let mut parsed: Vec<(String, Vec<Row>)> = Vec::new();
    for (k, v) in &tracks {
        let rows = v.as_array().ok_or_else(|| bad(APPLY, format!("tracks.{k} is a list of rows")))?;
        parsed.push((k.clone(), rows.iter().enumerate().map(|(i, r)| parse_row(k, i, r)).collect::<Result<_>>()?));
    }
    let r = crate::podcast_sources::atomic(s, "Apply Edit List", |work| {
        work.state.active_sequence = Some(seq_id);
        let rate = work.sequence_rate();
        let snap = |t: Tick| rate.snap_nearest(t);
        let q = work.active_sequence().ok_or(EngineError::NoSequence)?;
        let mut targets: Vec<(bool, usize)> = Vec::new();
        for (k, rows) in &parsed {
            targets.push(
                track_index(q, k)
                    .ok_or_else(|| bad(APPLY, format!("no track {k} (the sequence has V1..V{}, A1..A{})", q.video_tracks.len(), q.audio_tracks.len())))?,
            );
            for r in rows {
                if let Some(l) = &r.link {
                    targets.push(track_index(q, l).filter(|(v, _)| !v).ok_or_else(|| bad(APPLY, format!("{k}: no audio track {l}")))?);
                }
            }
        }
        // every clip by id, to reuse (effects, links, names kept)
        let mut old: HashMap<ClipId, (bool, TrackItem)> = HashMap::new();
        for (v, ts) in [(true, &q.video_tracks), (false, &q.audio_tracks)] {
            for c in ts.iter().flat_map(|t| t.items.iter()) {
                old.insert(c.id, (v, c.clone()));
            }
        }
        // the lowest listed video track carries the picture the captions belong to
        let picture = parsed.iter().filter_map(|(k, _)| track_index(q, k)).filter(|(v, _)| *v).map(|(_, i)| i).min();
        let before: Vec<Span> = picture.map(|i| spans(&q.video_tracks[i].items)).unwrap_or_default();
        let mut new_rows = Vec::new();
        let mut kept = 0usize;
        // a swapped take (same clip id, another item) takes that item's name, and is filled again
        // when it filled the frame and the new item's picture is another size
        let (fw, fh) = (f64::from(q.settings.width), f64::from(q.settings.height));
        let fill_of = |item: ItemId| assembly_render::layer_size(&work.project, q, item).map(|(w, h)| (fw / w.max(1) as f64).max(fh / h.max(1) as f64) * 100.0);
        let mut swapped: HashMap<ClipId, (String, bool)> = HashMap::new();
        for (_, rows) in &parsed {
            for r in rows {
                let Some((true, c)) = r.id.and_then(|id| old.get(&id)) else { continue };
                if c.item == r.item {
                    continue;
                }
                let name = work.project.item(r.item).map(|i| i.name.clone()).unwrap_or_default();
                let scale = c.effect("motion").and_then(|m| m.param("scale")).and_then(|p| match p.value {
                    assembly_project::ParamValue::Float(x) => Some(x),
                    _ => None,
                });
                let (a, b) = (fill_of(c.item), fill_of(r.item));
                let refill = matches!((scale, a, b), (Some(x), Some(a), Some(b)) if (x - a).abs() < 0.5 && (a - b).abs() >= 0.5);
                swapped.insert(c.id, (name, refill));
            }
        }
        work.edit_sequence("Apply Edit List", |q, _, _| {
            // where each transition sat (its anchor clip edge), so it moves with its join below
            let anchors_before: Vec<Vec<Option<Tick>>> = q
                .video_tracks
                .iter()
                .chain(q.audio_tracks.iter())
                .map(|t| t.transitions.iter().map(|x| assembly_edit::transition_anchor(t, x)).collect())
                .collect();
            // the listed tracks (and linked audio tracks) are rebuilt from the rows
            // listed tracks are cleared; an audio track named only by a row's "A1" loses just the
            // linked partners of the listed tracks' clips (its other clips stay)
            let listed: Vec<(bool, usize)> = parsed.iter().filter_map(|(k, _)| track_index(q, k)).collect();
            let links: std::collections::HashSet<u64> =
                listed.iter().flat_map(|&(v, i)| if v { &q.video_tracks[i].items } else { &q.audio_tracks[i].items }).filter_map(|c| c.link).collect();
            for &(v, i) in &targets {
                let t = if v { &mut q.video_tracks[i] } else { &mut q.audio_tracks[i] };
                if listed.contains(&(v, i)) {
                    t.items.clear();
                } else {
                    t.items.retain(|c| c.link.is_none_or(|l| !links.contains(&l)));
                }
            }
            for (k, rows) in &parsed {
                let Some((v, ti)) = track_index(q, k) else { continue };
                for r in rows {
                    let (start, end) = (snap(r.start), snap(r.end));
                    // a clip id is reused only on the same kind of track (video or audio)
                    let reuse = r.id.and_then(|id| old.get(&id)).filter(|(ov, _)| *ov == v).map(|(_, c)| c);
                    match reuse {
                        Some(c) => {
                            let mut c = c.clone();
                            if let Some((name, _)) = swapped.get(&c.id) {
                                c.name = name.clone();
                            }
                            c.item = r.item;
                            c.start = start;
                            c.duration = end - start;
                            // rows are rounded to ms: an unchanged value keeps the exact time
                            if (c.source_in.seconds() - r.source_in.seconds()).abs() >= 0.0006 {
                                c.source_in = r.source_in;
                            }
                            if let Some(off) = r.off {
                                c.enabled = !off;
                            }
                            // the folded linked audio clip follows its video row
                            if let (Some(l), Some(link)) = (&r.link, c.link) {
                                let Some((_, ai)) = track_index(q, l) else { continue };
                                if let Some(mut a) = old.values().find(|(ov, a)| !ov && a.link == Some(link)).map(|(_, a)| a.clone()) {
                                    a.item = c.item;
                                    a.name = c.name.clone();
                                    a.start = c.start;
                                    a.duration = c.duration;
                                    a.source_in = c.source_in;
                                    a.enabled = c.enabled;
                                    q.audio_tracks[ai].items.push(a);
                                }
                            }
                            let t = if v { &mut q.video_tracks[ti] } else { &mut q.audio_tracks[ti] };
                            t.items.push(c);
                            kept += 1;
                        }
                        None => new_rows.push((k.clone(), v, start, end, r.item, r.source_in, r.link.clone(), r.off)),
                    }
                }
            }
            for (ti, t) in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()).enumerate() {
                t.items.sort_by_key(|c| c.start);
                // the same clip listed twice keeps its first row
                let mut seen = std::collections::HashSet::new();
                t.items.retain(|c| seen.insert(c.id));
                // a transition moves with its join (its anchor clip edge): a ripple never strands a crossfade
                let before = anchors_before.get(ti);
                let shifts: Vec<Option<Tick>> = t
                    .transitions
                    .iter()
                    .enumerate()
                    .map(|(k, x)| match (before.and_then(|b| b.get(k).copied().flatten()), assembly_edit::transition_anchor(t, x)) {
                        (Some(a), Some(b)) => Some(b - a),
                        _ => None,
                    })
                    .collect();
                for (x, d) in t.transitions.iter_mut().zip(&shifts) {
                    if let Some(d) = d {
                        x.start += *d;
                    }
                }
                // a transition stays only while both of its clips are still there, and still meet
                let span: HashMap<ClipId, (Tick, Tick)> = t.items.iter().map(|c| (c.id, (c.start, c.end()))).collect();
                t.transitions.retain(|x| {
                    let (f, to) = (x.from.map(|c| span.get(&c)), x.to.map(|c| span.get(&c)));
                    match (f, to) {
                        (Some(Some(a)), Some(Some(b))) => a.1 == b.0,
                        (Some(Some(_)), None) | (None, Some(Some(_))) => true,
                        _ => false,
                    }
                });
            }
            Ok(())
        })?;
        let refill: Vec<u64> = swapped.iter().filter(|(_, v)| v.1).map(|(c, _)| c.0).collect();
        if !refill.is_empty() {
            work.execute("clip.fillFrame", json!({"clips": refill}))?;
        }
        let mut added = 0usize;
        for (k, v, start, end, item, sin, link, off) in new_rows {
            let mut pl = json!({"item": item.0, "time": start.0, "sourceIn": sin.0, "duration": (end - start).0, "insert": false});
            if v {
                pl["track"] = json!(k);
                match link {
                    Some(l) => pl["audioTrack"] = json!(l),
                    None => pl["audio"] = json!(false),
                }
            } else {
                pl["audioTrack"] = json!(k);
                pl["video"] = json!(false);
            }
            let r = work.execute("timeline.place", pl).map_err(|e| bad(APPLY, format!("{k}: placing item {} at {:.3}s: {e}", item.0, start.seconds())))?;
            if off == Some(true) {
                let ids: Vec<u64> = r["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
                work.edit_sequence("Disable", |q, _, _| {
                    for t in q.all_tracks_mut() {
                        for c in t.items.iter_mut().filter(|c| ids.contains(&c.id.0)) {
                            c.enabled = false;
                        }
                    }
                    Ok(())
                })?;
            }
            added += 1;
        }
        // captions follow the words they show: through the picture track's source times
        let moved = match picture {
            Some(vi) => work.edit_sequence("Captions Follow", |q, _, _| Ok(captions_follow(q, vi, &before)))?,
            None => 0,
        };
        let markers = match picture {
            Some(vi) => work.edit_sequence("Markers Follow", |q, _, _| Ok(markers_follow(q, vi, &before)))?,
            None => 0,
        };
        let q = work.active_sequence().ok_or(EngineError::NoSequence)?;
        let mut out = json!({"kept": kept, "added": added, "duration": r3(q.duration())});
        if picture.is_some() {
            out["captionsMoved"] = json!(moved);
        }
        if markers > 0 {
            out["markersMoved"] = json!(markers);
        }
        Ok(out)
    })?;
    let mut r = r;
    let mut findings = Vec::new();
    if let Ok(qc) = s.execute("qc.sequence", json!({})) {
        findings.extend(qc["findings"].as_array().into_iter().flatten().take(10).cloned());
    }
    r["findings"] = json!(findings);
    Ok(r)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    let spec = |id, label, params, enabled, run, journal| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal };
    vec![
        spec(
            IMPORT,
            "Import Transcript File",
            r#"{"item":id,"path":file (Deepgram JSON, Whisper JSON, {sentences:[{tokens}]}, native words in seconds or ticks, SRT, WebVTT)} | {"item":id,"transcript":<any of those JSON shapes>} | {"files":[{"item":id,"path":file}]} | {"folder":dir (each file matched to the media item with the same file name stem)} -> {item, words, span (media seconds), speakers, read (how to read it)} or {imported:[[item, file, words]], unmatched?}; files for the same item merge (parts of one recording); one Undo"#,
            always,
            |s, p| if p.get("files").is_some() || p.get("folder").is_some() { import(s, p, IMPORT) } else { crate::transcript::set(s, p) },
            true,
        ),
        spec(
            FROM,
            "Sequence From Transcript",
            r#"{"item":id?,"keep":[[start,end] source seconds | "quoted text" | {"item":id?,"text":str} | {"item":id?,"from":"text","to":"text"} | {"item":id,"start":s?,"end":s?}]? (default: the whole item),"items":[id]? (whole clips in order, when no keep),"removePauses":true (pauses heard in the sound, by what they follow: mid-sentence over 0.5 s -> 0.25 s, after . or ? over 0.8 s -> 0.5 s, speaker change over 1 s -> 0.65 s) | seconds (pauses over that, any class)?,"keepSeconds":air (every shortened pause; default by class)?,"removeFillers":true|[str]? (um/uh cut only where clean: at the next word's real onset, never chopping a word; the ones left are listed with why; "like" / "you know" by the transcript),"pad":s=0.1 (around text picks)?,"name":str?,"width":n?,"height":n?,"fps":n?,"rebuild":true? (the cut verb: a cut this name made before is rebuilt in place, same sequence; else the new one becomes v1 of an edit of that name)} -> {sequence, rebuilt?, duration, clips, cuts?, removedSeconds?, pauses?: {cut}, fillers?: {removed, left, leftIn?: [{text, source: [s, s], why}]}, crossfades?, ranges:[[item,in,out,text]]}; every join gets a 2-frame crossfade; text is found at or after the previous pick of that item; edges inside a word move out to the word; a new sequence (settings of the first clip) opens; one Undo"#,
            always,
            from_transcript,
            true,
        ),
        spec(
            LIST,
            "Edit List",
            r#"{"sequence":id?,"track":"V1"|["V1","A1"]? (only those tracks),"from":seconds?,"to":seconds? (only rows overlapping that span; marked partial: read-only, applyEditList refuses it)} -> {sequence, name, fps, size, duration, tracks:{"V1":[[start,end,item,in,clipId,"A1"?,{speed?,off?,fx?}?]],"A2":[...]}, items:{id:name}, captions?:[[track,count]]}; seconds; a video row with "A1" also stands for its linked audio clip on A1"#,
            has_seq,
            edit_list,
            false,
        ),
        spec(
            APPLY,
            "Apply Edit List",
            r#"{"list":{"tracks":{"V1":[[start,end,item,in,clipId|null,"A1"?,{"off":bool}?]],...},"sequence":id?}} (the shape sequence.editList returns; only the tracks you list change) -> {kept, added, duration, findings}; each listed track becomes exactly its rows: a row with a clip id moves/trims that clip (its effects stay), a row without one places the item, clips not listed are removed; a "A1" row rebuilds its linked audio on A1 too; captions over the lowest listed video track follow the words they show (moved, trimmed or dropped with their clips; captionsMoved counts them), sequence markers on it keep their moment (markersMoved); one Undo"#,
            has_seq,
            apply_edit_list,
            true,
        ),
    ]
}

#[cfg(test)]
#[path = "edit_list_tests.rs"]
mod tests;
