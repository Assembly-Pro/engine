//! Caption commands: caption tracks, caption editing, caption file import/export.
//!
//! Ids (`captions.*`) follow the reference editor's Sequence ▸ Captions menu and the Text panel's Captions tab.
//! Captions are addressed by id (`caption`, `captions`); without one, commands use the caption
//! selection (`EditorState::caption_selection`) or the caption under the playhead. Caption tracks
//! are addressed by id or `"C1"`, `"C2"`… (top first); the default is the first caption track.

use serde_json::{Value, json};

use assembly_captions::{Document, Format, WordTiming, WriteOptions};
use assembly_edit as edit;
use assembly_edit::Edge;
use assembly_project::{CaptionAlign, CaptionAnchor, CaptionFormat, CaptionStyle, CaptionTrack, ClipId, SequenceSettings, TrackId};
use assembly_time::{Tick, TimeDisplay, format_time};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, time_p, u64_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(
    id: &'static str,
    label: &'static str,
    menu: &'static [&'static str],
    shortcut: Option<&'static str>,
    params: &'static str,
    enabled: Enabled,
    run: Run,
) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut, params, enabled, run, journal: true }
}

fn secs(t: Tick) -> f64 {
    (t.0 as f64 / assembly_time::TICKS_PER_SECOND as f64 * 1000.0).round() / 1000.0
}

/// Captions on `track` (other than `id`) that overlap `[start, end)`: (id, start, end).
fn in_the_way(q: &assembly_project::Sequence, track: TrackId, id: Option<ClipId>, start: Tick, end: Tick) -> Vec<(ClipId, Tick, Tick)> {
    q.caption_track(track)
        .map(|t| t.captions.iter().filter(|c| Some(c.id) != id && c.start < end && start < c.end()).map(|c| (c.id, c.start, c.end())).collect())
        .unwrap_or_default()
}

/// The overlap error: which captions are in the way, and the same call with `trimNeighbors` to copy.
fn overlap_error(cmd: &str, p: &Value, hits: &[(ClipId, Tick, Tick)]) -> EngineError {
    let list: Vec<String> = hits.iter().map(|(c, a, b)| format!("caption {} ({}-{} s)", c.0, secs(*a), secs(*b))).collect();
    let mut q = p.clone();
    q["trimNeighbors"] = json!(true);
    bad(
        cmd,
        format!(
            "captions would overlap: {} {} in the way. Shorten or move it first (captions.setTimes on it), or pass trimNeighbors:true to trim neighbours back to this caption's edges, e.g. {{\"id\":\"{cmd}\",\"params\":{q}}}",
            list.join(", "),
            if hits.len() == 1 { "is" } else { "are" }
        ),
    )
}

/// `trimNeighbors`: shorten each caption in the way back to `[start, end)`'s edges (one that lies
/// inside the span is an error: delete it instead).
fn trim_neighbours(cmd: &str, q: &mut assembly_project::Sequence, hits: &[(ClipId, Tick, Tick)], start: Tick, end: Tick, ctx: &edit::EditCtx) -> Result<()> {
    for &(c, a, b) in hits {
        let (na, nb) = if a < start {
            (a, start)
        } else if b > end {
            (end, b)
        } else {
            (a, a)
        };
        if nb - na < ctx.min_duration {
            return Err(bad(
                cmd,
                format!(
                    "caption {} ({}-{} s) lies inside the new times; delete it first: {{\"id\":\"captions.delete\",\"params\":{{\"captions\":[{}]}}}}",
                    c.0,
                    secs(a),
                    secs(b),
                    c.0
                ),
            ));
        }
        edit::captions::set_caption_times(q, c, na, nb, ctx)?;
    }
    Ok(())
}

fn has_caption_track(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.active_sequence().is_some_and(|q| !q.caption_tracks.is_empty()) { Ok(()) } else { Err("the sequence has no caption track".into()) }
}

fn has_captions(s: &Session) -> std::result::Result<(), String> {
    has_caption_track(s)?;
    if s.active_sequence().is_some_and(|q| q.caption_tracks.iter().any(|t| !t.captions.is_empty())) { Ok(()) } else { Err("there are no captions".into()) }
}

/// The caption track named by `track` (id or "C1"…), else the first one.
pub fn track_param(s: &Session, p: &Value) -> Option<TrackId> {
    let seq = s.active_sequence()?;
    match p.get("track") {
        Some(Value::Number(n)) => n.as_u64().map(TrackId).filter(|t| seq.caption_track(*t).is_some()),
        Some(Value::String(name)) => {
            let idx: usize = name.trim_start_matches(['C', 'c']).parse().ok()?;
            seq.caption_tracks.get(idx.checked_sub(1)?).map(|t| t.id)
        }
        _ => seq.caption_tracks.first().map(|t| t.id),
    }
}

pub(crate) fn caption_ids(s: &Session, p: &Value) -> Vec<ClipId> {
    if let Some(a) = p.get("captions").and_then(Value::as_array) {
        return a.iter().filter_map(Value::as_u64).map(ClipId).collect();
    }
    if let Some(c) = u64_p(p, "caption") {
        return vec![ClipId(c)];
    }
    if !s.state.caption_selection.is_empty() {
        return s.state.caption_selection.clone();
    }
    // the caption under the playhead on the first caption track that has one
    let t = s.playhead();
    s.active_sequence().and_then(|q| q.caption_tracks.iter().find_map(|tr| tr.caption_at(t).map(|c| c.id))).into_iter().collect()
}

fn one_caption(s: &Session, p: &Value, cmd: &str) -> Result<ClipId> {
    caption_ids(s, p).first().copied().ok_or_else(|| bad(cmd, "no caption (pass `caption` or select one)"))
}

/// Remember a hand correction on its track (a later one for the same text replaces it).
pub(crate) fn record_correction(t: &mut assembly_project::CaptionTrack, find: &str, with: &str) {
    if find.trim().is_empty() || find == with {
        return;
    }
    t.corrections.retain(|[f, _]| !f.eq_ignore_ascii_case(find));
    t.corrections.push([find.to_string(), with.to_string()]);
}

/// Apply a track's remembered corrections to its captions (captions made again from the transcript).
pub(crate) fn apply_corrections(t: &mut assembly_project::CaptionTrack) -> usize {
    let mut n = 0;
    let fixes = t.corrections.clone();
    for [f, w] in &fixes {
        let mut k_all = 0;
        for c in &mut t.captions {
            let (text, k) = replace_text(&c.text, f, w);
            if k > 0 {
                c.text = text;
                k_all += k;
            }
        }
        if k_all == 0 {
            let texts: Vec<(ClipId, String)> = t.captions.iter().map(|c| (c.id, c.text.clone())).collect();
            for (id, text) in replace_across(&texts, f, w) {
                if let Some(c) = t.captions.iter_mut().find(|c| c.id == id) {
                    c.text = text;
                    k_all += 1;
                }
            }
        }
        n += k_all;
    }
    n
}

/// Item metadata key holding the word fixes of `captions fix=` (a JSON object, heard words -> corrected words). Kept on
/// the source media the words were heard in (the open sequence when it has no transcript), so they outlive the
/// sequence: captions made again later, also on a cut rebuilt as a new sequence, get them ([`saved_fixes`]).
pub(crate) const FIXES_KEY: &str = "appa.captionFixes";

