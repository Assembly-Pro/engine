//! Text-based editing: the sequence transcript and the edits made through it.
//!
//! Clip transcripts (`assembly_project::Transcript`) hold words in **media time**. The sequence
//! transcript ([`sequence_words`]) maps them through the audio track items that play them:
//!
//! - audio tracks are read top first (A1, A2…); a word is taken from the first track whose
//!   matching media clip covers the word's midpoint, so a dialogue clip duplicated on two tracks (or a
//!   stereo pair split over two mono tracks) reads once;
//! - a word belongs to a clip when its midpoint, mapped through the clip's speed, falls inside the
//!   clip; its timeline bounds are clamped to the clip, so a word cut by an edit is shown cut;
//! - muted/disabled tracks, disabled clips, reversed clips and frame holds contribute no words.
//!   Distinct audible microphone recordings retain their own words and speaker labels.
//!
//! Text edits turn word ranges into timeline ranges ([`word_range`]) snapped outward to frames, then
//! reuse the ordinary [`crate::extract`] / [`crate::lift`] edits. Pause and filler-word removal
//! ([`find_pauses`], [`find_fillers`]) produce many ranges that [`ripple_delete_ranges`] removes in
//! one pass, right to left. Captions come from [`caption_blocks`].

use std::collections::BTreeMap;
use std::sync::Arc;

use assembly_project::{Caption, CaptionWord, ClipId, ItemId, Sequence, TrackId, Transcript};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

use crate::EditCtx;

mod cuts;
mod numbers;

pub use cuts::speaker_cuts;
pub use numbers::{CaptionToken, caption_tokens, is_english};

/// A word of the sequence transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct SeqWord {
    pub text: String,
    /// Sequence time.
    pub start: Tick,
    pub end: Tick,
    /// The track item it is heard through and that item's media.
    pub clip: ClipId,
    pub item: ItemId,
    /// Index of the word in the media item's transcript.
    pub index: usize,
    /// Audio track index (0 = A1).
    pub track: usize,
    pub speaker: Option<String>,
    pub confidence: f32,
}

impl SeqWord {
    pub fn normalized(&self) -> String {
        assembly_project::transcript::normalize_word(&self.text)
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::from_bounds(self.start, self.end.max(self.start))
    }
}

/// Transcripts by media item (as in `Project::transcripts`).
pub type Transcripts = BTreeMap<ItemId, Arc<Transcript>>;

fn ticks(t: f64) -> Tick {
    Tick(t.round() as i64)
}

/// The sequence transcript: words of every transcribed clip on the audio tracks, in sequence
/// time order (see the module docs for the rules).
pub fn sequence_words(seq: &Sequence, transcripts: &Transcripts) -> Vec<SeqWord> {
    let mut out: Vec<SeqWord> = Vec::new();
    // timeline ranges already served by a higher track's transcribed clips
    let mut claimed: Vec<(ItemId, TimeRange)> = Vec::new();
    for (ti, track) in seq.audio_tracks.iter().enumerate() {
        if track.muted || !track.enabled {
            continue;
        }
        let mut mine = Vec::new();
        for it in &track.items {
            if !it.enabled || it.reverse || it.frame_hold.is_some() || it.speed <= 0.0 {
                continue;
            }
            let Some(tr) = transcripts.get(&it.item) else { continue };
            mine.push((it.item, it.range()));
            let speed = it.speed;
            let media_end = it.source_in + ticks(it.duration.0 as f64 * speed);
            let to_tl = |m: Tick| it.start + ticks((m - it.source_in).0 as f64 / speed);
            for wi in tr.words_in(TimeRange::from_bounds(it.source_in, media_end.max(it.source_in))) {
                let w = &tr.words[wi];
                let (a, b) = (to_tl(w.start), to_tl(w.end.max(w.start)));
                let mid = Tick(a.0 + (b.0 - a.0) / 2);
                if mid < it.start || mid >= it.end() || claimed.iter().any(|(item, r)| *item == it.item && r.contains(mid)) {
                    continue;
                }
                out.push(SeqWord {
                    text: w.text.clone(),
                    start: a.max(it.start),
                    end: b.min(it.end()).max(a.max(it.start)),
                    clip: it.id,
                    item: it.item,
                    index: wi,
                    track: ti,
                    speaker: tr.speaker_name(w),
                    confidence: w.confidence,
                });
            }
        }
        claimed.extend(mine);
    }
    out.sort_by_key(|w| (w.start, w.track));
    out
}

