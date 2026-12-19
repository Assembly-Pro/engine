//! Text-based editing (the Text editing panel, ui-egui `text_editing.rs`): the commands that make the
//! sequence transcript behave like a document, on top of the `transcript.*` commands (transcript.rs).
//!
//! - `transcript.document`: the panel's whole document in one read: paragraphs of words, the deleted
//!   words at every edit point, filler words, long pauses, scenes (chapter markers) and the other sequence markers.
//! - **Deleted words** are not stored anywhere: they are read from the timeline. Where two clips of the
//!   same media meet on an audio track and the second starts later in the media than the first ends,
//!   the media words between them were cut out ([`deleted_cuts`]). Media is never touched, so every
//!   cut can be brought back with `transcript.restore` (all of it, or some of its words).
//! - `transcript.move` (drag a sentence, or Cut then Paste), `transcript.copy` / `transcript.cut` /
//!   `transcript.paste` (a clip of the words' material, every track, carried by the caller) and
//!   `transcript.correct` / `transcript.replace` / `transcript.setSpeaker` (the words' text and
//!   speaker only: timing and media stay).
//!
//! Every timeline change works on the tracks `transcript.extract` uses (targeted and sync-locked,
//! unlocked), so a cut and its restore, or a move, keep all tracks in sync. One command is one Undo.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use assembly_edit as edit;
use assembly_edit::transcript::{self as tx, SeqWord};
use assembly_project::{ClipId, ItemId, Sequence, Speaker, TrackId, TrackItem, Transcript, Word};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::transcript::sequence_words;
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal }
}

fn has_transcript(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if sequence_words(s).is_empty() { Err("the sequence has no transcript (import one with transcript.set first)".into()) } else { Ok(()) }
}

fn secs(t: Tick) -> f64 {
    (t.0 as f64 / TICKS_PER_SECOND as f64 * 1000.0).round() / 1000.0
}

fn ticks(t: f64) -> Tick {
    Tick(t.round() as i64)
}

// ---- deleted words: read from the timeline -----------------------------------------------------

/// Words cut out at one edit point: media words of `item` between two clips that meet at `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct DeletedCut {
    /// Sequence time of the edit point.
    pub at: Tick,
    pub item: ItemId,
    /// Audio track index (0 = A1) the cut was read on.
    pub track: usize,
    /// The media time cut out (the left clip's media end .. the right clip's media start).
    pub media: TimeRange,
    /// Timeline time the cut material would take back (media time / the clips' speed).
    pub duration: Tick,
    /// Indices into the media transcript of the words cut out.
    pub words: std::ops::Range<usize>,
}

/// How far a cut's media gap may be from the restored time and still count as that cut (10 ms).
const SAME_GAP: Tick = Tick(TICKS_PER_SECOND / 100);

/// The media end of a clip (its last media time + 1).
fn media_end(it: &TrackItem) -> Tick {
    it.source_in + ticks(it.duration.0 as f64 * it.speed)
}

fn plain(it: &TrackItem) -> bool {
    it.enabled && shape(it)
}

/// A clip whose media runs forward with time (enabled or not: a disabled clip keeps its place in a restore).
fn shape(it: &TrackItem) -> bool {
    !it.reverse && it.frame_hold.is_none() && it.speed > 0.0
}

/// Every edit point of the audio tracks where words of a transcribed clip were cut out, in time order.
/// A cut heard on two tracks (a stereo pair, a duplicated dialogue clip) is listed once.
pub fn deleted_cuts(seq: &Sequence, transcripts: &tx::Transcripts) -> Vec<DeletedCut> {
    let mut out: Vec<DeletedCut> = Vec::new();
    for (ti, track) in seq.audio_tracks.iter().enumerate() {
        if track.muted || !track.enabled {
            continue;
        }
        for pair in track.items.windows(2) {
            let (p, n) = (&pair[0], &pair[1]);
            if p.end() != n.start || p.item != n.item || !plain(p) || !plain(n) || (p.speed - n.speed).abs() > 1e-9 {
                continue;
            }
            let Some(tr) = transcripts.get(&p.item) else { continue };
            let (a, b) = (media_end(p), n.source_in);
            if b <= a {
                continue;
            }
            let media = TimeRange::from_bounds(a, b);
            // the words whose midpoint was cut out
            let r = tr.words_in(media);
            let inside: Vec<usize> = r.filter(|&i| media.contains(tr.words[i].start + (tr.words[i].end - tr.words[i].start).mul_ratio(1, 2))).collect();
            let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else { continue };
            if out.iter().any(|c| c.at == p.end() && c.item == p.item) {
                continue;
            }
            out.push(DeletedCut { at: p.end(), item: p.item, track: ti, media, duration: ticks((b - a).0 as f64 / p.speed), words: first..last + 1 });
        }
    }
    out.sort_by_key(|c| (c.at, c.track));
    out
}