/// Every word fix saved in the project (`captions fix=`), heard words -> corrected words.
pub(crate) fn saved_fixes(p: &assembly_project::Project) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for it in p.items.values() {
        let Some(m) = it.metadata.get(FIXES_KEY).and_then(|j| serde_json::from_str::<serde_json::Map<String, Value>>(j).ok()) else { continue };
        for (f, w) in m {
            if let Some(w) = w.as_str()
                && !out.iter().any(|(x, _)| x.eq_ignore_ascii_case(&f))
            {
                out.push((f, w.to_string()));
            }
        }
    }
    out
}

/// Replace the spoken phrase `find` (consecutive words, case and edge punctuation ignored) by `with` in one caption.
/// The new words share the matched words' time (spread evenly); every other word keeps its timing; the text follows
/// the words. Never adds words elsewhere: only a matched phrase is replaced. Returns the number of places.
pub(crate) fn fix_caption(c: &mut assembly_project::Caption, find: &str, with: &str) -> usize {
    let core = |w: &str| w.trim_matches(|ch: char| !ch.is_alphanumeric()).to_lowercase();
    let fw: Vec<String> = find.split_whitespace().map(core).filter(|w| !w.is_empty()).collect();
    let ww: Vec<&str> = with.split_whitespace().collect();
    if fw.is_empty() || ww.is_empty() || !c.media.is_empty() {
        return 0;
    }
    let mut d = c.clone();
    d.ensure_words();
    let (mut n, mut i) = (0, 0);
    while i + fw.len() <= d.words.len() {
        if !d.words[i..i + fw.len()].iter().zip(&fw).all(|(w, f)| core(&w.text) == *f) {
            i += 1;
            continue;
        }
        let span: Vec<assembly_project::CaptionWord> = d.words.drain(i..i + fw.len()).collect();
        let (Some(first), Some(lastw)) = (span.first().cloned(), span.last()) else { break };
        let (a, b) = (first.start, lastw.end.max(first.start));
        // the heard phrase's edge punctuation stays ("Pala," -> "Impala,") unless `with` brings its own
        let lead: String = first.text.chars().take_while(|ch| !ch.is_alphanumeric()).collect();
        let last = &lastw.text;
        let trail = &last[last.trim_end_matches(|ch: char| !ch.is_alphanumeric()).len()..];
        let m = ww.len() as i64;
        let step = (b - a).0 / m;
        let new: Vec<assembly_project::CaptionWord> = ww
            .iter()
            .enumerate()
            .map(|(k, t)| {
                let k = k as i64;
                let mut text = t.to_string();
                if k == 0 && t.starts_with(char::is_alphanumeric) {
                    text.insert_str(0, &lead);
                }
                if k == m - 1 && t.ends_with(char::is_alphanumeric) {
                    text.push_str(trail);
                }
                let end = if k == m - 1 { b } else { a + Tick(step * (k + 1)) };
                let mut w = assembly_project::CaptionWord::new(text, a + Tick(step * k), end);
                if k == 0 {
                    w.br = first.br;
                    w.key = span.iter().any(|x| x.key);
                    w.style = first.style.clone();
                }
                w
            })
            .collect();
        d.words.splice(i..i, new);
        i += ww.len();
        n += 1;
    }
    if n > 0 {
        d.sync_text();
        *c = d;
    }
    n
}

/// Apply word fixes to a caption track: for each fix, how many captions changed.
pub(crate) fn fix_track(t: &mut CaptionTrack, fixes: &[(String, String)]) -> Vec<usize> {
    fixes
        .iter()
        .map(|(f, w)| {
            let n = t.captions.iter_mut().filter_map(|c| (fix_caption(c, f, w) > 0).then_some(())).count();
            if n > 0 {
                return n;
            }
            // the phrase split over two captions ("96 and" | "Pala ..."): replaced word by word across them
            let texts: Vec<(ClipId, String)> = t.captions.iter().filter(|c| c.media.is_empty()).map(|c| (c.id, c.text.clone())).collect();
            let across = replace_across(&texts, f, w);
            for (id, text) in &across {
                if let Some(c) = t.caption_mut(*id) {
                    c.set_text(text);
                }
            }
            across.len()
        })
        .collect()
}

/// `captions fix=`: correct misheard words in the open sequence's captions (and the captions of the sequences nested
/// in it) now, and save the fixes in the project so captions made again later get them too. One undo step.
/// Reply: per fix, how many captions changed; fixes that matched nothing are named.
pub(crate) fn fix_words(s: &mut Session, fixes: &[(String, String)]) -> Result<Value> {
    let seq = s.state.active_sequence.filter(|id| s.project.sequence(*id).is_some()).ok_or(EngineError::NoSequence)?;
    // where the words were heard: the media under the open cut (through its nests), else the sequence itself
    let mut owners: Vec<assembly_project::ItemId> = Vec::new();
    for w in crate::transcript::sequence_words(s).into_iter().chain(crate::transcript::nested_words(s)) {
        if !owners.contains(&w.item) {
            owners.push(w.item);
        }
    }
    if owners.is_empty() {
        owners.push(seq);
    }
    // the open sequence and every sequence nested in it (bounded depth)
    let mut seqs = vec![seq];
    let mut k = 0;
    while let Some(id) = seqs.get(k).copied() {
        k += 1;
        if seqs.len() > 64 {
            break;
        }
        let Some(q) = s.project.sequence(id) else { continue };
        for c in q.video_tracks.iter().chain(q.audio_tracks.iter()).flat_map(|t| t.items.iter()) {
            if s.project.sequence(c.item).is_some() && !seqs.contains(&c.item) {
                seqs.push(c.item);
            }
        }
    }
    let mut counts = vec![0usize; fixes.len()];
    s.edit("Fix Caption Words", |p, _| {
        for id in &owners {
            if let Some(it) = p.items.get_mut(id) {
                let mut m = it.metadata.get(FIXES_KEY).and_then(|j| serde_json::from_str::<serde_json::Map<String, Value>>(j).ok()).unwrap_or_default();
                for (f, w) in fixes {
                    m.retain(|x, _| !x.eq_ignore_ascii_case(f));
                    m.insert(f.clone(), json!(w));
                }
                it.metadata.insert(FIXES_KEY.into(), Value::Object(m).to_string());
            }
        }
        for id in &seqs {
            let Some(q) = p.sequence_mut(*id) else { continue };
            for t in q.caption_tracks.iter_mut().filter(|t| !t.locked) {
                for (n, c) in counts.iter_mut().zip(fix_track(t, fixes)) {
                    *n += c;
                }
            }
        }
        Ok(())
    })?;
    let fixed: serde_json::Map<String, Value> = fixes.iter().zip(&counts).map(|((f, _), n)| (f.clone(), json!(n))).collect();
    let unmatched: Vec<&str> = fixes.iter().zip(&counts).filter(|(_, n)| **n == 0).map(|((f, _), _)| f.as_str()).collect();
    let mut out = json!({"fixed": fixed, "saved": true});
    if !unmatched.is_empty() {
        out["unmatched"] = json!(unmatched);
    }
    Ok(out)
}