/// Index of the word being spoken at `t` (the last word starting at or before `t` whose end is
/// after `t`).
pub fn word_at(words: &[SeqWord], t: Tick) -> Option<usize> {
    let i = words.partition_point(|w| w.start <= t).checked_sub(1)?;
    (t < words[i].end).then_some(i)
}

/// Paragraphs (Text panel segments): runs of words split where the speaker changes or at a pause
/// of at least `gap`.
pub fn paragraphs(words: &[SeqWord], gap: Tick) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut a = 0;
    for i in 1..=words.len() {
        if i == words.len() || words[i].speaker != words[i - 1].speaker || words[i].start - words[i - 1].end >= gap {
            if a < i {
                out.push(a..i);
            }
            a = i;
        }
    }
    out
}

/// Matches of `query` (one or more words, case and punctuation ignored; the last query word may be
/// a prefix) as word index ranges.
pub fn search(words: &[SeqWord], query: &str) -> Vec<std::ops::Range<usize>> {
    let q: Vec<String> = query.split_whitespace().map(assembly_project::transcript::normalize_word).filter(|s| !s.is_empty()).collect();
    if q.is_empty() {
        return Vec::new();
    }
    let norm: Vec<String> = words.iter().map(SeqWord::normalized).collect();
    let mut out = Vec::new();
    for i in 0..norm.len().saturating_sub(q.len() - 1) {
        let ok = q.iter().enumerate().all(|(k, qw)| if k + 1 == q.len() { norm[i + k].starts_with(qw.as_str()) } else { norm[i + k] == *qw });
        if ok {
            out.push(i..i + q.len());
        }
    }
    out
}

/// Timeline range of words `a..=b`, snapped outward to frames.
pub fn word_range(words: &[SeqWord], a: usize, b: usize, rate: FrameRate) -> Option<TimeRange> {
    let (a, b) = (a.min(b), a.max(b));
    let (s, e) = (words.get(a)?.start, words.get(b)?.end);
    let s = rate.snap(s);
    let mut e2 = rate.snap(e);
    if e2 < e || e2 <= s {
        e2 += rate.frame_duration();
    }
    Some(TimeRange::from_bounds(s, e2))
}

/// Media range of words `a..=b` of a clip transcript, snapped outward to the media's frames (for
/// Source-monitor In/Out from a text selection).
pub fn media_word_range(t: &Transcript, a: usize, b: usize, rate: FrameRate) -> Option<TimeRange> {
    let (a, b) = (a.min(b), a.max(b));
    let (s, e) = (t.words.get(a)?.start, t.words.get(b)?.end);
    let s = rate.snap(s);
    let mut e2 = rate.snap(e);
    if e2 < e || e2 <= s {
        e2 += rate.frame_duration();
    }
    Some(TimeRange::from_bounds(s, e2))
}

/// Pauses between consecutive words of at least `min`, as the ranges to remove: each keeps `keep`
/// of silence next to both words and is snapped inward to frames (pauses shorter than one frame
/// after that are skipped).
pub fn find_pauses(words: &[SeqWord], min: Tick, keep: Tick, rate: FrameRate) -> Vec<TimeRange> {
    let mut out = Vec::new();
    for p in words.windows(2) {
        let (a, b) = (p[0].end, p[1].start);
        if b - a < min || b <= a {
            continue;
        }
        let s = a + keep;
        let e = b - keep;
        let mut s2 = rate.snap(s);
        if s2 < s {
            s2 += rate.frame_duration();
        }
        let e2 = rate.snap(e);
        if e2 > s2 {
            out.push(TimeRange::from_bounds(s2, e2));
        }
    }
    out
}

/// The default filler words and phrases (configurable in preferences and per command).
pub const DEFAULT_FILLERS: &[&str] = &["um", "uh", "umm", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];