fn deleted_cut_p(s: &Session, p: &Value, cmd: &str) -> Result<DeletedCut> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let cuts = deleted_cuts(seq, &s.project.transcripts);
    let at = p
        .get("at")
        .and_then(Value::as_i64)
        .map(Tick)
        .ok_or_else(|| bad(cmd, "`at` (the edit point's sequence ticks, from transcript.document) is required"))?;
    let item = u64_p(p, "item").map(ItemId);
    cuts.into_iter()
        .find(|c| c.at == at && item.is_none_or(|i| i == c.item))
        .ok_or_else(|| bad(cmd, "no deleted words at that edit point (read transcript.document again)"))
}

// ---- the document ------------------------------------------------------------------------------

/// The Text editing panel's document (`transcript.document`). Compact: every word is
/// `[text, start, end, speaker index, confidence]` (seconds); the panel addresses words by index as
/// every `transcript.*` command does.
pub fn document(s: &Session, p: &Value) -> Value {
    let Some(seq) = s.active_sequence() else { return json!({"sequence": null, "words": [], "speakers": []}) };
    let words = sequence_words(s);
    let mut speakers: Vec<String> = Vec::new();
    let mut sp = |w: &SeqWord| -> Value {
        match &w.speaker {
            Some(n) => match speakers.iter().position(|x| x == n) {
                Some(i) => json!(i),
                None => {
                    speakers.push(n.clone());
                    json!(speakers.len() - 1)
                }
            },
            None => Value::Null,
        }
    };
    let list: Vec<Value> = words.iter().map(|w| json!([w.text, secs(w.start), secs(w.end), sp(w), (w.confidence * 100.0).round() / 100.0])).collect();
    let gap = Tick::from_seconds_f64(f64_p(p, "paragraphGapSeconds").unwrap_or(1.5));
    let paragraphs: Vec<Value> = tx::paragraphs(&words, gap).into_iter().map(|r| json!([r.start, r.end - 1])).collect();
    // deleted words, placed before the first word at or after their edit point
    let cuts: Vec<Value> = deleted_cuts(seq, &s.project.transcripts)
        .iter()
        .filter_map(|c| {
            let tr = s.project.transcripts.get(&c.item)?;
            let text: Vec<&str> = tr.words[c.words.clone()].iter().map(|w| w.text.as_str()).collect();
            let before = words.partition_point(|w| w.start < c.at);
            Some(json!({"at": c.at.0, "item": c.item.0, "before": before, "seconds": secs(c.duration), "words": text, "first": c.words.start, "speaker": tr.words.get(c.words.start).and_then(|w| tr.speaker_name(w))}))
        })
        .collect();
    let fillers: Vec<String> = tx::DEFAULT_FILLERS.iter().map(|f| f.to_string()).collect();
    let filler_hits: Vec<Value> = tx::find_fillers(&words, &fillers).into_iter().map(|r| json!([r.start, r.end - 1])).collect();
    let min_pause = Tick::from_seconds_f64(f64_p(p, "pauseSeconds").unwrap_or(1.0));
    let pauses: Vec<Value> = words
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[1].start - w[0].end >= min_pause)
        .map(|(i, w)| json!({"after": i, "seconds": secs(w[1].start - w[0].end)}))
        .collect();
    let scenes: Vec<Value> = seq
        .markers
        .iter()
        .map(|m| {
            let chapter = m.kind == assembly_project::MarkerKind::Chapter;
            json!({"marker": m.id.0, "name": m.name, "chapter": chapter, "before": words.partition_point(|w| w.start < m.start), "seconds": secs(m.start)})
        })
        .collect();
    json!({
        "sequence": s.state.active_sequence.map(|q| q.0),
        "name": s.project.item(s.state.active_sequence.unwrap_or_default()).map(|i| i.name.clone()),
        "duration": secs(seq.duration()),
        "words": list,
        "speakers": speakers,
        "paragraphs": paragraphs,
        "deleted": cuts,
        "fillers": filler_hits,
        "pauses": pauses,
        "scenes": scenes,
    })
}