/// `find` as consecutive words across neighbouring captions (case and edge punctuation ignored),
/// replaced word by word (`with` has the same number of words) or all into the first word's
/// place. Returns the changed captions' new texts.
pub(crate) fn replace_across(caps: &[(ClipId, String)], find: &str, with: &str) -> Vec<(ClipId, String)> {
    let core = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let fw: Vec<String> = find.split_whitespace().map(core).collect();
    let ww: Vec<&str> = with.split_whitespace().collect();
    if fw.len() < 2 || fw.iter().any(String::is_empty) {
        return Vec::new();
    }
    // every word: (caption index, byte range in its text)
    let mut words: Vec<(usize, usize, usize)> = Vec::new();
    for (ci, (_, text)) in caps.iter().enumerate() {
        let mut start = None;
        for (i, ch) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
            match (ch.is_whitespace(), start) {
                (false, None) => start = Some(i),
                (true, Some(a)) => {
                    words.push((ci, a, i));
                    start = None;
                }
                _ => {}
            }
        }
    }
    let mut texts: Vec<String> = caps.iter().map(|c| c.1.clone()).collect();
    let mut edits: Vec<(usize, usize, usize, String)> = Vec::new();
    let mut i = 0;
    while i + fw.len() <= words.len() {
        let hit = (0..fw.len()).all(|k| {
            let (ci, a, b) = words[i + k];
            core(&caps[ci].1[a..b]) == fw[k]
        });
        if !hit {
            i += 1;
            continue;
        }
        for k in 0..fw.len() {
            let (ci, a, b) = words[i + k];
            let w = &caps[ci].1[a..b];
            // keep the word's own leading/trailing punctuation around the new word
            let lead = w.len() - w.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
            let trail = w.len() - w.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
            let new = if ww.len() == fw.len() {
                ww[k].to_string()
            } else if k == 0 {
                ww.join(" ")
            } else {
                String::new()
            };
            edits.push((ci, a + lead, b - trail, new));
        }
        i += fw.len();
    }
    // apply from the end of each text so earlier ranges stay valid
    edits.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.cmp(&x.1)));
    let mut changed = std::collections::BTreeSet::new();
    for (ci, a, b, new) in edits {
        if a <= b && b <= texts[ci].len() {
            texts[ci].replace_range(a..b, &new);
            changed.insert(ci);
        }
    }
    changed.into_iter().map(|ci| (caps[ci].0, texts[ci].trim().replace("  ", " "))).filter(|(id, t)| caps.iter().any(|c| c.0 == *id && c.1 != *t)).collect()
}

/// The words that differ between two caption texts, with one unchanged word of context on each
/// side when there is one (`"bear necessities"` -> `"bare necessities"`), or None when nothing changed.
pub(crate) fn changed_words(old: &str, new: &str) -> Option<(String, String)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split_whitespace().collect(), new.split_whitespace().collect());
    if a == b {
        return None;
    }
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a.iter().rev().zip(b.iter().rev()).take(max_suf).take_while(|(x, y)| x == y).count();
    let (lo, hi_a, hi_b) = (pre.saturating_sub(1), (a.len() - suf + 1).min(a.len()), (b.len() - suf + 1).min(b.len()));
    let (fa, fb) = (a[lo..hi_a].join(" "), b[lo..hi_b].join(" "));
    (!fa.is_empty()).then_some((fa, fb))
}

/// Case-insensitive replace of every `find` in a caption's text, skipping `<…>` markup tags (GFX-086).
/// Returns the new text and the number of replacements.
pub fn replace_text(text: &str, find: &str, with: &str) -> (String, usize) {
    let n = find.chars().count();
    if n == 0 {
        return (text.to_string(), 0);
    }
    // a space in `find` also matches a line break (the words sit on two lines)
    let same = |a: char, b: char| a == b || (a.is_whitespace() && b.is_whitespace()) || a.to_lowercase().eq(b.to_lowercase());
    let (mut out, mut count, mut in_tag) = (String::with_capacity(text.len()), 0, false);
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        // a tag runs to the next '>' (as `styled_text` reads it)
        if !in_tag && c == '<' && rest.contains('>') {
            in_tag = true;
        }
        let hit = !in_tag && rest.chars().count() >= n && rest.chars().zip(find.chars()).all(|(a, b)| same(a, b));
        if hit {
            let len: usize = rest.chars().take(n).map(char::len_utf8).sum();
            out.push_str(with);
            count += 1;
            rest = rest.get(len..).unwrap_or_default();
            continue;
        }
        if in_tag && c == '>' {
            in_tag = false;
        }
        out.push(c);
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
    }
    (out, count)
}

/// `captions.replace`: Replace (one caption) / Replace All (the track) in the Text panel; one undo step.
fn replace_captions(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.replace";
    let find = str_p(p, "find").filter(|f| !f.is_empty()).ok_or_else(|| bad(CMD, "need `find`"))?.to_string();
    let with = str_p(p, "with").ok_or_else(|| bad(CMD, "need `with`"))?.to_string();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let only = u64_p(p, "caption").map(ClipId);
    let tid = match only {
        Some(c) => seq.caption_tracks.iter().find(|t| t.caption(c).is_some()).map(|t| t.id).ok_or_else(|| bad(CMD, format!("no caption {}", c.0)))?,
        None => track_param(s, p).ok_or_else(|| bad(CMD, "no such caption track"))?,
    };
    let track = seq.caption_track(tid).ok_or_else(|| bad(CMD, "no such caption track"))?;
    let changes: Vec<(ClipId, String, usize)> = track
        .captions
        .iter()
        .filter(|c| only.is_none_or(|o| o == c.id))
        .map(|c| {
            let (t, n) = replace_text(&c.text, &find, &with);
            (c.id, t, n)
        })
        .filter(|(_, _, n)| *n > 0)
        .collect();
    // words split over two captions ("... the bear" | "necessities ..."): replaced word by word
    let changes = if changes.is_empty() && only.is_none() {
        let texts: Vec<(ClipId, String)> = track.captions.iter().map(|c| (c.id, c.text.clone())).collect();
        replace_across(&texts, &find, &with).into_iter().map(|(id, t)| (id, t, 1)).collect()
    } else {
        changes
    };
    let total: usize = changes.iter().map(|c| c.2).sum();
    if total > 0 {
        s.edit_sequence(if only.is_some() { "Replace" } else { "Replace All" }, |q, _, _| {
            for (id, t, _) in &changes {
                edit::captions::set_caption(q, *id, Some(t), None)?;
            }
            // remembered, so captions made again from the transcript get the fix too
            if let Some(t) = q.caption_tracks.iter_mut().find(|t| t.id == tid) {
                record_correction(t, &find, &with);
            }
            Ok(())
        })?;
    }
    Ok(json!({"replaced": total, "captions": changes.iter().map(|c| c.0.0).collect::<Vec<_>>()}))
}

pub(crate) fn parse_color(v: &Value) -> Option<[u8; 4]> {
    if let Some(a) = v.as_array() {
        let c: Vec<u8> = a.iter().filter_map(|x| x.as_u64().map(|n| n.min(255) as u8)).collect();
        return match c.len() {
            3 => Some([c[0], c[1], c[2], 255]),
            4 => Some([c[0], c[1], c[2], c[3]]),
            _ => None,
        };
    }
    let h = v.as_str()?.trim_start_matches('#');
    let b = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => Some([b(0)?, b(2)?, b(4)?, 255]),
        8 => Some([b(0)?, b(2)?, b(4)?, b(6)?]),
        _ => None,
    }
}

pub(crate) fn hex(c: [u8; 4]) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", c[0], c[1], c[2], c[3])
}

/// The caption format of a file, if it is one (extension `.srt` / `.vtt` / `.scc` / `.mcc` /
/// `.stl` / `.ttml` / `.dfxp` / `.xml` / `.ass` / `.ssa`, confirmed by content).
pub fn detect(path: &str, bytes: &[u8]) -> Option<Format> {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if !matches!(ext.as_deref(), Some("srt" | "vtt" | "scc" | "webvtt" | "mcc" | "stl" | "ttml" | "dfxp" | "xml" | "ass" | "ssa")) {
        return None;
    }
    assembly_captions::detect(bytes, ext.as_deref())
}