/// Filler words: word index ranges matching one of `fillers` (each a word or a phrase such as
/// "you know"; case and punctuation ignored).
pub fn find_fillers(words: &[SeqWord], fillers: &[String]) -> Vec<std::ops::Range<usize>> {
    let norm: Vec<String> = words.iter().map(SeqWord::normalized).collect();
    let mut phrases: Vec<Vec<String>> = fillers
        .iter()
        .map(|f| f.split_whitespace().map(assembly_project::transcript::normalize_word).filter(|s| !s.is_empty()).collect::<Vec<_>>())
        .filter(|p| !p.is_empty())
        .collect();
    // longest phrases first, so "you know" wins over a lone "you"
    phrases.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let mut out = Vec::new();
    let mut i = 0;
    while i < norm.len() {
        let hit = phrases.iter().find(|p| i + p.len() <= norm.len() && p.iter().enumerate().all(|(k, w)| norm[i + k] == *w));
        match hit {
            Some(p) => {
                out.push(i..i + p.len());
                i += p.len();
            }
            None => i += 1,
        }
    }
    out
}

/// Timeline ranges removing the filler words `hits`: each word range snapped to the nearest frames
/// (never into the neighbouring words' frames).
pub fn filler_ranges(words: &[SeqWord], hits: &[std::ops::Range<usize>], rate: FrameRate) -> Vec<TimeRange> {
    let mut out = Vec::new();
    for h in hits {
        let (a, b) = (h.start, h.end - 1);
        let mut s = rate.snap_nearest(words[a].start);
        let mut e = rate.snap_nearest(words[b].end);
        if a > 0 && s < words[a - 1].end {
            s = rate.snap(words[a - 1].end) + rate.frame_duration();
        }
        if let Some(n) = words.get(b + 1)
            && e > n.start
        {
            e = rate.snap(n.start);
        }
        if e > s {
            out.push(TimeRange::from_bounds(s, e));
        }
    }
    out
}

/// Sort and merge ranges (overlapping or touching).
pub fn merge_ranges(mut r: Vec<TimeRange>) -> Vec<TimeRange> {
    r.sort_by_key(|x| x.start);
    let mut out: Vec<TimeRange> = Vec::new();
    for x in r {
        match out.last_mut() {
            Some(l) if x.start <= l.end() => *l = TimeRange::from_bounds(l.start, l.end().max(x.end())),
            _ => out.push(x),
        }
    }
    out
}

/// Ripple-delete every range on every unlocked track (and sync-locked caption tracks), right to
/// left so earlier ranges keep their positions. Returns the total time removed.
pub fn ripple_delete_ranges(seq: &mut Sequence, ranges: Vec<TimeRange>, ctx: &mut EditCtx) -> Tick {
    let tracks: Vec<TrackId> = seq.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
    let mut total = Tick::ZERO;
    for r in merge_ranges(ranges).into_iter().rev() {
        if r.duration <= Tick::ZERO {
            continue;
        }
        crate::extract(seq, &tracks, r, ctx);
        total += r.duration;
    }
    total
}

/// Rules for Create Captions from a transcript (the reference editor's dialog defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionRules {
    /// Maximum characters per line.
    pub max_chars: usize,
    /// Lines per caption (1 = single, 2 = double).
    pub lines: usize,
    /// Minimum caption duration; a short caption is extended into the silence after it, never
    /// over the next one.
    pub min_duration: Tick,
    /// Longest caption.
    pub max_duration: Tick,
    /// Frames left empty between consecutive captions.
    pub gap_frames: i64,
    /// A pause at least this long starts a new caption.
    pub break_pause: Tick,
    /// Edit points (sorted sequence times, e.g. [`speaker_cuts`]) no caption may cross; empty = none.
    pub cuts: Vec<Tick>,
    /// Show spoken numbers as numerals ("five thousand dollars" → "$5,000"; see [`caption_tokens`]).
    /// Off by default here (callers opt in; `transcript.createCaptions` turns it on for English
    /// transcripts, see [`is_english`]).
    pub numbers: bool,
    /// Most words on one caption page (0 = no limit; 1 = one word at a time).
    pub max_words: usize,
}

impl Default for CaptionRules {
    fn default() -> Self {
        Self {
            max_chars: 42,
            lines: 2,
            min_duration: Tick(TICKS_PER_SECOND),
            max_duration: Tick(7 * TICKS_PER_SECOND),
            gap_frames: 0,
            break_pause: Tick(TICKS_PER_SECOND),
            cuts: Vec::new(),
            numbers: false,
            max_words: 0,
        }
    }
}

/// A caption block made from words.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionBlock {
    pub start: Tick,
    pub end: Tick,
    /// Lines joined by `\n`.
    pub text: String,
    pub speaker: Option<String>,
    /// The word index range it shows.
    pub words: std::ops::Range<usize>,
}