// ---- timeline helpers ----------------------------------------------------------------------------

/// The tracks a text edit changes: the ones `transcript.extract` does (targeted or sync-locked, unlocked).
fn text_tracks(seq: &Sequence, targeted: &[TrackId]) -> Vec<TrackId> {
    seq.all_tracks().filter(|t| !t.locked && (targeted.contains(&t.id) || t.sync_lock)).map(|t| t.id).collect()
}

/// Open `dur` at `at` on `tracks` and sync-locked caption tracks; on a track where the edit point at `at` joins two
/// clips of one media whose media gap is exactly `dur` (a cut made there), the left clip grows back into the gap and
/// the two are joined again. Returns the original-to-fragment lineage of clips split to open the gap.
fn reopen(seq: &mut Sequence, tracks: &[TrackId], at: Tick, dur: Tick, ctx: &mut edit::EditCtx) -> Vec<(ClipId, ClipId)> {
    let mut links = HashMap::new();
    let mut lineage = Vec::new();
    let mut rejoin = Vec::new();
    for t in seq.all_tracks_mut().filter(|t| tracks.contains(&t.id)) {
        let left = t.items.iter().position(|i| i.end() == at);
        let right = t.items.iter().position(|i| i.start == at);
        let pair = left.zip(right).filter(|&(l, r)| {
            let (p, n) = (&t.items[l], &t.items[r]);
            p.item == n.item && shape(p) && shape(n) && (p.speed - n.speed).abs() < 1e-9 && {
                let gap = n.source_in - media_end(p);
                let want = ticks(dur.0 as f64 * p.speed);
                // cuts made from seconds (workflows) land a hair off the frame-exact gap
                (gap - want).0.abs() <= SAME_GAP.0
            }
        });
        match pair {
            Some((l, r)) => {
                edit::shift_track_from(t, at, dur);
                let n_id = t.items.iter().find(|i| i.start == at + dur).map(|i| i.id);
                if let Some(p) = t.items.get_mut(l) {
                    p.duration += dur;
                }
                let _ = r;
                rejoin.extend(n_id);
            }
            None => {
                // A clip running through the edit point was not cut there (a background, a graphic, a music bed):
                // it grows by the reopened time and keeps playing through it, when its media allows.
                if let Some(k) = t.items.iter().position(|i| i.start < at && at < i.end())
                    && (ctx.media_duration)(t.items[k].item).is_none_or(|m| media_end(&t.items[k]) + ticks(dur.0 as f64 * t.items[k].speed.abs()) <= m)
                {
                    edit::shift_track_from(t, at, dur);
                    if let Some(c) = t.items.get_mut(k) {
                        c.duration += dur;
                    }
                    continue;
                }
                let parent = t.items.iter().find(|i| i.start < at && at < i.end()).map(|i| i.id);
                if let Some(child) = edit::split_track_at(t, at, ctx, &mut links)
                    && let Some(parent) = parent
                {
                    lineage.push((parent, child));
                }
                edit::shift_track_from(t, at, dur);
                // Two different clips met at the edit point (a camera change): the reopened time goes to the left
                // clip when its media runs on, else to the right one when its media starts earlier; else a gap.
                let need = |it: &TrackItem| ticks(dur.0 as f64 * it.speed);
                let grow_left = left.filter(|&l| {
                    let p = &t.items[l];
                    shape(p) && (ctx.media_duration)(p.item).is_none_or(|m| media_end(p) + need(p) <= m)
                });
                if let Some(l) = grow_left {
                    if let Some(p) = t.items.get_mut(l) {
                        p.duration += dur;
                    }
                } else if let Some(n) = right.and_then(|_| t.items.iter_mut().find(|i| i.start == at + dur)) {
                    let back = need(n);
                    if shape(n) && n.source_in - back >= (ctx.media_start)(n.item) {
                        n.start = at;
                        n.duration += dur;
                        n.source_in -= back;
                    }
                }
            }
        }
    }
    for ct in seq.caption_tracks.iter_mut().filter(|c| !c.locked && c.sync_lock) {
        edit::captions::insert_gap(ct, at, dur, ctx);
    }
    // the left clip now runs up to the right one's first frame: one clip again, as before the cut
    if !rejoin.is_empty() {
        edit::through::join_through_edits(seq, &rejoin);
    }
    seq.inherit_stack_fragments(&lineage);
    lineage
}