/// Import a caption file as a new caption track in the active sequence (a new sequence is made
/// when none is open), snapped to the sequence's frames. One undo step. Word timing in the file
/// (WebVTT inline timestamps, ASS karaoke) becomes the captions' words; a styled file's look
/// (ASS/SSA) becomes the track look.
pub fn import(s: &mut Session, path: &str, bytes: &[u8], format: Format, name: Option<&str>) -> Result<Value> {
    let mut doc = assembly_captions::parse(bytes, format).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let stem = std::path::Path::new(path).file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Captions".into());
    let track_name = name.map(str::to_string).unwrap_or_else(|| stem.clone());
    let seq_id = match s.state.active_sequence.filter(|id| s.project.sequence(*id).is_some()) {
        Some(id) => id,
        None => {
            let id = s.edit("New Sequence", |p, _| Ok(p.new_sequence(&stem, SequenceSettings::default(), 3, 3, None)))?;
            s.state.active_sequence = Some(id);
            s.state.open_sequences.push(id);
            id
        }
    };
    let rate = s.project.sequence(seq_id).map(|q| q.settings.frame_rate).unwrap_or_default();
    doc.snap_to_frames(rate);
    let n = doc.cues.len();
    let warnings = doc.warnings.clone();
    let tid = s.edit(&format!("Import Captions {stem}"), |p, st| {
        let tid = TrackId(p.alloc_id());
        let mut next = p.next_id;
        let mut alloc = || {
            let v = next;
            next += 1;
            v
        };
        let mut track = assembly_captions::track_from_document(&doc, tid, &track_name, format.track_format(), &mut alloc);
        fix_track(&mut track, &saved_fixes(p));
        if let Some(look) = &doc.look {
            track.style = look.clone();
        }
        if format == Format::Scc {
            track.style.background_color = [0, 0, 0, 255];
        }
        p.next_id = next;
        let q = p.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        q.caption_tracks.insert(0, track);
        q.check().map_err(EngineError::Other)?;
        st.caption_selection.clear();
        Ok(tid)
    })?;
    Ok(json!({"format": format.name(), "sequence": seq_id.0, "track": tid.0, "captions": n, "warnings": warnings}))
}

/// Delete captions (Clear / Ripple Delete with captions selected).
pub fn delete(s: &mut Session, ids: &[ClipId], ripple: bool) -> Result<Value> {
    if ids.is_empty() {
        return Err(bad("captions.delete", "no captions"));
    }
    let ids = ids.to_vec();
    let n = s.edit_sequence(if ripple { "Ripple Delete Captions" } else { "Delete Captions" }, |q, _, st| {
        let n = edit::captions::delete_captions(q, &ids, ripple)?;
        st.caption_selection.retain(|c| !ids.contains(c));
        Ok(n)
    })?;
    Ok(json!({"deleted": n}))
}

fn caption_json(s: &Session, c: &assembly_project::Caption, words: bool) -> Value {
    let q = s.active_sequence();
    let (rate, df) = q.map(|q| (q.settings.frame_rate, q.settings.drop_frame)).unwrap_or_default();
    let tc = |t: Tick| format_time(t, rate, df, TimeDisplay::Timecode, 48_000);
    let mut v = json!({
        "id": c.id.0,
        "start": c.start.0,
        "end": c.end().0,
        "in": tc(c.start),
        "out": tc(c.end()),
        "duration": tc(c.duration),
        "text": c.text,
        "speaker": c.speaker,
        "settings": c.settings,
        "rendering": if c.media.is_empty() { "text" } else { "generated" },
        "style": serde_json::to_value(&c.style).unwrap_or(Value::Null),
        "media": c.media,
    });
    if words {
        crate::caption_words::add_words_json(&mut v, c);
    }
    v
}

/// A track style in `captions.setStyle`'s own field names, so a reader can send values back unchanged.
pub fn style_json(y: &CaptionStyle) -> Value {
    json!({
        "font": y.font, "size": y.size, "color": hex(y.color),
        "background": y.background, "backgroundColor": hex(y.background_color),
        "align": format!("{:?}", y.align).to_lowercase(), "anchor": format!("{:?}", y.anchor).to_lowercase(),
        "margin": y.margin, "lineSpacing": y.line_spacing, "outline": y.outline, "outlineColor": hex(y.outline_color),
        "shadow": y.shadow, "shadowColor": hex(y.shadow_color), "uppercase": y.uppercase,
        "highlightColor": y.highlight.map(hex),
    })
}

fn track_json(s: &Session, t: &CaptionTrack, index: usize, words: bool) -> Value {
    let mut v = json!({
        "id": t.id.0,
        "label": format!("C{}", index + 1),
        "name": t.name,
        "format": t.format.label(),
        "language": t.language,
        "enabled": t.enabled,
        "locked": t.locked,
        "syncLock": t.sync_lock,
        "style": style_json(&t.style),
        "captions": t.captions.iter().map(|c| caption_json(s, c, words)).collect::<Vec<_>>(),
    });
    // the look recipe, when the track uses more than the `style` fields
    if let Some(look) = crate::caption_look::track_look_json(&t.style) {
        v["look"] = look;
    }
    v
}

/// `captions.list {compact: true}`: seconds, rounded to the millisecond; a style only when set.
fn track_compact(s: &Session, t: &CaptionTrack, index: usize) -> Value {
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    let set = |v: Value| v.as_object().is_some_and(|o| !o.is_empty()).then_some(v);
    let caps: Vec<Value> = t
        .captions
        .iter()
        .map(|c| {
            let mut row = vec![json!(c.id.0), json!(r(c.start.seconds())), json!(r((c.start + c.duration).seconds())), json!(c.text)];
            if let Some(st) = set(caption_json(s, c, false)["style"].take()) {
                row.push(st);
            }
            Value::Array(row)
        })
        .collect();
    let mut v = json!({"id": t.id.0, "label": format!("C{}", index + 1), "captions": caps});
    if let Some(st) = set(style_json(&t.style)) {
        v["style"] = st;
    }
    v
}

fn export(s: &mut Session, p: &Value) -> Result<Value> {
    let path = str_p(p, "path").ok_or_else(|| bad("captions.export", "need `path`"))?.to_string();
    let ext = std::path::Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or("");
    let txt = str_p(p, "format").map_or(ext.eq_ignore_ascii_case("txt"), |f| f.eq_ignore_ascii_case("txt"));
    let format = str_p(p, "format").and_then(Format::from_name).or_else(|| Format::from_name(ext)).unwrap_or(Format::Srt);
    let tid = track_param(s, p).ok_or_else(|| bad("captions.export", "no caption track"))?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let track = seq.caption_track(tid).ok_or_else(|| bad("captions.export", "no such caption track"))?;
    let doc: Document = assembly_captions::document_from_track(track, Tick::ZERO);
    let df = bool_p(p, "dropFrame").unwrap_or(true);
    // WebVTT / ASS word timing: on unless `wordTiming: false`; `"fill"` = ASS \kf
    let word_timing = match p.get("wordTiming") {
        Some(Value::Bool(false)) => WordTiming::Off,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("fill") => WordTiming::Fill,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("off") => WordTiming::Off,
        _ => WordTiming::Words,
    };
    let bytes = if txt {
        assembly_captions::write_plain_text(&doc).into_bytes()
    } else {
        let frame = Some((seq.settings.width, seq.settings.height));
        assembly_captions::write(&doc, format, WriteOptions { drop_frame: df, rate: Some(seq.settings.frame_rate), word_timing, frame })
    };
    let n = doc.cues.len();
    s.services.write_file(&path, &bytes).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"path": path, "format": if txt { "Plain Text" } else { format.name() }, "captions": n, "bytes": bytes.len()}))
}