/// Lay words out as caption blocks: words fill lines of at most `max_chars` (a longer single word
/// gets a line of its own) and blocks of `lines` lines; a new block starts at a speaker change,
/// at a pause of `break_pause`, after `max_duration`, or after sentence-ending punctuation once the
/// block is past half full, or at a cut in `cuts` (a word is on the side of its middle; a block's
/// times never cross a cut). Times are snapped to frames, blocks never overlap and keep
/// `gap_frames` between them. A break made only for room goes back to a phrase end ([`phrase_break`]) and no line
/// ends on a hanging word when the next line has room ([`wrap`]). With `numbers`, a spoken number is one
/// displayed token ([`caption_tokens`]); `CaptionBlock::words` is always the source word range.
pub fn caption_blocks(words: &[SeqWord], rules: &CaptionRules, rate: FrameRate) -> Vec<CaptionBlock> {
    // lay out displayed tokens (each a word, or a merged number) as words; map back at the end
    let tokens = caption_tokens(words, rules.numbers);
    let shown: Vec<SeqWord> =
        tokens.iter().filter_map(|t| words.get(t.words.start).map(|w| SeqWord { text: t.text.clone(), start: t.start, end: t.end, ..w.clone() })).collect();
    let words = &shown[..];
    let side = |w: &SeqWord| cuts::segment(&rules.cuts, cuts::mid(w));
    let max_chars = rules.max_chars.max(1);
    let max_lines = rules.lines.max(1);
    let cap_chars = max_chars * max_lines;
    let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
    let mut a = 0;
    let chars = |ls: &[String]| ls.iter().map(|l| l.chars().count()).sum::<usize>() + ls.len().saturating_sub(1);
    for i in 0..words.len() {
        let w = &words[i];
        if i > a {
            let prev = &words[i - 1];
            let fits = wrap(&words[a..=i], max_chars).len() <= max_lines;
            let used = chars(&wrap(&words[a..i], max_chars));
            let sentence_end = prev.text.ends_with(['.', '?', '!']) && used * 2 >= cap_chars;
            let natural = w.speaker != prev.speaker || w.start - prev.end >= rules.break_pause || sentence_end || side(w) != side(prev);
            let brk = natural || !fits || w.end - words[a].start > rules.max_duration || (rules.max_words > 0 && i - a >= rules.max_words);
            if brk {
                // a break made only for room goes back to a phrase end in the last few words, and never leaves a
                // caption ending on "the", "to", "in"...
                let j = if natural { i } else { phrase_break(words, a, i) };
                groups.push(a..j);
                a = j;
            }
        }
    }
    if a < words.len() {
        groups.push(a..words.len());
    }
    // text, frame-snapped times
    let fd = rate.frame_duration();
    let gap = Tick(fd.0 * rules.gap_frames.max(0));
    let mut out: Vec<CaptionBlock> = Vec::new();
    for g in groups {
        let text_lines = wrap(&words[g.clone()], max_chars);
        let start = rate.snap(words[g.start].start);
        let mut end = rate.snap(words[g.end - 1].end);
        if end < words[g.end - 1].end {
            end += fd;
        }
        out.push(CaptionBlock { start, end: end.max(start + fd), text: text_lines.join("\n"), speaker: words[g.start].speaker.clone(), words: g });
    }
    // no overlaps, minimum duration (into the silence after a block, never over the next one)
    for i in 0..out.len() {
        if i > 0 {
            let min_start = out[i - 1].end + gap;
            if out[i].start < min_start {
                out[i].start = min_start;
                out[i].end = out[i].end.max(min_start + fd);
            }
        }
        let next = out.get(i + 1).map(|n| n.start);
        let b = &mut out[i];
        if b.end - b.start < rules.min_duration {
            let want = b.start + rules.min_duration;
            let mut e = rate.snap(want);
            if e < want {
                e += fd;
            }
            b.end = e;
        }
        if let Some(n) = next {
            b.end = b.end.min(n - gap).max(b.start + fd);
        }
    }
    for b in &mut out {
        if let Some(w) = words.get(b.words.start) {
            cuts::clamp_to_cuts(&rules.cuts, cuts::mid(w), &mut b.start, &mut b.end, rate);
        }
        let first = tokens.get(b.words.start).map_or(0, |t| t.words.start);
        let last = b.words.end.checked_sub(1).and_then(|i| tokens.get(i)).map_or(first, |t| t.words.end);
        b.words = first..last;
    }
    out
}