/// The material of `range` on `tracks`: (track, copy of the clip trimmed to the range, start relative to it).
fn slice(seq: &Sequence, tracks: &[TrackId], range: TimeRange) -> Vec<(TrackId, TrackItem)> {
    let mut out = Vec::new();
    for t in seq.all_tracks().filter(|t| tracks.contains(&t.id)) {
        for it in &t.items {
            if let Some(mut c) = edit::through::clip_item_to(it, range) {
                c.start -= range.start;
                out.push((t.id, c));
            }
        }
    }
    out
}

/// Insert a slice (from [`slice`]) at `at`: `dur` opens on `tracks` (and sync-locked caption tracks), the pieces
/// land as new clips (new ids; pieces linked to each other stay linked, to each other only).
fn place_slice(
    seq: &mut Sequence,
    tracks: &[TrackId],
    pieces: Vec<(TrackId, TrackItem)>,
    at: Tick,
    dur: Tick,
    ctx: &mut edit::EditCtx,
) -> Vec<(ClipId, ClipId)> {
    let mut links = HashMap::new();
    let mut lineage = Vec::new();
    for t in seq.all_tracks_mut().filter(|t| tracks.contains(&t.id)) {
        let parent = t.items.iter().find(|i| i.start < at && at < i.end()).map(|i| i.id);
        if let Some(child) = edit::split_track_at(t, at, ctx, &mut links)
            && let Some(parent) = parent
        {
            lineage.push((parent, child));
        }
        edit::shift_track_from(t, at, dur);
    }
    for ct in seq.caption_tracks.iter_mut().filter(|c| !c.locked && c.sync_lock) {
        edit::captions::insert_gap(ct, at, dur, ctx);
    }
    let mut new_links: HashMap<u64, u64> = HashMap::new();
    for (tid, mut it) in pieces {
        let Some(t) = seq.track_mut(tid) else { continue };
        it.id = ClipId(ctx.alloc());
        it.start += at;
        if let Some(l) = it.link {
            it.link = Some(*new_links.entry(l).or_insert_with(|| ctx.alloc()));
        }
        t.items.push(it);
        t.sort();
    }
    seq.inherit_stack_fragments(&lineage);
    lineage
}

/// Remove `range` on `tracks` and close it (the `transcript.extract` edit).
fn cut_out(seq: &mut Sequence, tracks: &[TrackId], range: TimeRange, ctx: &mut edit::EditCtx) -> Vec<(ClipId, ClipId)> {
    // edit::extract also closes sync-locked tracks; `tracks` holds those already.
    edit::extract_with_lineage(seq, tracks, range, ctx).1
}

/// Run a sequence edit and keep the podcast panel's picture receipts on the fragments it makes (as transcript.extract).
fn timeline_edit(
    s: &mut Session,
    label: &str,
    copies: bool,
    f: impl FnOnce(&mut Sequence, &mut edit::EditCtx) -> Result<(Value, Vec<(ClipId, ClipId)>)>,
) -> Result<Value> {
    crate::podcast_sources::atomic(s, label, |work| {
        let seq = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let run = |q: &mut Sequence, ctx: &mut edit::EditCtx, _: &mut crate::EditorState| f(q, ctx);
        let (value, lineage) = if copies { work.edit_sequence_copies(label, run)? } else { work.edit_sequence(label, run)? };
        crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
        Ok(value)
    })
}

fn range_of(words: &[SeqWord], p: &Value, cmd: &str, rate: FrameRate) -> Result<TimeRange> {
    let from = u64_p(p, "from").ok_or_else(|| bad(cmd, "`from` (word index) is required"))? as usize;
    let to = u64_p(p, "to").map(|n| n as usize).unwrap_or(from);
    tx::word_range(words, from, to, rate).ok_or_else(|| bad(cmd, format!("word index out of range (the transcript has {} words)", words.len())))
}