fn delta_p(s: &Session, p: &Value) -> Option<Tick> {
    if let Some(d) = p.get("delta").and_then(Value::as_i64) {
        return Some(Tick(d));
    }
    p.get("deltaFrames").and_then(Value::as_i64).map(|f| s.sequence_rate().tick_of(f))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "captions.newTrack",
            "Add New Caption Track…",
            &["Sequence", "Captions"],
            Some("Cmd+Alt+A"),
            r#"{"format":"Subtitle|CEA-608|CEA-708|Teletext","name":str?,"language":str?}"#,
            has_seq,
            |s, p| {
                let format = str_p(p, "format").and_then(CaptionFormat::from_name).unwrap_or_default();
                let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| format.label().to_string());
                let lang = str_p(p, "language").unwrap_or("en").to_string();
                let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
                let id = s.edit("Add Caption Track", |pr, _| {
                    let id = TrackId(pr.alloc_id());
                    let mut t = CaptionTrack::new(id, name, format);
                    t.language = lang;
                    // open captions start finished (Clean Bold, or Vertical Bold on a 9:16 frame), not as a plain box
                    if format == CaptionFormat::Subtitle
                        && let Some(q) = pr.sequence(seq)
                    {
                        t.style = assembly_captions::presets::default_look(q.settings.width, q.settings.height);
                    }
                    if format == CaptionFormat::Cea608 {
                        t.style.background_color = [0, 0, 0, 255];
                    }
                    pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?.caption_tracks.insert(0, t);
                    Ok(id)
                })?;
                Ok(json!({"track": id.0}))
            },
        ),
        spec("captions.deleteTrack", "Delete Caption Track", &[], None, r#"{"track":id|"C1"}"#, has_caption_track, |s, p| {
            let tid = track_param(s, p).ok_or_else(|| bad("captions.deleteTrack", "no such caption track"))?;
            s.edit_sequence("Delete Caption Track", |q, _, st| {
                q.caption_tracks.retain(|t| t.id != tid);
                st.caption_selection.retain(|c| q.find_caption(*c).is_some());
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        spec(
            "captions.setTrack",
            "Caption Track Settings",
            &[],
            None,
            r#"{"track":id|"C1","name":str?,"format":str?,"language":str?,"enabled":bool?,"locked":bool?,"syncLock":bool?}"#,
            has_caption_track,
            |s, p| {
                let tid = track_param(s, p).ok_or_else(|| bad("captions.setTrack", "no such caption track"))?;
                let p = p.clone();
                s.edit("Caption Track Settings", |pr, st| {
                    let seq = st.active_sequence.ok_or(EngineError::NoSequence)?;
                    let t = pr.sequence_mut(seq).and_then(|q| q.caption_track_mut(tid)).ok_or(EngineError::NoSequence)?;
                    if let Some(n) = str_p(&p, "name") {
                        t.name = n.to_string();
                    }
                    if let Some(f) = str_p(&p, "format") {
                        t.format = CaptionFormat::from_name(f).ok_or_else(|| bad("captions.setTrack", "unknown format"))?;
                    }
                    if let Some(l) = str_p(&p, "language") {
                        t.language = l.to_string();
                    }
                    if let Some(b) = bool_p(&p, "enabled") {
                        t.enabled = b;
                    }
                    if let Some(b) = bool_p(&p, "locked") {
                        t.locked = b;
                    }
                    if let Some(b) = bool_p(&p, "syncLock") {
                        t.sync_lock = b;
                    }
                    Ok(())
                })?;
                Ok(Value::Null)
            },
        ),
        spec(
            "captions.setStyle",
            "Caption Track Style",
            &[],
            None,
            r##"{"track":id|"C1","font":str?,"size":f32?,"color":"#rrggbb[aa]"?,"background":bool?,"backgroundColor":"#rrggbbaa"?,"align":"left|center|right"?,"anchor":"top|middle|bottom"?,"margin":0..0.45 (fraction of frame height)?,"y":0..1 (centre height, share of the frame; null = anchor)?,"lineSpacing":f32?,"outline":f32?,"outlineColor":str?,"shadow":f32?,"shadowColor":str?,"uppercase":bool?,"highlightColor":"#rrggbb"|null (colour of the spoken word, drawn bold, and of <b> words)?,"reset":bool?}"##,
            has_caption_track,
            |s, p| {
                let tid = track_param(s, p).ok_or_else(|| bad("captions.setStyle", "no such caption track"))?;
                // a relative size ("+30%", "bigger") would be dropped: the command that takes one
                if p.get("size").is_some_and(Value::is_string) {
                    return Err(bad("captions.setStyle", "size is pixels here; a change like \"+30%\" is style.set target=captions size=\"+30%\""));
                }
                if s.active_sequence().and_then(|q| q.caption_track(tid)).is_some_and(|t| t.captions.iter().any(|c| !c.media.is_empty())) {
                    return Err(bad("captions.setStyle", "regenerate styled captions in Captions/Picture to change their look"));
                }
                // on a review timeline's copy of its shorts' captions: each short's track, the copy made again
                crate::caption_edits::edit_targets(s, tid, "Caption Style", |t, _| apply_style(&mut t.style, p).map(|()| 0usize).map_err(|e| e.to_string()))?;
                // a size or height change: where the captions sit now, one line (per short on a review timeline)
                if s.caption_lines && ["size", "y", "anchor", "margin"].iter().any(|k| p.get(*k).is_some()) {
                    return Ok(json!({"report": crate::caption_place::where_lines(s, true)?}));
                }
                Ok(Value::Null)
            },
        ),
        spec(
            "captions.add",
            "Add Caption at Playhead",
            &["Sequence", "Captions"],
            Some("Cmd+Alt+C"),
            r#"{"track":id|"C1"?,"trackName":str? (that track, made when missing),"text":str?,"time":ticks?,"seconds":f64?,"durationSeconds":f64=3,"trimNeighbors":bool? (a caption already covering the start is shortened to end there; default true with seconds/time, false at the playhead)}"#,
            has_seq,
            |s, p| {
                // a caption track is created when the sequence has none, or when `trackName` names none
                let named = str_p(p, "trackName").map(str::trim).filter(|n| !n.is_empty());
                let missing = |s: &Session| match named {
                    Some(n) => s.active_sequence().is_some_and(|q| !q.caption_tracks.iter().any(|t| t.name == n)),
                    None => s.active_sequence().is_some_and(|q| q.caption_tracks.is_empty()),
                };
                if missing(s) {
                    s.execute("captions.newTrack", named.map_or_else(|| json!({}), |n| json!({"name": n})))?;
                }
                let tid = match named {
                    Some(n) => s.active_sequence().and_then(|q| q.caption_tracks.iter().find(|t| t.name == n)).map(|t| t.id),
                    None => track_param(s, p),
                }
                .ok_or_else(|| bad("captions.add", "no such caption track"))?;
                let t = time_p(s, p, "").unwrap_or(s.playhead());
                let rate = s.sequence_rate();
                let dur = Tick::from_seconds_f64(f64_p(p, "durationSeconds").unwrap_or(edit::captions::DEFAULT_SECONDS as f64));
                let dur = rate.snap_nearest(dur).max(rate.frame_duration());
                let text = str_p(p, "text").unwrap_or("New caption").to_string();
                let t = rate.snap(t);
                // a scripted add (at given seconds) trims the caption it starts inside by default
                let trim = bool_p(p, "trimNeighbors").unwrap_or(p.get("seconds").is_some() || p.get("time").is_some());
                // only a caption covering the start blocks an add (a later one just shortens it)
                let hits: Vec<_> = s.active_sequence().map(|q| in_the_way(q, tid, None, t, t + Tick(1))).unwrap_or_default();
                if !hits.is_empty() && !trim {
                    return Err(overlap_error("captions.add", p, &hits));
                }
                let id = s.edit_sequence("Add Caption", |q, ctx, st| {
                    trim_neighbours("captions.add", q, &hits, t, t + dur, ctx)?;
                    let id = edit::captions::add_caption(q, tid, t, dur, &text, ctx)?;
                    st.caption_selection = vec![id];
                    st.selection.clear();
                    Ok(id)
                })?;
                Ok(json!({"caption": id.0}))
            },
        ),
        spec(
            "captions.insert",
            "Insert Caption Segment",
            &[],
            None,
            r#"{"caption":id?,"where":"before|after","text":str?,"durationSeconds":f64=3}"#,
            has_captions,
            insert_caption,
        ),
        spec("captions.split", "Split Caption", &[], None, r#"{"caption":id?,"time":ticks?}"#, has_captions, |s, p| {
            let t = time_p(s, p, "").unwrap_or(s.playhead());
            let explicit = u64_p(p, "caption").map(ClipId);
            let ids = s.edit_sequence("Split Caption", |q, ctx, st| {
                let ids = match explicit {
                    Some(c) => vec![edit::captions::split_caption(q, c, t, ctx)?],
                    None => edit::captions::split_captions_at(q, &[], t, ctx),
                };
                if ids.is_empty() {
                    return Err(edit::EditError::Nothing.into());
                }
                st.caption_selection = ids.clone();
                Ok(ids)
            })?;
            Ok(json!({"captions": ids.iter().map(|c| c.0).collect::<Vec<_>>()}))
        }),
        spec("captions.merge", "Merge Captions", &[], None, r#"{"captions":[id]?}"#, has_captions, |s, p| {
            let ids = caption_ids(s, p);
            let id = s.edit_sequence("Merge Captions", |q, _, st| {
                let id = edit::captions::merge_captions(q, &ids)?;
                st.caption_selection = vec![id];
                Ok(id)
            })?;
            Ok(json!({"caption": id.0}))
        }),
        spec("captions.setText", "Edit Caption Text", &[], None, r#"{"caption":id?,"text":str?,"speaker":str|null?}"#, has_captions, |s, p| {
            let id = one_caption(s, p, "captions.setText")?;
            let text = str_p(p, "text").map(str::to_string);
            let speaker: Option<Option<String>> = match p.get("speaker") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => Some(v.as_str().map(str::to_string)),
            };
            if text.is_none() && speaker.is_none() {
                return Err(bad("captions.setText", "need `text` or `speaker`"));
            }
            s.edit_sequence("Edit Caption", |q, _, _| {
                let old = q.caption_tracks.iter().find_map(|t| t.caption(id).map(|c| (t.id, c.text.clone())));
                edit::captions::set_caption(q, id, text.as_deref(), speaker.as_ref().map(|o| o.as_deref()))?;
                // the changed words (with a word of context), remembered like a `captions.replace`
                if let (Some((tid, old)), Some(new)) = (old, text.as_deref())
                    && let Some((a, b)) = changed_words(&old, new)
                    && let Some(t) = q.caption_tracks.iter_mut().find(|t| t.id == tid)
                {
                    record_correction(t, &a, &b);
                }
                Ok(())
            })?;
            Ok(Value::Null)
        }),
        spec(
            "captions.replace",
            "Replace Caption Text",
            &[],
            None,
            r#"{"find":str,"with":str,"caption":id? (Replace: this caption only; default every caption on the track = Replace All),"track":id|"C1"?}"#,
            has_captions,
            replace_captions,
        ),
        spec(
            "captions.setCaptionStyle",
            "Caption Style (Selected Captions)",
            &[],
            None,
            r##"{"caption":id?,"captions":[id]?,"font":str|null?,"size":f32|null?,"color":"#rrggbb[aa]"|null?,"align":"left|center|right"|null?,"anchor":"top|middle|bottom"|null?,"bold":bool?,"italic":bool?,"underline":bool?,"reset":bool? (null = follow the track style)}"##,
            has_captions,
            set_caption_style,
        ),
        spec(
            "captions.setTimes",
            "Set Caption In/Out",
            &[],
            None,
            r#"{"caption":id?,"startTime|startFrame|startSeconds|startTimecode":…,"endTime|endFrame|endSeconds|endTimecode":…,"trimNeighbors":bool? (captions in the way are shortened to the new edges)}"#,
            has_captions,
            |s, p| {
                let id = one_caption(s, p, "captions.setTimes")?;
                let cur = s
                    .active_sequence()
                    .and_then(|q| q.find_caption(id))
                    .map(|(_, c)| (c.start, c.end()))
                    .ok_or(EngineError::Edit(edit::EditError::NoItem(id)))?;
                let rate = s.sequence_rate();
                let start = time_p(s, p, "start").map(|t| rate.snap_nearest(t)).unwrap_or(cur.0);
                let end = time_p(s, p, "end").map(|t| rate.snap_nearest(t)).unwrap_or(cur.1);
                let hits: Vec<_> =
                    s.active_sequence().and_then(|q| q.find_caption(id).map(|(t, _)| in_the_way(q, t, Some(id), start, end))).unwrap_or_default();
                if !hits.is_empty() && !bool_p(p, "trimNeighbors").unwrap_or(false) {
                    return Err(overlap_error("captions.setTimes", p, &hits));
                }
                s.edit_sequence("Caption Timing", |q, ctx, _| {
                    trim_neighbours("captions.setTimes", q, &hits, start, end, ctx)?;
                    Ok(edit::captions::set_caption_times(q, id, start, end, ctx)?)
                })?;
                Ok(json!({"start": start.0, "end": end.0}))
            },
        ),
        spec("captions.trim", "Trim Caption", &[], None, r#"{"caption":id,"edge":"in|out","delta":ticks|"deltaFrames":i64}"#, has_captions, |s, p| {
            let id = one_caption(s, p, "captions.trim")?;
            let edge = if str_p(p, "edge") == Some("in") { Edge::In } else { Edge::Out };
            let d = delta_p(s, p).ok_or_else(|| bad("captions.trim", "need `delta` or `deltaFrames`"))?;
            let applied = s.edit_sequence("Trim Caption", |q, ctx, _| Ok(edit::captions::trim_caption(q, id, edge, d, ctx)?))?;
            Ok(json!({"applied": applied.0}))
        }),
        spec("captions.move", "Move Captions", &[], None, r#"{"captions":[id]?,"delta":ticks|"deltaFrames":i64}"#, has_captions, |s, p| {
            let ids = caption_ids(s, p);
            let d = delta_p(s, p).ok_or_else(|| bad("captions.move", "need `delta` or `deltaFrames`"))?;
            let applied = s.edit_sequence("Move Captions", |q, _, _| Ok(edit::captions::move_captions(q, &ids, d)?))?;
            Ok(json!({"applied": applied.0}))
        }),
        spec("captions.delete", "Delete Captions", &[], None, r#"{"captions":[id]?,"ripple":bool=false}"#, has_captions, |s, p| {
            let ids = caption_ids(s, p);
            delete(s, &ids, bool_p(p, "ripple").unwrap_or(false))
        }),
        spec("captions.select", "Select Captions", &[], None, r#"{"captions":[id],"add":bool?}"#, has_seq, |s, p| {
            let ids: Vec<ClipId> =
                p.get("captions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(ClipId).collect()).unwrap_or_default();
            let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
            let ids: Vec<ClipId> = ids.into_iter().filter(|c| seq.find_caption(*c).is_some()).collect();
            if bool_p(p, "add").unwrap_or(false) {
                for c in ids {
                    if !s.state.caption_selection.contains(&c) {
                        s.state.caption_selection.push(c);
                    }
                }
            } else {
                s.state.caption_selection = ids;
                s.state.selection.clear();
            }
            Ok(json!({"captions": s.state.caption_selection.iter().map(|c| c.0).collect::<Vec<_>>()}))
        }),
        spec("captions.goTo", "Go to Caption", &[], None, r#"{"caption":id}"#, has_captions, |s, p| {
            let id = one_caption(s, p, "captions.goTo")?;
            let start = s.active_sequence().and_then(|q| q.find_caption(id)).map(|(_, c)| c.start).ok_or(EngineError::Edit(edit::EditError::NoItem(id)))?;
            s.set_playhead(start);
            s.state.caption_selection = vec![id];
            s.state.selection.clear();
            Ok(json!({"time": start.0}))
        }),
        spec("captions.next", "Go to Next Caption Segment", &["Sequence", "Captions"], Some("Cmd+Alt+Down"), "{}", has_captions, |s, _| step(s, true)),
        spec("captions.previous", "Go to Previous Caption Segment", &["Sequence", "Captions"], Some("Cmd+Alt+Up"), "{}", has_captions, |s, _| step(s, false)),
        spec("captions.showAll", "Show All Caption Tracks", &["Sequence", "Captions"], None, "{}", has_caption_track, |s, _| show_all(s, true)),
        spec("captions.hideAll", "Hide All Caption Tracks", &["Sequence", "Captions"], None, "{}", has_caption_track, |s, _| show_all(s, false)),
        spec(
            "captions.import",
            "Import Captions…",
            &[],
            None,
            r#"{"path":str (.srt|.vtt|.scc|.mcc|.stl|.ttml|.dfxp|.ass|.ssa),"name":str?}"#,
            always,
            |s, p| {
                let path = str_p(p, "path").ok_or_else(|| bad("captions.import", "need `path`"))?.to_string();
                let bytes = s.services.read_file(&path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
                let ext = std::path::Path::new(&path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
                let format = assembly_captions::detect(&bytes, ext.as_deref()).ok_or_else(|| EngineError::Other(format!("{path}: not a caption file")))?;
                import(s, &path, &bytes, format, str_p(p, "name"))
            },
        ),
        spec(
            "captions.export",
            "Captions…",
            &["File", "Export"],
            None,
            r#"{"path":str,"format":"srt|vtt|scc|mcc|stl|ttml|dfxp|ass|txt"? (default: from the extension),"track":id|"C1"?,"dropFrame":bool=true,"wordTiming":true|false|"fill"=true (vtt/ass word timing)}"#,
            has_caption_track,
            export,
        ),
        CommandSpec {
            id: "captions.list",
            label: "List Captions",
            menu: &[],
            shortcut: None,
            params: r#"{"track":id|"C1"?,"words":bool? (each caption's words as [text,start,end(,1 = key)], seconds from the caption start),"compact":bool? (each track {id, label, style?, captions: [[id, start, end, text, style?]]} in seconds, no selection),"from":seconds?,"to":seconds?,"text":str? (only captions overlapping that span / containing that text, any case, line breaks read as spaces; implies compact, without the track look)}"#,
            enabled: always,
            run: |s, p| {
                let Some(seq) = s.active_sequence() else { return Ok(json!({"tracks": []})) };
                let only = p.get("track").and_then(|_| track_param(s, p));
                // text: any case, line breaks and runs of spaces read as one space
                let norm = |x: &str| x.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
                let (from, to, text) = (f64_p(p, "from"), f64_p(p, "to"), str_p(p, "text").map(norm));
                let filtered = from.is_some() || to.is_some() || text.is_some();
                if filtered || crate::commands::compact_p("captions.list", p)? {
                    let mut tracks: Vec<Value> =
                        seq.caption_tracks.iter().enumerate().filter(|(_, t)| only.is_none_or(|o| o == t.id)).map(|(i, t)| track_compact(s, t, i)).collect();
                    if filtered {
                        let (a, b) = (from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY));
                        let at = |r: &Value, k: usize| r.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                        for t in &mut tracks {
                            if let Some(Value::Array(rows)) = t.get_mut("captions") {
                                rows.retain(|r| {
                                    at(r, 2) > a
                                        && at(r, 1) < b
                                        && text.as_ref().is_none_or(|q| r.get(3).and_then(Value::as_str).is_some_and(|x| norm(x).contains(q.as_str())))
                                });
                            }
                            // a filtered read is about the captions: the track look stays out
                            if let Some(o) = t.as_object_mut() {
                                o.remove("style");
                            }
                        }
                    }
                    return Ok(json!({"tracks": tracks}));
                }
                let words = bool_p(p, "words").unwrap_or(false);
                let tracks: Vec<Value> =
                    seq.caption_tracks.iter().enumerate().filter(|(_, t)| only.is_none_or(|o| o == t.id)).map(|(i, t)| track_json(s, t, i, words)).collect();
                Ok(json!({"tracks": tracks, "selection": s.state.caption_selection.iter().map(|c| c.0).collect::<Vec<_>>()}))
            },
            journal: false,
        },
    ]
}

