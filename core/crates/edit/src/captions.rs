//! Caption edits.
//!
//! Captions live on caption tracks ([`CaptionTrack`]); like track items they never overlap. Every
//! function validates first and returns an error leaving the sequence untouched, or applies the
//! whole edit. Locked caption tracks refuse edits. Sync-locked caption tracks follow insert and
//! extract edits on the media tracks (see [`crate::insert`] / [`crate::extract`]).

use assembly_project::{Caption, CaptionTrack, ClipId, Sequence, TrackId};
use assembly_time::{Tick, TimeRange};

use crate::{Edge, EditCtx, EditError, Result};

/// Default duration of a new caption (the reference editor uses about three seconds).
pub const DEFAULT_SECONDS: i64 = 3;

fn track_mut(seq: &mut Sequence, id: TrackId) -> Result<&mut CaptionTrack> {
    let t = seq.caption_track_mut(id).ok_or(EditError::NoTrack(id))?;
    if t.locked {
        return Err(EditError::Locked);
    }
    Ok(t)
}

fn owner(seq: &Sequence, id: ClipId) -> Result<TrackId> {
    seq.find_caption(id).map(|(t, _)| t).ok_or(EditError::NoItem(id))
}

/// Previous end / next start around caption `id` on its track.
fn neighbours(t: &CaptionTrack, id: ClipId) -> (Tick, Tick) {
    let i = t.captions.iter().position(|c| c.id == id).unwrap_or(0);
    let prev = if i > 0 { t.captions[i - 1].end() } else { Tick::ZERO };
    let next = t.captions.get(i + 1).map(|c| c.start).unwrap_or(Tick::MAX);
    (prev, next)
}