/// Sequence time of the point before word `before` (`before` = the word count: after the last word).
fn point_before(words: &[SeqWord], p: &Value, cmd: &str, rate: FrameRate) -> Result<Tick> {
    let before = u64_p(p, "before").ok_or_else(|| bad(cmd, "`before` (the word index to put the text before; the word count = the end) is required"))? as usize;
    if before == words.len() && before > 0 {
        return tx::word_range(words, before - 1, before - 1, rate).map(|r| r.end()).ok_or_else(|| bad(cmd, "no words"));
    }
    tx::word_range(words, before, before, rate)
        .map(|r| r.start)
        .ok_or_else(|| bad(cmd, format!("word index out of range (the transcript has {} words)", words.len())))
}

// ---- commands --------------------------------------------------------------------------------------

fn document_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    Ok(document(s, p))
}

/// `transcript.restore {at, item?, from?, to?}`: bring deleted words back at their edit point: all of them, or the
/// media words `from..=to` of that cut (indices from transcript.document's `first` on).
fn restore(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.restore";
    let cut = deleted_cut_p(s, p, CMD)?;
    let rate = s.sequence_rate();
    let speed = {
        let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
        seq.audio_tracks.get(cut.track).and_then(|t| t.items.iter().find(|i| i.end() == cut.at)).map_or(1.0, |i| i.speed)
    };
    // the part to keep back, in the reopened gap's timeline time
    let keep = match (u64_p(p, "from"), u64_p(p, "to")) {
        (None, None) => None,
        (a, b) => {
            let a = a.or(b).unwrap_or_default() as usize;
            let b = b.map_or(a, |b| b as usize);
            let (a, b) = (a.min(b), a.max(b));
            if a < cut.words.start || b >= cut.words.end {
                return Err(bad(CMD, format!("`from`/`to` must be media word indices of that cut ({}..={})", cut.words.start, cut.words.end - 1)));
            }
            let tr = s.project.transcripts.get(&cut.item).ok_or_else(|| bad(CMD, "no transcript"))?;
            let off = |m: Tick| cut.at + ticks((m - cut.media.start).0 as f64 / speed);
            let (ws, we) = (off(tr.words[a].start.max(cut.media.start)), off(tr.words[b].end.min(cut.media.end())));
            let start = rate.snap(ws).max(cut.at);
            let mut end = rate.snap(we);
            if end < we {
                end += rate.frame_duration();
            }
            Some(TimeRange::from_bounds(start, end.min(cut.at + cut.duration)))
        }
    };
    let tg = s.targeting().targeted;
    let dur = cut.duration;
    let at = cut.at;
    let v = timeline_edit(s, "Restore Deleted Words", false, |q, ctx| {
        let tracks = text_tracks(q, &tg);
        let mut lineage = reopen(q, &tracks, at, dur, ctx);
        if let Some(k) = keep {
            // cut the rest out again, right side first
            let tail = TimeRange::from_bounds(k.end(), at + dur);
            if tail.duration > Tick::ZERO {
                lineage.extend(cut_out(q, &tracks, tail, ctx));
            }
            let head = TimeRange::from_bounds(at, k.start);
            if head.duration > Tick::ZERO {
                lineage.extend(cut_out(q, &tracks, head, ctx));
            }
        }
        let back = keep.map_or(dur, |k| k.duration);
        Ok((json!({"at": at.0, "seconds": secs(back)}), lineage))
    })?;
    Ok(v)
}

/// `transcript.move {from, to, before}`: move the words' material (every text track) to before word `before`.
fn move_text(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.move";
    let words = sequence_words(s);
    let rate = s.sequence_rate();
    let r = range_of(&words, p, CMD, rate)?;
    let at = point_before(&words, p, CMD, rate)?;
    if at > r.start && at < r.end() {
        return Err(bad(CMD, "the text can't move inside itself"));
    }
    if at == r.start || at == r.end() {
        return Ok(json!({"moved": false}));
    }
    let tg = s.targeting().targeted;
    let dest = if at > r.start { at - r.duration } else { at };
    let v = timeline_edit(s, "Move Text", false, |q, ctx| {
        let tracks = text_tracks(q, &tg);
        let pieces = slice(q, &tracks, r);
        let mut lineage = cut_out(q, &tracks, r, ctx);
        lineage.extend(place_slice(q, &tracks, pieces, dest, r.duration, ctx));
        Ok((json!({"moved": true, "start": dest.0, "end": (dest + r.duration).0}), lineage))
    })?;
    s.set_playhead(dest);
    Ok(v)
}