/// `captions.insert`: a new caption right before or after one (Text panel ▸ right-click ▸ Insert
/// Before / Insert After), filling the gap up to the default length; fails when there is no room.
/// The `captions.setStyle` fields applied to a style: the command itself, and the assistant's caption preview
/// (assistant_lookup.rs caption_style), which draws a style without changing the project.
pub fn apply_style(y: &mut CaptionStyle, p: &Value) -> Result<()> {
    if bool_p(p, "reset").unwrap_or(false) {
        *y = CaptionStyle::default();
    }
    if let Some(v) = str_p(p, "font") {
        y.font = v.to_string();
    }
    if let Some(v) = f64_p(p, "size") {
        y.size = (v as f32).clamp(4.0, 400.0);
    }
    if let Some(c) = p.get("color").and_then(parse_color) {
        y.color = c;
    }
    if let Some(b) = bool_p(p, "background") {
        y.background = b;
    }
    if let Some(c) = p.get("backgroundColor").and_then(parse_color) {
        y.background_color = c;
    }
    if let Some(c) = p.get("outlineColor").and_then(parse_color) {
        y.outline_color = c;
    }
    if let Some(v) = f64_p(p, "outline") {
        y.outline = (v as f32).clamp(0.0, 40.0);
    }
    if let Some(c) = p.get("shadowColor").and_then(parse_color) {
        y.shadow_color = c;
    }
    if let Some(v) = f64_p(p, "shadow") {
        y.shadow = (v as f32).clamp(0.0, 100.0);
    }
    if let Some(v) = f64_p(p, "margin") {
        y.margin = (v as f32).clamp(0.0, 0.45);
    }
    if let Some(v) = f64_p(p, "lineSpacing") {
        y.line_spacing = (v as f32).clamp(0.8, 4.0);
    }
    match str_p(p, "align") {
        Some("left") => y.align = CaptionAlign::Left,
        Some("right") => y.align = CaptionAlign::Right,
        Some("center") => y.align = CaptionAlign::Center,
        Some(o) => return Err(bad("captions.setStyle", format!("unknown align `{o}`"))),
        None => {}
    }
    match str_p(p, "anchor") {
        Some("top") => y.anchor = CaptionAnchor::Top,
        Some("middle") => y.anchor = CaptionAnchor::Middle,
        Some("bottom") => y.anchor = CaptionAnchor::Bottom,
        Some(o) => return Err(bad("captions.setStyle", format!("unknown anchor `{o}`"))),
        None => {}
    }
    // A picked anchor wins over a custom height (`y`), so Top / Middle / Bottom always moves the captions.
    if p.get("anchor").is_some() {
        y.y = None;
    }
    // A custom height (Chat's look card: the caption block's centre as a share of the frame height); null clears it.
    match p.get("y") {
        Some(Value::Null) => y.y = None,
        Some(v) => {
            y.y = Some(v.as_f64().filter(|v| v.is_finite()).ok_or_else(|| bad("captions.setStyle", "`y` must be a number 0..1"))?.clamp(0.02, 0.98) as f32)
        }
        None => {}
    }
    if let Some(b) = bool_p(p, "uppercase") {
        y.uppercase = b;
    }
    // the colour of `<b>` words (highlight captions); null or "none" draws them in the text colour
    match p.get("highlightColor") {
        Some(Value::Null) => y.highlight = None,
        Some(v) if v.as_str() == Some("none") => y.highlight = None,
        Some(v) => y.highlight = Some(parse_color(v).ok_or_else(|| bad("captions.setStyle", "`highlightColor` must be \"#rrggbb\", null or \"none\""))?),
        None => {}
    }
    Ok(())
}