/// Add a caption at `start`. The duration is cut short at the next caption; fails if a caption
/// already covers `start` or less than one frame would remain.
pub fn add_caption(seq: &mut Sequence, track: TrackId, start: Tick, duration: Tick, text: &str, ctx: &mut EditCtx) -> Result<ClipId> {
    let start = start.max(Tick::ZERO);
    let t = track_mut(seq, track)?;
    if t.caption_at(start).is_some() {
        return Err(EditError::Other("a caption already covers this time".into()));
    }
    let next = t.captions.iter().map(|c| c.start).filter(|s| *s > start).min().unwrap_or(Tick::MAX);
    let dur = duration.min(next - start);
    if dur < ctx.min_duration {
        return Err(EditError::TooShort);
    }
    let id = ClipId(ctx.alloc());
    t.captions.push(Caption {
        id,
        start,
        duration: dur,
        text: text.to_string(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    });
    if let Some(c) = t.caption_mut(id) {
        c.ensure_words();
    }
    t.sort();
    Ok(id)
}

/// Split caption `id` at `t` (strictly inside it). A caption with words gives each half the words
/// inside it (a word cut by `t` stays in both); without words both halves keep the text. Returns the
/// new (right) caption.
pub fn split_caption(seq: &mut Sequence, id: ClipId, t: Tick, ctx: &mut EditCtx) -> Result<ClipId> {
    let tid = owner(seq, id)?;
    let min = ctx.min_duration;
    let new_id = ClipId(ctx.alloc());
    let tr = track_mut(seq, tid)?;
    let c = tr.caption_mut(id).ok_or(EditError::NoItem(id))?;
    if t - c.start < min || c.end() - t < min {
        return Err(EditError::TooShort);
    }
    let mut right = c.clone();
    right.media = c.media_window(t - c.start, c.duration);
    c.media = c.media_window(Tick::ZERO, t - c.start);
    right.crop_words(t - c.start, c.duration);
    c.crop_words(Tick::ZERO, t - c.start);
    right.id = new_id;
    right.start = t;
    right.duration = c.end() - t;
    right.cue_id = None;
    c.duration = t - c.start;
    tr.captions.push(right);
    tr.sort();
    Ok(new_id)
}

/// Split every caption strictly containing `t` on unlocked caption tracks (all when `tracks` is
/// empty). Returns the new captions.
pub fn split_captions_at(seq: &mut Sequence, tracks: &[TrackId], t: Tick, ctx: &mut EditCtx) -> Vec<ClipId> {
    let ids: Vec<ClipId> = seq
        .caption_tracks
        .iter()
        .filter(|tr| !tr.locked && (tracks.is_empty() || tracks.contains(&tr.id)))
        .filter_map(|tr| tr.caption_at(t).filter(|c| c.start < t).map(|c| c.id))
        .collect();
    ids.into_iter().filter_map(|id| split_caption(seq, id, t, ctx).ok()).collect()
}

/// Merge captions on one track into the first: it spans from the first start to the last end and
/// joins the texts with line breaks. The captions must be consecutive (none in between).
pub fn merge_captions(seq: &mut Sequence, ids: &[ClipId]) -> Result<ClipId> {
    if ids.len() < 2 {
        return Err(EditError::Nothing);
    }
    let tid = owner(seq, ids[0])?;
    for id in ids {
        if owner(seq, *id)? != tid {
            return Err(EditError::Other("captions to merge must be on one track".into()));
        }
    }
    let tr = track_mut(seq, tid)?;
    let mut idx: Vec<usize> = ids.iter().filter_map(|id| tr.captions.iter().position(|c| c.id == *id)).collect();
    idx.sort_unstable();
    idx.dedup();
    if idx.windows(2).any(|w| w[1] != w[0] + 1) {
        return Err(EditError::Other("captions to merge must be next to each other".into()));
    }
    let (Some(&first), Some(&last)) = (idx.first(), idx.last()) else {
        return Err(EditError::Nothing);
    };
    if idx.iter().any(|&i| !tr.captions[i].media.is_empty()) {
        return Err(EditError::Other("styled captions cannot be merged; regenerate their text and look in Captions/Picture".into()));
    }
    let end = tr.captions[last].end();
    let text: Vec<String> = idx.iter().map(|&i| tr.captions[i].text.trim().to_string()).filter(|t| !t.is_empty()).collect();
    // words: each caption's, rebased to the first start; each caption after the first starts a line
    let start = tr.captions[first].start;
    let any_words = idx.iter().any(|&i| !tr.captions[i].words.is_empty());
    let mut words = Vec::new();
    let mut untimed = false;
    for &i in idx.iter().filter(|_| any_words) {
        let mut c = tr.captions[i].clone();
        c.ensure_words();
        untimed |= c.untimed;
        for (k, mut w) in c.words.into_iter().enumerate() {
            let off = c.start - start;
            w.start += off;
            w.end += off;
            w.br |= k == 0 && i != first;
            words.push(w);
        }
    }
    let keep = tr.captions[first].id;
    let c = &mut tr.captions[first];
    c.duration = end - c.start;
    c.text = text.join("\n");
    if any_words {
        c.words = words;
        c.untimed = untimed;
    }
    tr.captions.drain(first + 1..=last);
    Ok(keep)
}

/// Change a caption's text and/or speaker.
pub fn set_caption(seq: &mut Sequence, id: ClipId, text: Option<&str>, speaker: Option<Option<&str>>) -> Result<()> {
    let tid = owner(seq, id)?;
    let c = track_mut(seq, tid)?.caption_mut(id).ok_or(EditError::NoItem(id))?;
    if text.is_some_and(|text| text != c.text) && !c.media.is_empty() {
        return Err(EditError::Other("regenerate styled caption text in Captions/Picture to preserve its look".into()));
    }
    if let Some(t) = text {
        c.set_text(t);
    }
    if let Some(s) = speaker {
        c.speaker = s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    }
    Ok(())
}

/// Set a caption's in and out points directly (Captions panel timecode fields).
pub fn set_caption_times(seq: &mut Sequence, id: ClipId, start: Tick, end: Tick, ctx: &EditCtx) -> Result<()> {
    let tid = owner(seq, id)?;
    let tr = track_mut(seq, tid)?;
    if end - start < ctx.min_duration || start < Tick::ZERO {
        return Err(EditError::TooShort);
    }
    if tr.captions.iter().any(|c| c.id != id && c.start < end && start < c.end()) {
        return Err(EditError::Other("captions would overlap".into()));
    }
    let c = tr.caption_mut(id).ok_or(EditError::NoItem(id))?;
    if !c.media.is_empty() {
        if start < c.start || end > c.end() {
            return Err(EditError::Other("styled caption timing can be shortened or moved; regenerate to extend its animation".into()));
        }
        c.media = c.media_window(start - c.start, end - c.start);
    }
    c.crop_words(start - c.start, end - c.start);
    c.start = start;
    c.duration = end - start;
    tr.sort();
    Ok(())
}

/// Trim a caption edge by `delta`, limited by its neighbours and a one-frame minimum. Returns the
/// delta applied.
pub fn trim_caption(seq: &mut Sequence, id: ClipId, edge: Edge, delta: Tick, ctx: &EditCtx) -> Result<Tick> {
    let tid = owner(seq, id)?;
    let tr = track_mut(seq, tid)?;
    let (prev, next) = neighbours(tr, id);
    let c = tr.caption_mut(id).ok_or(EditError::NoItem(id))?;
    if c.duration < ctx.min_duration {
        return Err(EditError::TooShort);
    }
    let d = match edge {
        Edge::In => delta.clamp(if c.media.is_empty() { prev - c.start } else { Tick::ZERO }, c.duration - ctx.min_duration),
        Edge::Out => delta.clamp(ctx.min_duration - c.duration, if c.media.is_empty() { next - c.end() } else { Tick::ZERO }),
    };
    if d == Tick::ZERO {
        return Err(EditError::Nothing);
    }
    match edge {
        Edge::In => {
            c.media = c.media_window(d, c.duration);
            c.crop_words(d, c.duration);
            c.start += d;
            c.duration -= d;
        }
        Edge::Out => {
            c.media = c.media_window(Tick::ZERO, c.duration + d);
            c.crop_words(Tick::ZERO, c.duration + d);
            c.duration += d;
        }
    }
    Ok(d)
}

/// Move captions by `delta`, clamped so they stay at or after zero and do not overlap captions
/// that are not moving. Returns the delta applied.
pub fn move_captions(seq: &mut Sequence, ids: &[ClipId], delta: Tick) -> Result<Tick> {
    let mut lo = Tick::MIN;
    let mut hi = Tick::MAX;
    let mut tracks = Vec::new();
    for id in ids {
        let tid = owner(seq, *id)?;
        let tr = seq.caption_track(tid).ok_or(EditError::NoTrack(tid))?;
        if tr.locked {
            return Err(EditError::Locked);
        }
        let c = tr.caption(*id).ok_or(EditError::NoItem(*id))?;
        lo = lo.max(-c.start);
        // nearest non-moving neighbours on each side
        for o in tr.captions.iter().filter(|o| !ids.contains(&o.id)) {
            if o.end() <= c.start {
                lo = lo.max(o.end() - c.start);
            } else if o.start >= c.end() {
                hi = hi.min(o.start - c.end());
            } else {
                return Err(EditError::Other("captions overlap".into()));
            }
        }
        if !tracks.contains(&tid) {
            tracks.push(tid);
        }
    }
    // a gap between moving and non-moving captions is jumped over only when it fits entirely
    let d = delta.clamp(lo.min(Tick::ZERO), hi.max(Tick::ZERO));
    if d == Tick::ZERO {
        return Err(EditError::Nothing);
    }
    for tid in tracks {
        let Some(tr) = seq.caption_track_mut(tid) else { continue };
        for c in tr.captions.iter_mut().filter(|c| ids.contains(&c.id)) {
            c.start += d;
        }
        tr.sort();
    }
    Ok(d)
}

/// Delete captions. With `ripple`, later captions on the same track move left to close each gap.
pub fn delete_captions(seq: &mut Sequence, ids: &[ClipId], ripple: bool) -> Result<usize> {
    let mut n = 0;
    for id in ids {
        let tid = owner(seq, *id)?;
        if seq.caption_track(tid).is_some_and(|t| t.locked) {
            return Err(EditError::Locked);
        }
    }
    for tr in seq.caption_tracks.iter_mut().filter(|t| !t.locked) {
        let mut removed: Vec<TimeRange> = tr.captions.iter().filter(|c| ids.contains(&c.id)).map(Caption::range).collect();
        if removed.is_empty() {
            continue;
        }
        n += removed.len();
        tr.captions.retain(|c| !ids.contains(&c.id));
        if ripple {
            removed.sort_by_key(|r| std::cmp::Reverse(r.start));
            for r in removed {
                shift_from(tr, r.end(), -r.duration);
            }
        }
    }
    Ok(n)
}

/// Shift every caption starting at or after `at` by `delta`.
pub fn shift_from(tr: &mut CaptionTrack, at: Tick, delta: Tick) {
    for c in tr.captions.iter_mut().filter(|c| c.start >= at) {
        c.start += delta;
    }
}

/// Open a gap of `dur` at `at` (insert edit): a caption straddling `at` is split.
pub fn insert_gap(tr: &mut CaptionTrack, at: Tick, dur: Tick, ctx: &mut EditCtx) {
    if let Some(c) = tr.caption_at(at).filter(|c| c.start < at).cloned() {
        let mut right = c.clone();
        right.media = c.media_window(at - c.start, c.duration);
        right.crop_words(at - c.start, c.duration);
        right.id = ClipId(ctx.alloc());
        right.start = at;
        right.duration = c.end() - at;
        right.cue_id = None;
        if let Some(l) = tr.caption_mut(c.id) {
            l.media = c.media_window(Tick::ZERO, at - c.start);
            l.crop_words(Tick::ZERO, at - c.start);
            l.duration = at - c.start;
        }
        tr.captions.push(right);
        tr.sort();
    }
    shift_from(tr, at, dur);
}

/// Remove `range` from a caption track (captions inside go, captions across it are cut) and close
/// the gap (extract).
pub fn extract_range(tr: &mut CaptionTrack, range: TimeRange) {
    let (a, b) = (range.start, range.end());
    let mut out = Vec::with_capacity(tr.captions.len());
    for mut c in tr.captions.drain(..) {
        let (s, e) = (c.start, c.end());
        if e <= a {
            out.push(c);
        } else if s >= b {
            c.start = s - range.duration;
            out.push(c);
        } else {
            // overlaps the range: keep what lies outside it, joined across the closed gap
            let left = (a - s).max(Tick::ZERO);
            let right = (e - b).max(Tick::ZERO);
            if left + right > Tick::ZERO {
                let mut media = c.media_window(Tick::ZERO, left);
                let mut tail = c.media_window((b - s).max(Tick::ZERO), c.duration);
                for item in &mut tail {
                    item.start += left;
                }
                media.extend(tail);
                c.media = media;
                let mut words = c.words_window(Tick::ZERO, left);
                let mut tail = c.words_window((b - s).max(Tick::ZERO), c.duration);
                for w in &mut tail {
                    w.start += left;
                    w.end += left;
                }
                words.extend(tail);
                c.set_words(words, left + right);
                c.start = s.min(a);
                c.duration = left + right;
                out.push(c);
            }
        }
    }
    tr.captions = out;
    tr.sort();
}

/// A caption with words, ready for a word edit (typed or imported captions get theirs, evenly
/// spread). Styled captions have no words.
fn word_caption(seq: &mut Sequence, id: ClipId) -> Result<&mut Caption> {
    let tid = owner(seq, id)?;
    let c = track_mut(seq, tid)?.caption_mut(id).ok_or(EditError::NoItem(id))?;
    if !c.media.is_empty() {
        return Err(EditError::Other("styled captions have no editable words; regenerate them in Captions/Picture".into()));
    }
    c.ensure_words();
    if c.words.is_empty() {
        return Err(EditError::Other("the caption has no words".into()));
    }
    Ok(c)
}

/// Fix one word of a caption (`captions.setWord`): new `text` (several words share the word's time
/// evenly; empty removes the word) and/or its `key` flag. The caption text follows; the transcript
/// is not changed.
pub fn set_word(seq: &mut Sequence, id: ClipId, index: usize, text: Option<&str>, key: Option<bool>) -> Result<()> {
    let c = word_caption(seq, id)?;
    let n = c.words.len();
    let w = c.words.get_mut(index).ok_or_else(|| EditError::Other(format!("word {index} out of range (the caption has {n})")))?;
    if let Some(k) = key {
        w.key = k;
    }
    let Some(text) = text else { return Ok(()) };
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.is_empty() && n == 1 {
        return Err(EditError::Other("cannot remove a caption's only word; delete the caption".into()));
    }
    let old = c.words.remove(index);
    let k = parts.len().max(1) as i128;
    let span = (old.end.0 as i128).saturating_sub(old.start.0 as i128).max(0);
    let at = |i: usize| Tick((old.start.0 as i128 + span * i as i128 / k) as i64);
    for (i, part) in parts.iter().enumerate().rev() {
        let mut w = assembly_project::CaptionWord::new(*part, at(i), at(i + 1));
        if i == 0 {
            (w.br, w.key, w.style) = (old.br, old.key, old.style.clone());
        }
        c.words.insert(index, w);
    }
    if let Some(f) = c.words.first_mut() {
        f.br = false;
    }
    c.sync_text();
    Ok(())
}

/// Set which words of a caption are key words: exactly `words` (indexes; others are cleared).
/// Returns how many are set.
pub fn set_key_words(seq: &mut Sequence, id: ClipId, words: &[usize]) -> Result<usize> {
    let c = word_caption(seq, id)?;
    let n = c.words.len();
    if let Some(bad) = words.iter().find(|i| **i >= n) {
        return Err(EditError::Other(format!("word {bad} out of range (caption {} has {n})", id.0)));
    }
    for (i, w) in c.words.iter_mut().enumerate() {
        w.key = words.contains(&i);
    }
    Ok(c.words.iter().filter(|w| w.key).count())
}

/// Words never picked as a caption's key word (short function words and fillers).
const NOT_KEY: &[&str] = &[
    "about",
    "after",
    "again",
    "also",
    "because",
    "been",
    "before",
    "being",
    "could",
    "does",
    "doing",
    "from",
    "gonna",
    "have",
    "having",
    "here",
    "into",
    "just",
    "kind",
    "know",
    "like",
    "mean",
    "more",
    "much",
    "only",
    "other",
    "really",
    "right",
    "said",
    "should",
    "some",
    "something",
    "that",
    "that's",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "think",
    "this",
    "those",
    "through",
    "very",
    "want",
    "wanna",
    "well",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "will",
    "with",
    "would",
    "yeah",
    "your",
    "you're",
];

/// One key word per caption, picked automatically: the caption's longest content word (a word with a digit
/// wins: numbers carry the point), at least 4 letters, never a function word. Every other word of the track
/// stops being a key word; styled captions are skipped. Returns how many key words are set.
pub fn auto_key_words(tr: &mut CaptionTrack) -> usize {
    let mut n = 0;
    for c in tr.captions.iter_mut().filter(|c| c.media.is_empty()) {
        c.ensure_words();
        let score = |t: &str| {
            let core: String = t.chars().filter(|ch| ch.is_alphanumeric() || *ch == '\'').collect::<String>().to_lowercase();
            let letters = core.chars().filter(|ch| ch.is_alphanumeric()).count();
            let digit = core.chars().any(|ch| ch.is_ascii_digit());
            if NOT_KEY.contains(&core.as_str()) || (letters < 4 && !digit) { 0 } else { letters + if digit { 6 } else { 0 } }
        };
        let best = c.words.iter().enumerate().map(|(i, w)| (score(&w.text), i)).filter(|(sc, _)| *sc > 0).max_by_key(|&(sc, i)| (sc, usize::MAX - i));
        for (i, w) in c.words.iter_mut().enumerate() {
            w.key = best.is_some_and(|(_, b)| b == i);
        }
        n += usize::from(best.is_some());
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::CaptionFormat;

    fn seq_with(captions: &[(i64, i64, &str)]) -> (Sequence, TrackId) {
        let mut p = assembly_project::Project::new("t");
        let sid = p.new_sequence("s", Default::default(), 1, 1, None);
        let mut seq = p.sequence(sid).unwrap().clone();
        let tid = TrackId(900);
        let mut tr = CaptionTrack::new(tid, "Subtitle".into(), CaptionFormat::Subtitle);
        for (i, (s, d, t)) in captions.iter().enumerate() {
            tr.captions.push(Caption {
                id: ClipId(1000 + i as u64),
                start: Tick(*s),
                duration: Tick(*d),
                text: t.to_string(),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                media: Vec::new(),
                style: Default::default(),
                words: Vec::new(),
                untimed: false,
            });
        }
        seq.caption_tracks.push(tr);
        (seq, tid)
    }

    fn ctx(next: &mut u64) -> EditCtx<'_> {
        static NONE: fn(assembly_project::ItemId) -> Option<Tick> = |_| None;
        EditCtx { next_id: next, media_duration: &NONE, media_start: &|_| Tick::ZERO, min_duration: Tick(10) }
    }

    fn spans(seq: &Sequence, tid: TrackId) -> Vec<(i64, i64, String)> {
        seq.caption_track(tid).unwrap().captions.iter().map(|c| (c.start.0, c.end().0, c.text.clone())).collect()
    }

    #[test]
    fn add_clamps_to_next() {
        let (mut seq, tid) = seq_with(&[(100, 50, "b")]);
        let mut n = 1;
        let id = add_caption(&mut seq, tid, Tick(40), Tick(1000), "a", &mut ctx(&mut n)).unwrap();
        assert_eq!(seq.find_caption(id).unwrap().1.end(), Tick(100));
        assert!(add_caption(&mut seq, tid, Tick(120), Tick(10), "x", &mut ctx(&mut n)).is_err());
        assert!(add_caption(&mut seq, tid, Tick(95), Tick(10), "x", &mut ctx(&mut n)).is_err(), "would be shorter than min");
        assert!(seq.check().is_ok());
    }

    #[test]
    fn split_and_merge() {
        let (mut seq, tid) = seq_with(&[(0, 100, "hello"), (100, 50, "world")]);
        let mut n = 1;
        let r = split_caption(&mut seq, ClipId(1000), Tick(40), &mut ctx(&mut n)).unwrap();
        assert_eq!(spans(&seq, tid), vec![(0, 40, "hello".into()), (40, 100, "hello".into()), (100, 150, "world".into())]);
        assert!(split_caption(&mut seq, r, Tick(45), &mut ctx(&mut n)).is_err());
        let m = merge_captions(&mut seq, &[r, ClipId(1001)]).unwrap();
        assert_eq!(m, r);
        assert_eq!(spans(&seq, tid), vec![(0, 40, "hello".into()), (40, 150, "hello\nworld".into())]);
        // not adjacent
        let (mut seq, _) = seq_with(&[(0, 10, "a"), (20, 10, "b"), (40, 10, "c")]);
        assert!(merge_captions(&mut seq, &[ClipId(1000), ClipId(1002)]).is_err());
    }

    #[test]
    fn trim_and_move_clamp() {
        let (mut seq, tid) = seq_with(&[(0, 100, "a"), (150, 50, "b"), (300, 50, "c")]);
        let n = &mut 1;
        assert_eq!(trim_caption(&mut seq, ClipId(1001), Edge::In, Tick(-500), &ctx(n)).unwrap(), Tick(-50));
        assert_eq!(trim_caption(&mut seq, ClipId(1001), Edge::Out, Tick(500), &ctx(n)).unwrap(), Tick(100));
        assert_eq!(spans(&seq, tid)[1], (100, 300, "b".into()));
        assert_eq!(trim_caption(&mut seq, ClipId(1001), Edge::Out, Tick(-1000), &ctx(n)).unwrap(), Tick(-190));
        // move c left: stops at b's end (110)
        assert_eq!(move_captions(&mut seq, &[ClipId(1002)], Tick(-1000)).unwrap(), Tick(-190));
        assert_eq!(spans(&seq, tid)[2], (110, 160, "c".into()));
        // a cannot move right (b is flush against it); b and c move together freely
        assert_eq!(move_captions(&mut seq, &[ClipId(1000)], Tick(5)), Err(EditError::Nothing));
        assert_eq!(move_captions(&mut seq, &[ClipId(1001), ClipId(1002)], Tick(5)).unwrap(), Tick(5));
        assert_eq!(spans(&seq, tid)[1..], [(105, 115, "b".into()), (115, 165, "c".into())]);
        assert!(seq.check().is_ok());
    }

    #[test]
    fn delete_ripple_and_sync() {
        let (mut seq, tid) = seq_with(&[(0, 100, "a"), (100, 50, "b"), (200, 50, "c")]);
        delete_captions(&mut seq, &[ClipId(1001)], true).unwrap();
        assert_eq!(spans(&seq, tid), vec![(0, 100, "a".into()), (150, 200, "c".into())]);
        let mut n = 1;
        let tr = seq.caption_track_mut(tid).unwrap();
        insert_gap(tr, Tick(50), Tick(30), &mut ctx(&mut n));
        assert_eq!(spans(&seq, tid), vec![(0, 50, "a".into()), (80, 130, "a".into()), (180, 230, "c".into())]);
        let tr = seq.caption_track_mut(tid).unwrap();
        extract_range(tr, TimeRange::new(Tick(40), Tick(150)));
        assert_eq!(spans(&seq, tid), vec![(0, 40, "a".into()), (40, 80, "c".into())]);
    }

    #[test]
    fn subframe_caption_trim_returns_error_instead_of_crossed_clamp_bounds() {
        let (mut seq, _) = seq_with(&[(0, 1, "short")]);
        assert_eq!(trim_caption(&mut seq, ClipId(1000), Edge::In, Tick(1), &ctx(&mut 1)), Err(EditError::TooShort));
    }

    /// A track of one caption "a b c d" (0..400) with words at 0-100, 100-200, 200-300, 300-400.
    fn worded() -> (Sequence, TrackId) {
        let (mut seq, tid) = seq_with(&[(1000, 400, "a b c d")]);
        let c = seq.caption_track_mut(tid).unwrap().caption_mut(ClipId(1000)).unwrap();
        c.words = ["a", "b", "c", "d"]
            .iter()
            .enumerate()
            .map(|(i, t)| assembly_project::CaptionWord::new(*t, Tick(i as i64 * 100), Tick(i as i64 * 100 + 100)))
            .collect();
        (seq, tid)
    }

    fn words_of(seq: &Sequence, id: u64) -> Vec<(String, i64, i64)> {
        seq.find_caption(ClipId(id)).unwrap().1.words.iter().map(|w| (w.text.clone(), w.start.0, w.end.0)).collect()
    }

    fn w(t: &str, a: i64, b: i64) -> (String, i64, i64) {
        (t.into(), a, b)
    }

    #[test]
    fn split_and_merge_keep_words_consistent() {
        let (mut seq, tid) = worded();
        let mut n = 1;
        // split inside "b": it shows on both halves
        let r = split_caption(&mut seq, ClipId(1000), Tick(1150), &mut ctx(&mut n)).unwrap();
        assert_eq!(spans(&seq, tid), vec![(1000, 1150, "a b".into()), (1150, 1400, "b c d".into())]);
        assert_eq!(words_of(&seq, 1000), [w("a", 0, 100), w("b", 100, 150)]);
        assert_eq!(words_of(&seq, r.0), [w("b", 0, 50), w("c", 50, 150), w("d", 150, 250)]);
        merge_captions(&mut seq, &[ClipId(1000), r]).unwrap();
        let c = seq.find_caption(ClipId(1000)).unwrap().1;
        assert_eq!(c.text, "a b\nb c d");
        assert_eq!(words_of(&seq, 1000)[2..], [w("b", 150, 200), w("c", 200, 300), w("d", 300, 400)]);
        assert!(c.words[2].br && !c.untimed);
        let plain = assembly_project::plain_text(&c.text);
        assert!(c.word_ranges(&plain).is_some(), "text and words agree");
        // merging a caption without words: it gets evenly spread words and the result is untimed
        let (mut seq, _) = seq_with(&[(0, 100, "x y"), (100, 100, "z")]);
        seq.caption_tracks[0].captions[0].ensure_words();
        seq.caption_tracks[0].captions[0].untimed = false;
        merge_captions(&mut seq, &[ClipId(1000), ClipId(1001)]).unwrap();
        assert_eq!(words_of(&seq, 1000), [w("x", 0, 50), w("y", 50, 100), w("z", 100, 200)]);
        assert!(seq.find_caption(ClipId(1000)).unwrap().1.untimed);
    }

    #[test]
    fn trims_times_and_extract_rebase_words() {
        let (mut seq, tid) = worded();
        let n = &mut 1;
        trim_caption(&mut seq, ClipId(1000), Edge::In, Tick(120), &ctx(n)).unwrap();
        assert_eq!(spans(&seq, tid), vec![(1120, 1400, "b c d".into())]);
        assert_eq!(words_of(&seq, 1000), [w("b", 0, 80), w("c", 80, 180), w("d", 180, 280)]);
        trim_caption(&mut seq, ClipId(1000), Edge::Out, Tick(-150), &ctx(n)).unwrap();
        assert_eq!(words_of(&seq, 1000), [w("b", 0, 80), w("c", 80, 130)]);
        // growing at the start keeps words where they are in time
        set_caption_times(&mut seq, ClipId(1000), Tick(1000), Tick(1300), &ctx(n)).unwrap();
        assert_eq!(words_of(&seq, 1000), [w("b", 120, 200), w("c", 200, 250)]);
        // moving keeps relative times
        move_captions(&mut seq, &[ClipId(1000)], Tick(50)).unwrap();
        assert_eq!(words_of(&seq, 1000), [w("b", 120, 200), w("c", 200, 250)]);
        // extract the middle of a caption: the words inside go, the rest close up
        let (mut seq, tid) = worded();
        extract_range(seq.caption_track_mut(tid).unwrap(), TimeRange::new(Tick(1100), Tick(200)));
        assert_eq!(spans(&seq, tid), vec![(1000, 1200, "a d".into())]);
        assert_eq!(words_of(&seq, 1000), [w("a", 0, 100), w("d", 100, 200)]);
        // insert gap: like a split
        let (mut seq, tid) = worded();
        insert_gap(seq.caption_track_mut(tid).unwrap(), Tick(1200), Tick(500), &mut ctx(&mut 1));
        assert_eq!(spans(&seq, tid), vec![(1000, 1200, "a b".into()), (1700, 1900, "c d".into())]);
        assert!(seq.check().is_ok());
    }

    #[test]
    fn set_text_and_add_give_words() {
        let mut n = 1;
        let (mut seq, tid) = seq_with(&[]);
        let id = add_caption(&mut seq, tid, Tick(0), Tick(90), "<i>one</i> two three", &mut ctx(&mut n)).unwrap();
        let c = seq.find_caption(id).unwrap().1;
        assert!(c.untimed);
        assert_eq!(words_of(&seq, id.0), [w("one", 0, 30), w("two", 30, 60), w("three", 60, 90)]);
        // a word fix keeps the times
        let (mut seq, _) = worded();
        set_caption(&mut seq, ClipId(1000), Some("a B c d"), None).unwrap();
        assert_eq!(words_of(&seq, 1000)[1], w("B", 100, 200));
        assert!(!seq.find_caption(ClipId(1000)).unwrap().1.untimed);
    }

    #[test]
    fn set_word_and_key_words() {
        let (mut seq, _) = worded();
        set_word(&mut seq, ClipId(1000), 1, Some("bee"), Some(true)).unwrap();
        let c = seq.find_caption(ClipId(1000)).unwrap().1;
        assert_eq!(c.text, "a bee c d");
        assert!(c.words[1].key);
        // several words share the word's time; empty removes it
        set_word(&mut seq, ClipId(1000), 2, Some("see you"), None).unwrap();
        assert_eq!(words_of(&seq, 1000)[2..4], [w("see", 200, 250), w("you", 250, 300)]);
        set_word(&mut seq, ClipId(1000), 0, Some(""), None).unwrap();
        assert_eq!(seq.find_caption(ClipId(1000)).unwrap().1.text, "bee see you d");
        assert!(set_word(&mut seq, ClipId(1000), 9, Some("x"), None).is_err());
        assert_eq!(set_key_words(&mut seq, ClipId(1000), &[2, 3]).unwrap(), 2);
        let c = seq.find_caption(ClipId(1000)).unwrap().1;
        assert_eq!(c.words.iter().map(|w| w.key).collect::<Vec<_>>(), [false, false, true, true]);
        assert!(set_key_words(&mut seq, ClipId(1000), &[4]).is_err());
        // a caption without words gets them first; its only word cannot be removed
        let (mut seq, _) = seq_with(&[(0, 100, "solo")]);
        set_word(&mut seq, ClipId(1000), 0, None, Some(true)).unwrap();
        assert!(seq.find_caption(ClipId(1000)).unwrap().1.words[0].key);
        assert!(set_word(&mut seq, ClipId(1000), 0, Some(" "), None).is_err());
    }

    #[test]
    fn locked_refuses() {
        let (mut seq, tid) = seq_with(&[(0, 100, "a")]);
        seq.caption_track_mut(tid).unwrap().locked = true;
        assert_eq!(set_caption(&mut seq, ClipId(1000), Some("x"), None), Err(EditError::Locked));
        assert_eq!(delete_captions(&mut seq, &[ClipId(1000)], false), Err(EditError::Locked));
    }
}