/// The clip of words `from..=to`: their material on every text track, to give back to `transcript.paste`.
fn clip_json(s: &Session, words: &[SeqWord], p: &Value, cmd: &str) -> Result<(Value, TimeRange)> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let r = range_of(words, p, cmd, s.sequence_rate())?;
    let tracks = text_tracks(seq, &s.targeting().targeted);
    let pieces: Vec<Value> = slice(seq, &tracks, r)
        .into_iter()
        .filter_map(|(tid, it)| {
            let (video, index) = match seq.video_tracks.iter().position(|t| t.id == tid) {
                Some(i) => (true, i),
                None => (false, seq.audio_tracks.iter().position(|t| t.id == tid)?),
            };
            Some(json!({"video": video, "track": index, "clip": serde_json::to_value(&it).ok()?}))
        })
        .collect();
    let a = u64_p(p, "from").unwrap_or_default() as usize;
    let b = u64_p(p, "to").map_or(a, |b| b as usize);
    let text: Vec<&str> = words.get(a.min(b)..=a.max(b).min(words.len().saturating_sub(1))).unwrap_or_default().iter().map(|w| w.text.as_str()).collect();
    Ok((json!({"duration": r.duration.0, "text": text.join(" "), "pieces": pieces}), r))
}

/// `transcript.copy {from, to}`: the words' clip (`{duration, text, pieces}`), for `transcript.paste`.
fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    Ok(json!({"clip": clip_json(s, &words, p, "transcript.copy")?.0}))
}

/// `transcript.cut {from, to}`: copy, then cut the words out (one Undo).
fn cut(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let (clip, r) = clip_json(s, &words, p, "transcript.cut")?;
    let tg = s.targeting().targeted;
    timeline_edit(s, "Cut Text", false, |q, ctx| {
        let tracks = text_tracks(q, &tg);
        Ok((Value::Null, cut_out(q, &tracks, r, ctx)))
    })?;
    s.set_playhead(r.start);
    Ok(json!({"clip": clip}))
}

/// `transcript.paste {before, clip}`: insert a clip from transcript.copy / transcript.cut before word `before`.
fn paste(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.paste";
    let words = sequence_words(s);
    let rate = s.sequence_rate();
    let at = point_before(&words, p, CMD, rate)?;
    let clip = p.get("clip").ok_or_else(|| bad(CMD, "`clip` (from transcript.copy or transcript.cut) is required"))?;
    let dur = clip.get("duration").and_then(Value::as_i64).map(Tick).filter(|d| *d > Tick::ZERO).ok_or_else(|| bad(CMD, "the clip has no duration"))?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut pieces = Vec::new();
    for piece in clip.get("pieces").and_then(Value::as_array).into_iter().flatten() {
        let index = u64_p(piece, "track").unwrap_or_default() as usize;
        let video = bool_p(piece, "video").unwrap_or(false);
        let track = if video { seq.video_tracks.get(index) } else { seq.audio_tracks.get(index) };
        let track = track.ok_or_else(|| bad(CMD, format!("this sequence has no {}{} track for the clip", if video { "V" } else { "A" }, index + 1)))?;
        let it: TrackItem = serde_json::from_value(piece.get("clip").cloned().unwrap_or_default()).map_err(|e| bad(CMD, e.to_string()))?;
        if s.project.item(it.item).is_none() {
            return Err(bad(CMD, "the clip's media is not in this project"));
        }
        if it.start < Tick::ZERO || it.end() > dur {
            return Err(bad(CMD, "the clip's pieces don't fit its duration"));
        }
        pieces.push((track.id, it));
    }
    let tg = s.targeting().targeted;
    let v = timeline_edit(s, "Paste Text", true, |q, ctx| {
        let mut tracks = text_tracks(q, &tg);
        // a piece's own track takes it even when that track is not targeted
        for (tid, _) in &pieces {
            if !tracks.contains(tid) && q.track(*tid).is_some_and(|t| !t.locked) {
                tracks.push(*tid);
            }
        }
        let lineage = place_slice(q, &tracks, pieces, at, dur, ctx);
        Ok((json!({"start": at.0, "end": (at + dur).0}), lineage))
    })?;
    s.set_playhead(at);
    Ok(v)
}