fn insert_caption(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.insert";
    let id = one_caption(s, p, CMD)?;
    let after = match str_p(p, "where") {
        Some("after") => true,
        Some("before") | None => false,
        Some(o) => return Err(bad(CMD, format!("unknown where `{o}`"))),
    };
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (tid, c) = seq.find_caption(id).ok_or_else(|| bad(CMD, "no such caption"))?;
    let tr = seq.caption_track(tid).ok_or_else(|| bad(CMD, "no such caption track"))?;
    let rate = s.sequence_rate();
    let secs = f64_p(p, "durationSeconds").filter(|d| d.is_finite() && *d > 0.0).unwrap_or(edit::captions::DEFAULT_SECONDS as f64).min(3600.0);
    let len = rate.snap_nearest(Tick::from_seconds_f64(secs)).max(rate.frame_duration());
    let start = if after {
        c.end()
    } else {
        // back from this caption's start, stopping at the previous caption (or 0)
        let prev = tr.captions.iter().map(|x| x.end()).filter(|e| *e <= c.start).max().unwrap_or(Tick::ZERO);
        (c.start - len).max(prev)
    };
    let text = str_p(p, "text").unwrap_or("New caption").to_string();
    let new = s.edit_sequence("Insert Caption", |q, ctx, st| {
        let id = edit::captions::add_caption(q, tid, start, len, &text, ctx).map_err(|_| EngineError::Other("no room for a caption there".into()))?;
        st.caption_selection = vec![id];
        Ok(id)
    })?;
    Ok(json!({"caption": new.0}))
}