/// Short words that lean on the next one: a caption or line ending on one reads cut off ("in the", "to", "a").
const HANGING: &[&str] = &[
    "a", "an", "the", "to", "of", "in", "on", "at", "by", "for", "with", "from", "into", "onto", "about", "and", "or", "but", "nor", "so", "as", "if", "than",
    "that", "my", "your", "his", "her", "its", "our", "their", "this", "these", "those", "i", "we", "you", "very",
];

/// Whether a caption word hangs off the next one (no punctuation after it, a word from [`HANGING`]).
fn hangs(text: &str) -> bool {
    let t = assembly_project::plain_text(text);
    let t = t.trim();
    !t.ends_with(|c: char| c.is_ascii_punctuation() && c != '\'') && HANGING.contains(&t.to_lowercase().as_str())
}

/// Where a block forced to break before word `i` (it started at `a`) ends instead: after a comma, semicolon or colon
/// in its last three words, else before the hanging words at its end; it keeps at least two words (one if it only
/// has one).
fn phrase_break(words: &[SeqWord], a: usize, i: usize) -> usize {
    let min = (a + 2).min(i);
    if let Some(k) = (min.max(i.saturating_sub(3))..i).rev().find(|&k| k > a && words[k - 1].text.trim_end().ends_with([',', ';', ':'])) {
        return k;
    }
    let mut j = i;
    while j > min && i - j < 2 && hangs(&words[j - 1].text) {
        j -= 1;
    }
    j
}

/// Words as lines of at most `max_chars` (a longer single word gets a line of its own); a line that would end on a
/// hanging word (and the one before it, "in the") hands it to the next line when it fits there.
fn wrap(words: &[SeqWord], max_chars: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for w in words {
        match lines.last_mut() {
            Some(l) if l.chars().count() + 1 + w.text.chars().count() <= max_chars => {
                l.push(' ');
                l.push_str(&w.text);
            }
            Some(_) => {
                let mut carry = w.text.clone();
                for _ in 0..2 {
                    let Some(l) = lines.last_mut() else { break };
                    let Some((head, last)) = l.rsplit_once(' ').map(|(h, t)| (h.to_string(), t.to_string())) else { break };
                    if !hangs(&last) || last.chars().count() + 1 + carry.chars().count() > max_chars {
                        break;
                    }
                    carry = format!("{last} {carry}");
                    *l = head;
                }
                lines.push(carry);
            }
            None => lines.push(w.text.clone()),
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Caption blocks as captions (ids from `ctx`), one per block, each carrying its words' timing
/// (relative to the caption, clamped to it; word text without markup). The word-by-word highlight
/// is a style setting drawn from these words (`CaptionStyle::highlight`), not one cue per word.
/// `numbers` must match the rules the blocks were laid out with: a caption word is one displayed
/// token ([`caption_tokens`]), so a merged number ("$5,000") is ONE word timed from its first to
/// its last source word.
pub fn blocks_to_captions(blocks: &[CaptionBlock], words: &[SeqWord], numbers: bool, ctx: &mut EditCtx) -> Vec<Caption> {
    let tokens = caption_tokens(words, numbers);
    blocks
        .iter()
        .map(|b| {
            let duration = b.end - b.start;
            let mut c = Caption {
                id: ClipId(ctx.alloc()),
                start: b.start,
                duration,
                text: b.text.clone(),
                speaker: b.speaker.clone(),
                cue_id: None,
                settings: String::new(),
                media: Vec::new(),
                style: Default::default(),
                words: Vec::new(),
                untimed: false,
            };
            let rel = |t: Tick| (t - b.start).clamp(Tick::ZERO, duration);
            let timed: Vec<CaptionWord> = tokens
                .iter()
                .filter(|t| t.words.start >= b.words.start && t.words.end <= b.words.end)
                .map(|t| CaptionWord::new(assembly_project::plain_text(&t.text), rel(t.start), rel(t.end.max(t.start))))
                .collect();
            // the k-th word is the k-th token of the text; a block whose text does not split into
            // its words (a word holding spaces) gets its words evenly spread instead
            c.ensure_words();
            if c.words.len() == timed.len() && c.words.iter().zip(&timed).all(|(a, t)| a.text == t.text) {
                for (a, t) in c.words.iter_mut().zip(timed) {
                    (a.start, a.end) = (t.start, t.end);
                }
                c.untimed = false;
            }
            c
        })
        .collect()
}

#[cfg(test)]
mod tests;