/// The media words behind sequence words `a..=b`: one media item, consecutive in its transcript.
fn media_run(words: &[SeqWord], a: usize, b: usize) -> Option<(ItemId, std::ops::Range<usize>)> {
    let first = words.get(a)?;
    let run = words.get(a..=b)?;
    let ok = run.iter().enumerate().all(|(k, w)| w.item == first.item && w.index == first.index + k);
    ok.then(|| (first.item, first.index..first.index + run.len()))
}

/// Replace media words `range` of `t` with the words of `text` (same count: text only; else spread over the old
/// words' time by length). Speaker: the first old word's.
fn retext(t: &mut Transcript, range: std::ops::Range<usize>, text: &str) {
    let new: Vec<&str> = text.split_whitespace().collect();
    if new.len() == range.len() {
        for (w, n) in t.words[range].iter_mut().zip(new) {
            if w.text != n {
                w.text = n.to_string();
                w.confidence = 1.0;
            }
        }
        return;
    }
    let (start, end) = (t.words[range.start].start, t.words[range.end - 1].end);
    let speaker = t.words[range.start].speaker;
    let weight: Vec<f64> = new.iter().map(|w| w.chars().count().max(1) as f64).collect();
    let total: f64 = weight.iter().sum();
    let span = (end - start).0 as f64;
    let mut at = 0.0;
    let mut out = Vec::with_capacity(new.len());
    for (w, k) in new.iter().zip(&weight) {
        let a = start + ticks(span * at / total);
        at += k;
        let b = start + ticks(span * at / total);
        let mut word = Word::new(*w, a, b.max(a));
        word.speaker = speaker;
        out.push(word);
    }
    t.words.splice(range, out);
}

/// `transcript.correct {from, to, text}`: retype words (the transcript only; the media and its timing stay).
fn correct(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.correct";
    let words = sequence_words(s);
    let a = u64_p(p, "from").ok_or_else(|| bad(CMD, "`from` (word index) is required"))? as usize;
    let b = u64_p(p, "to").map_or(a, |b| b as usize);
    let (a, b) = (a.min(b), a.max(b));
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "`text` is required (to remove words, cut them)"))?.to_string();
    let (item, range) = media_run(&words, a, b).ok_or_else(|| bad(CMD, "these words don't come from one stretch of one recording: correct them in parts"))?;
    s.edit("Correct Transcript", move |pr, _| {
        let t = pr.transcripts.get_mut(&item).ok_or_else(|| bad(CMD, "no transcript for that clip"))?;
        let t = Arc::make_mut(t);
        retext(t, range, &text);
        t.check().map_err(|e| bad(CMD, e))?;
        Ok(())
    })?;
    Ok(json!({"from": a, "to": b}))
}

/// `transcript.hide {from, to}`: Remove from transcript: the words leave the transcript (and the page, captions made
/// later, exports of the text); their media stays on the timeline and keeps playing.
fn hide(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.hide";
    let words = sequence_words(s);
    let a = u64_p(p, "from").ok_or_else(|| bad(CMD, "`from` (word index) is required"))? as usize;
    let b = u64_p(p, "to").map_or(a, |b| b as usize);
    let (a, b) = (a.min(b), a.max(b));
    let (item, range) = media_run(&words, a, b).ok_or_else(|| bad(CMD, "these words don't come from one stretch of one recording: remove them in parts"))?;
    let n = range.len();
    s.edit("Remove from Transcript", move |pr, _| {
        let t = Arc::make_mut(pr.transcripts.get_mut(&item).ok_or_else(|| bad(CMD, "no transcript for that clip"))?);
        t.words.drain(range);
        Ok(())
    })?;
    Ok(json!({"removed": n}))
}