/// `captions.setCaptionStyle`: per-caption overrides of the track style, and whole-caption
/// bold / italic / underline as `<b>` / `<i>` / `<u>` markup (what SRT/VTT carry).
fn set_caption_style(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "captions.setCaptionStyle";
    let ids = caption_ids(s, p);
    if ids.is_empty() {
        return Err(bad(CMD, "no caption (pass `caption` or select one)"));
    }
    // a present key sets the field, null clears it (follow the track again)
    fn field<T>(p: &Value, k: &str, f: impl Fn(&Value) -> Option<T>) -> Result<Option<Option<T>>> {
        match p.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(v) => f(v).map(|x| Some(Some(x))).ok_or_else(|| bad(CMD, format!("bad `{k}`"))),
        }
    }
    let font = field(p, "font", |v| v.as_str().map(|f| f.trim().to_string()).filter(|f| !f.is_empty()))?;
    let size = field(p, "size", |v| v.as_f64().filter(|x| x.is_finite()).map(|x| (x as f32).clamp(4.0, 400.0)))?;
    let color = field(p, "color", parse_color)?;
    let align = field(p, "align", |v| match v.as_str()? {
        "left" => Some(CaptionAlign::Left),
        "center" => Some(CaptionAlign::Center),
        "right" => Some(CaptionAlign::Right),
        _ => None,
    })?;
    let anchor = field(p, "anchor", |v| match v.as_str()? {
        "top" => Some(CaptionAnchor::Top),
        "middle" => Some(CaptionAnchor::Middle),
        "bottom" => Some(CaptionAnchor::Bottom),
        _ => None,
    })?;
    let marks: Vec<(char, bool)> = [('b', "bold"), ('i', "italic"), ('u', "underline")].iter().filter_map(|(t, k)| bool_p(p, k).map(|on| (*t, on))).collect();
    let reset = bool_p(p, "reset").unwrap_or(false);
    s.edit_sequence("Caption Style", |q, _, _| {
        let mut n = 0;
        for c in q.caption_tracks.iter_mut().flat_map(|t| t.captions.iter_mut()).filter(|c| ids.contains(&c.id)) {
            if !c.media.is_empty() {
                return Err(EngineError::Other("regenerate styled captions in Captions/Picture to change their look".into()));
            }
            let y = &mut c.style;
            if reset {
                *y = Default::default();
            }
            if let Some(v) = &font {
                y.font = v.clone();
            }
            if let Some(v) = size {
                y.size = v;
            }
            if let Some(v) = color {
                y.color = v;
            }
            if let Some(v) = align {
                y.align = v;
            }
            if let Some(v) = anchor {
                y.anchor = v;
            }
            for (tag, on) in &marks {
                c.text = set_markup(&c.text, *tag, *on);
            }
            n += 1;
        }
        if n == 0 {
            return Err(EngineError::Other("no such caption".into()));
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// `text` with `<tag>…</tag>` around all of it (on) or every such tag removed (off).
fn set_markup(text: &str, tag: char, on: bool) -> String {
    let mut t = text.to_string();
    for k in [format!("<{tag}>"), format!("</{tag}>")] {
        t = t.replace(&k, "").replace(&k.to_uppercase(), "");
    }
    if on { format!("<{tag}>{t}</{tag}>") } else { t }
}

fn step(s: &mut Session, forward: bool) -> Result<Value> {
    let t = s.playhead();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut starts: Vec<(Tick, ClipId)> = seq.caption_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.captions.iter().map(|c| (c.start, c.id))).collect();
    starts.sort();
    let hit = if forward { starts.iter().find(|(st, _)| *st > t).copied() } else { starts.iter().rev().find(|(st, _)| *st < t).copied() };
    let (time, id) = hit.ok_or_else(|| EngineError::Other("no more captions".into()))?;
    s.set_playhead(time);
    s.state.caption_selection = vec![id];
    Ok(json!({"time": time.0, "caption": id.0}))
}

fn show_all(s: &mut Session, on: bool) -> Result<Value> {
    s.edit(if on { "Show All Caption Tracks" } else { "Hide All Caption Tracks" }, |p, st| {
        let seq = st.active_sequence.ok_or(EngineError::NoSequence)?;
        for t in &mut p.sequence_mut(seq).ok_or(EngineError::NoSequence)?.caption_tracks {
            t.enabled = on;
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

#[cfg(test)]
#[path = "captions_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "caption_formats_tests.rs"]
mod formats_tests;