/// `transcript.replace {find, with}`: Find and Replace in the transcript text (every match; the media stays).
fn replace(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.replace";
    let find = str_p(p, "find").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "`find` is required"))?.to_string();
    let with = str_p(p, "with").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "`with` is required"))?.to_string();
    let words = sequence_words(s);
    let q: Vec<String> = find.split_whitespace().map(assembly_project::transcript::normalize_word).filter(|w| !w.is_empty()).collect();
    // whole-word matches only (search treats the last word as a prefix)
    let hits: Vec<std::ops::Range<usize>> =
        tx::search(&words, &find).into_iter().filter(|h| q.last().is_some_and(|l| words[h.end - 1].normalized() == *l)).collect();
    let mut runs: Vec<(ItemId, std::ops::Range<usize>)> = hits.iter().filter_map(|h| media_run(&words, h.start, h.end - 1)).collect();
    // one media word replaced once (a word heard through two clips is one word)
    runs.sort_by_key(|(i, r)| (*i, std::cmp::Reverse(r.start)));
    runs.dedup();
    let skipped = hits.len() - runs.len().min(hits.len());
    if runs.is_empty() {
        return Ok(json!({"replaced": 0, "skipped": skipped}));
    }
    let n = runs.len();
    s.edit("Replace in Transcript", move |pr, _| {
        // right to left in each transcript, so earlier indices hold
        for (item, range) in runs {
            let t = pr.transcripts.get_mut(&item).ok_or_else(|| bad(CMD, "no transcript"))?;
            retext(Arc::make_mut(t), range, &with);
        }
        for t in pr.transcripts.values() {
            t.check().map_err(|e| bad(CMD, e))?;
        }
        Ok(())
    })?;
    Ok(json!({"replaced": n, "skipped": skipped}))
}

/// `transcript.setSpeaker {from, to, name}`: say who speaks words `from..=to` (a new name is added to their
/// transcripts' speakers).
fn set_speaker(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.setSpeaker";
    let words = sequence_words(s);
    let a = u64_p(p, "from").ok_or_else(|| bad(CMD, "`from` (word index) is required"))? as usize;
    let b = u64_p(p, "to").map_or(a, |b| b as usize);
    let (a, b) = (a.min(b), a.max(b));
    let name = str_p(p, "name").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "`name` is required"))?.to_string();
    let run = words.get(a..=b).ok_or_else(|| bad(CMD, format!("word index out of range (the transcript has {} words)", words.len())))?;
    let targets: Vec<(ItemId, usize)> = run.iter().map(|w| (w.item, w.index)).collect();
    let n = targets.len();
    s.edit("Set Speaker", move |pr, _| {
        for (item, index) in targets {
            let t = Arc::make_mut(pr.transcripts.get_mut(&item).ok_or_else(|| bad(CMD, "no transcript"))?);
            let k = match t.speakers.iter().position(|sp| sp.name == name) {
                Some(k) => k,
                None => {
                    t.speakers.push(Speaker { name: name.clone() });
                    t.speakers.len() - 1
                }
            };
            if let Some(w) = t.words.get_mut(index) {
                w.speaker = Some(k as u32);
            }
        }
        Ok(())
    })?;
    Ok(json!({"words": n, "name": p["name"]}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "transcript.document",
            "Read Text Editing Document",
            r#"{"paragraphGapSeconds":f?,"pauseSeconds":f?}"#,
            crate::commands::always,
            document_cmd,
            false,
        ),
        spec(
            "transcript.restore",
            "Restore Deleted Words",
            r#"{"at":ticks (a deleted cut's edit point),"item":id?,"from":mediaWord?,"to":mediaWord?}"#,
            has_seq,
            restore,
            true,
        ),
        spec("transcript.move", "Move Text", r#"{"from":word,"to":word?,"before":word (the word count = the end)}"#, has_transcript, move_text, true),
        spec("transcript.copy", "Copy Text", r#"{"from":word,"to":word?}"#, has_transcript, copy, false),
        spec("transcript.cut", "Cut Text", r#"{"from":word,"to":word?}"#, has_transcript, cut, true),
        spec("transcript.paste", "Paste Text", r#"{"before":word,"clip":{from transcript.copy or transcript.cut}}"#, has_transcript, paste, true),
        spec("transcript.correct", "Correct Transcript Text", r#"{"from":word,"to":word?,"text":str}"#, has_transcript, correct, true),
        spec("transcript.hide", "Remove from Transcript", r#"{"from":word,"to":word?}"#, has_transcript, hide, true),
        spec("transcript.replace", "Replace in Transcript", r#"{"find":str,"with":str}"#, has_transcript, replace, true),
        spec("transcript.setSpeaker", "Set Speaker", r#"{"from":word,"to":word?,"name":str}"#, has_transcript, set_speaker, true),
    ]
}
