//! Snap to clean cut points: every cut-producing command (ripple delete, tighten, remove pauses /
//! fillers, cut lists, edit lists, the one-call builders) moves the cuts it made on the spoken
//! track to a clean point by default, from the source's audio analysis ([`crate::audio_analysis`]):
//!
//! - a cut lands in a quiet stretch after the last kept word's tail (and a laugh right after it)
//!   and before the next kept word's onset (and a breath or laugh right before it), never mid-word;
//! - in fast run-on speech (joined words, no quiet between the transcript's edges, which run late there) the
//!   cut goes in the short dip just before those edges: the real gap;
//! - the heard pause at the join is set to that speaker's natural pause, at most 0.45 s (too tight: more air; far
//!   too long: trimmed);
//! - a dropped filler or noise fused to the speech on both sides (no quiet to cut in) is put back;
//! - every track ripples by the same amounts (camera angles stay in sync), whatever follows a gap
//!   stays in place, captions follow the words they show (through `sequence.applyEditList`).
//!
//! Only joins the command made are moved: cuts that were already there stay as they are.
//! `"snap": false` on the command turns it off. One undo step with the command.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use assembly_project::ItemId;
use serde_json::{Map, Value, json};

use crate::audio_analysis::{self, Analysis};
use crate::{Result, Session};

/// The longest pause a snapped join is given (a slower speaker's natural pause is longer; the join stays under it).
const MAX_JOIN_PAUSE: f64 = 0.45;

/// Commands whose cuts are snapped. (`sequence.tighten` snaps its own cuts: it measures what the snap
/// leaves to reach its target.)
pub(crate) const COMMANDS: &[&str] = &[
    "sequence.rippleDelete",
    "edit.rippleDelete",
    "sequence.move",
    "transcript.extract",
    "transcript.removePauses",
    "transcript.removeFillers",
    "sequence.cutList",
    "sequence.fromTranscript",
    "footage.roughCut",
    "episode.make",
    "sequence.applyEditList",
    "timeline.trim",
    "sequence.reorderRanges",
];

/// Commands that cut or reorder speech without the snap (they plan their own cuts): their reply still carries the
/// join report.
const REPORTED: &[&str] = &["shorts.make", "sequence.makeShort"];

thread_local! {
    /// Set while `sequence.tighten` snaps its cuts: a pause it made shorter on purpose
    /// does not get its air back ("pause+"); cuts still move into the quiet.
    pub(crate) static NO_AIR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Joins the clean-cut rules placed (item, source out, source in): already clean, the snap leaves them.
    pub(crate) static PLANNED: std::cell::RefCell<Vec<(u64, f64, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The kept ranges a builder placed (item, source start, source end, given in seconds): where one range meets the
    /// next is a run's last out and first in, not a cut inside a take; a range given in seconds is a hard limit.
    pub(crate) static RANGES: std::cell::RefCell<Vec<(u64, f64, f64, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Commands whose new joins get a short crossfade ([`crate::clean_cut::FADE_FRAMES`]) after the snap.
const FADED: &[&str] = &[
    "sequence.rippleDelete",
    "transcript.removePauses",
    "transcript.removeFillers",
    "sequence.cutList",
    "sequence.fromTranscript",
    "footage.roughCut",
    "episode.make",
    "sequence.tighten",
    "timeline.trim",
    "sequence.reorderRanges",
];

/// The one-call builders: every join they make is planned in the sound (fillers only where clean), so the
/// reply says the joins are final. Not `sequence.cutList`: a stutter cut across fused words has no clean point.
const BUILDERS: &[&str] = &["sequence.fromTranscript", "footage.roughCut", "episode.make"];

/// Commands that attach transcripts: the analysis of those items is made right away.
const IMPORTS: &[&str] = &["transcript.import", "transcript.set"];

const FILLER_WORDS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "hm", "mhm", "mhmm", "mm", "like", "so", "you", "know"];

/// A join: (left item, left source out, right item, right source in), centiseconds.
pub(crate) type Key = (u64, i64, u64, i64);

/// One clip on the spoken track (seconds).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seg {
    pub start: f64,
    pub end: f64,
    pub item: u64,
    pub src_in: f64,
    /// Playback speed (source seconds per timeline second).
    pub speed: f64,
}

impl Seg {
    fn src_out(&self) -> f64 {
        self.src_in + (self.end - self.start) * self.speed
    }
}

// ------------------------------------------------------------------ rows of an edit list

fn num(r: &[Value], i: usize) -> f64 {
    r.get(i).and_then(Value::as_f64).unwrap_or(0.0)
}

fn opts(r: &[Value]) -> Option<&Map<String, Value>> {
    r.iter().skip(5).rev().find_map(Value::as_object)
}

fn speed(r: &[Value]) -> f64 {
    opts(r).and_then(|o| o.get("speed")).and_then(Value::as_f64).filter(|x| *x > 0.0).unwrap_or(1.0)
}

fn off(r: &[Value]) -> bool {
    opts(r).and_then(|o| o.get("off")).and_then(Value::as_bool).unwrap_or(false)
}

/// A video row that also stands for its linked audio clip.
fn carries_sound(r: &[Value]) -> bool {
    r.get(5).and_then(Value::as_str).is_some_and(|l| l.starts_with('A'))
}

fn seg(r: &[Value]) -> Seg {
    Seg { start: num(r, 0), end: num(r, 1), item: r.get(2).and_then(Value::as_u64).unwrap_or(0), src_in: num(r, 3), speed: speed(r) }
}

fn rows(v: &Value) -> Vec<&Vec<Value>> {
    v.as_array().into_iter().flatten().filter_map(Value::as_array).collect()
}

/// Every join on every track (adjacent clips that are not a through edit), and every run's first in and
/// last out (a clip with no clip right before / after it).
pub(crate) fn join_keys(list: &Value) -> HashSet<Key> {
    let mut out = HashSet::new();
    for (_, t) in list.get("tracks").and_then(Value::as_object).into_iter().flatten() {
        let mut segs: Vec<Seg> = rows(t).into_iter().filter(|r| !off(r)).map(|r| seg(r)).collect();
        segs.sort_by(|a, b| a.start.total_cmp(&b.start));
        for w in segs.windows(2) {
            if let [a, b] = w {
                out.insert(key(a, b));
            }
        }
        for (k, (head, tail)) in run_edges(&segs).into_iter().enumerate() {
            if head {
                out.insert(head_key(&segs[k]));
            }
            if tail {
                out.insert(tail_key(&segs[k]));
            }
        }
    }
    out
}

fn key(a: &Seg, b: &Seg) -> Key {
    (a.item, (a.src_out() * 100.0).round() as i64, b.item, (b.src_in * 100.0).round() as i64)
}
fn head_key(b: &Seg) -> Key {
    (0, -1, b.item, (b.src_in * 100.0).round() as i64)
}
fn tail_key(a: &Seg) -> Key {
    (a.item, (a.src_out() * 100.0).round() as i64, 0, -1)
}

/// Per clip (sorted by start): (first in of a run, last out of a run): nothing ends where it starts /
/// nothing starts where it ends.
fn run_edges(segs: &[Seg]) -> Vec<(bool, bool)> {
    let touch = |a: f64, b: f64| (a - b).abs() <= 0.02;
    segs.iter()
        .map(|c| (!segs.iter().any(|o| touch(o.end, c.start) && o.start < c.start), !segs.iter().any(|o| touch(o.start, c.end) && o.end > c.end)))
        .collect()
}

// ------------------------------------------------------------------ one join

struct Side<'a> {
    a: &'a Analysis,
    q: Vec<[f64; 2]>,
}

impl<'a> Side<'a> {
    fn new(a: &'a Analysis) -> Self {
        Side { a, q: a.quiet.iter().copied().filter(|q| q[1] - q[0] >= 0.04).collect() }
    }

    fn word(&self, i: usize) -> Option<&audio_analysis::AWord> {
        self.a.words.get(i)
    }

    /// Last word whose middle is inside `[t0, t1)`.
    fn last_kept(&self, t0: f64, t1: f64) -> Option<usize> {
        let mut best = None;
        for (i, w) in self.a.words.iter().enumerate() {
            if w.0 > t1 {
                break;
            }
            let mid = (w.0 + w.1) / 2.0;
            if t0 <= mid && mid < t1 {
                best = Some(i);
            }
        }
        best
    }

    fn first_kept(&self, t0: f64, t1: f64) -> Option<usize> {
        for (i, w) in self.a.words.iter().enumerate() {
            if w.0 > t1 {
                return None;
            }
            let mid = (w.0 + w.1) / 2.0;
            if t0 <= mid && mid < t1 {
                return Some(i);
            }
        }
        None
    }

    fn events(&self, kind: &str, t0: f64, t1: f64) -> Vec<(f64, f64)> {
        self.a.events.iter().filter(|e| e.0 == kind && e.2 > t0 && e.1 < t1).map(|e| (e.1, e.2)).collect()
    }

    /// First quiet run overlapping `[lo, hi]`, clipped to it.
    fn quiet_first(&self, lo: f64, hi: f64) -> Option<[f64; 2]> {
        for q in &self.q {
            if q[1] > lo + 0.01 && q[0] < hi {
                return Some([q[0].max(lo), q[1].min(hi)]);
            }
            if q[0] >= hi {
                return None;
            }
        }
        None
    }

    fn quiet_last(&self, lo: f64, hi: f64) -> Option<[f64; 2]> {
        last_in(&self.q, lo, hi)
    }

    /// Fast run-on speech: the transcript's word edges there run up to ~150 ms late, so the real gap
    /// between two joined words sits before those edges and is often only a short dip (20-40 ms). The
    /// last quiet run of any length in `[lo, hi]`, clipped to it.
    fn dip_last(&self, lo: f64, hi: f64) -> Option<[f64; 2]> {
        last_in(&self.a.quiet, lo, hi)
    }

    /// The target pause after word `wi` and the longest pause left alone.
    fn pause(&self, wi: usize) -> (f64, f64) {
        let (med, p90) = self.word(wi).map_or((0.3, 1.0), |w| self.a.pause(w.3));
        // at most 0.45 s: a join never gets a pause back that a "no pauses over half a second" note took out
        (med.clamp(0.15, MAX_JOIN_PAUSE), p90.max(0.9))
    }
}

/// How far before a joined word edge the real gap is looked for (see [`Side::dip_last`]).
const LATE_EDGE: f64 = 0.15;

/// Source time `t` of `item` is in the real gap between two joined words whose transcript edge runs late: inside
/// a word, at most [`LATE_EDGE`] before its (transcript) end, at a quiet dip of the sound. Where the snap puts such
/// cuts; checks that only read the transcript call it a mid-word cut.
pub(crate) fn in_late_gap(s: &Session, item: ItemId, t: f64) -> bool {
    let Some(an) = audio_analysis::cached_for_item(s, item) else { return false };
    let late = an.words.iter().any(|w| w.6 && w.0 < t && t < w.1 && w.1 - t <= LATE_EDGE + 0.01);
    late && an.quiet.iter().any(|q| q[0] - 0.03 <= t && t <= q[1] + 0.03)
}

/// Source time `t` of `item` is a clean cut the sound measured, though a padded transcript word spans it: inside a
/// pause (>= 0.12 s of quiet), or on a removed filler's own cut point (`lo` for a clip's out, `ro` for its in).
/// Where the builders and the snap put cuts; checks that only read the transcript call them mid-word cuts.
pub(crate) fn measured_clean(s: &Session, item: ItemId, t: f64, is_in: bool) -> bool {
    let Some(an) = audio_analysis::cached_for_item(s, item) else { return false };
    an.quiet.iter().any(|q| q[1] - q[0] >= 0.12 && q[0] - 0.02 <= t && t <= q[1] + 0.02)
        || an.filler_cuts.iter().any(|f| f.keep.is_empty() && ((if is_in { f.ro } else { f.lo }) - t).abs() <= 0.02)
}

/// Last run overlapping `[lo, hi]` by more than 10 ms, clipped to it.
fn last_in(runs: &[[f64; 2]], lo: f64, hi: f64) -> Option<[f64; 2]> {
    let mut best = None;
    for q in runs {
        if q[0] >= hi {
            break;
        }
        if q[1] > lo + 0.01 {
            best = Some([q[0].max(lo), q[1].min(hi)]);
        }
    }
    best
}

fn is_filler(text: &str) -> bool {
    let t: String = text.chars().flat_map(char::to_lowercase).filter(char::is_ascii_lowercase).collect();
    FILLER_WORDS.contains(&t.as_str())
}

/// A time inside a word (not within 20 ms of its edges): the word's nearer edge.
fn word_edge(an: &Analysis, t: f64) -> Option<f64> {
    an.words.iter().find(|w| w.0 + 0.02 < t && t < w.1 - 0.02).map(|w| if t - w.0 < w.1 - t { w.0 } else { w.1 })
}

fn inside(t: f64, q: [f64; 2]) -> bool {
    q[0] - 0.02 <= t && t <= q[1] + 0.02
}

// ------------------------------------------------------------------ the dip between two joined words

/// The 10 ms levels of an item's sound over a source window: `(item, t0, t1) -> (start of the first frame, levels)`
/// ([`audio_analysis::levels_window`]). None: unknown (the snap then works from the analysis alone, as before).
pub(crate) type Levels<'a> = &'a dyn Fn(u64, f64, f64) -> Option<(f64, Vec<f32>)>;

/// No levels: the analysis alone.
#[cfg(test)]
pub(crate) fn no_levels(_: u64, _: f64, _: f64) -> Option<(f64, Vec<f32>)> {
    None
}

/// How far a cut in a measured dip stays from a kept word's transcript middle (the sequence transcript shows a word
/// whose middle is inside its clip; whole-frame rounding moves an edge up to half a frame).
const WORD_MID_MARGIN: f64 = 0.02;

/// How deep a dip between two words is, below the loudest sound around it (dB)...
const DIP_BELOW_PEAK: f64 = 12.0;
/// ...and below the voice's median level (dB). A dip later than a word's transcript onset needs
/// [`DIP_INSIDE_BELOW_VOICE`] and three frames: the closure of a stop consonant inside the word is shallower and shorter.
const DIP_BELOW_VOICE: f64 = 10.0;
const DIP_INSIDE_BELOW_VOICE: f64 = 15.0;

/// Runs of at least `min` frames at or under `thr` dB: `(start, end, quietest level)`, seconds / dB.
fn low_runs(w: &(f64, Vec<f32>), thr: f64, min: usize) -> Vec<(f64, f64, f64)> {
    let (t0, e) = (w.0, &w.1);
    let mut out = Vec::new();
    let mut k = 0;
    while k < e.len() {
        if f64::from(e[k]) > thr {
            k += 1;
            continue;
        }
        let a = k;
        let mut best = a;
        while k < e.len() && f64::from(e[k]) <= thr {
            if e[k] < e[best] {
                best = k;
            }
            k += 1;
        }
        if k - a >= min {
            let t = |i: usize| t0 + i as f64 * 0.01;
            out.push((t(a), t(k), f64::from(e[best])));
        }
    }
    out
}

/// The dip thresholds around `[lo, hi]` of window `w`: (dip, dip inside a word); None when the window has no sound.
fn dip_levels(w: &(f64, Vec<f32>), an: &Analysis, lo: f64, hi: f64) -> Option<(f64, f64)> {
    let peak = w.1.iter().enumerate().filter(|(i, _)| (lo..=hi).contains(&(w.0 + *i as f64 * 0.01))).map(|(_, x)| f64::from(*x)).fold(f64::MIN, f64::max);
    if peak == f64::MIN {
        return None;
    }
    let voice = if an.levels.voice_db < 0.0 { an.levels.voice_db } else { peak };
    let thr = (peak - DIP_BELOW_PEAK).min(voice - DIP_BELOW_VOICE);
    Some((thr, thr.min(voice - DIP_INSIDE_BELOW_VOICE)))
}

/// The real gap before kept word `wr` where no quiet run is near its transcript onset (built-in transcripts run
/// up to ~0.2 s late or early on joined words): a measured dip in the sound, `[t, t]` at its last frame (the cut
/// throws the dip's quiet away and opens on the onset). The deepest dip from the second half of the dropped word
/// before it (`pr`) up to the onset; else a longer, deeper gap within 0.15 s after the onset (the transcript's onset
/// ran early). None: no dip. Where the dip reaches back before the word's transcript middle, the cut goes there
/// instead (still in the dip): the kept word then reads as kept (find, captions), so no one hunts for a word the sound
/// still has.
fn onset_dip(lv: Levels, item: u64, an: &Analysis, wr: &audio_analysis::AWord, pr: Option<&audio_analysis::AWord>) -> Option<[f64; 2]> {
    let lo = pr.map_or(wr.0 - 0.3, |p| (p.0 + 0.6 * (p.1 - p.0)).max(wr.0 - 0.3)).max(0.0);
    let hi = wr.0 + 0.15;
    let w = lv(item, lo - 0.02, hi + 0.1)?;
    let (thr, strict) = dip_levels(&w, an, lo, hi)?;
    let at = |r: (f64, f64, f64)| {
        let m = (wr.0 + wr.1) / 2.0 - WORD_MID_MARGIN;
        let t = if m >= r.0 { (r.1 - 0.01).min(m) } else { r.1 - 0.01 };
        [t, t]
    };
    let before = low_runs(&w, thr, 2).into_iter().filter(|r| r.1 > lo + 0.01 && r.0 <= wr.0 + 0.03).min_by(|a, b| a.2.total_cmp(&b.2));
    // a dip after the word's onset (the transcript ran early) starts inside the word: one past its end is the gap after
    // a short word ("this" in "this is"), and opening there drops the whole word
    before.or_else(|| low_runs(&w, strict, 3).into_iter().find(|r| r.0 > wr.0 + 0.03 && r.0 < hi && r.0 < wr.1)).map(at)
}

/// Mirror of [`onset_dip`] for a kept word's end (`wl`, the dropped word after it `nl`): the deepest dip from the
/// word's transcript end into the first half of `nl`, cut at its first frame; else a longer, deeper gap within 0.15 s
/// before the end (the end ran late). Where the dip reaches past the word's transcript middle, the cut goes there.
fn tail_dip(lv: Levels, item: u64, an: &Analysis, wl: &audio_analysis::AWord, nl: Option<&audio_analysis::AWord>) -> Option<[f64; 2]> {
    let hi = nl.map_or(wl.1 + 0.3, |n| (n.1 - 0.6 * (n.1 - n.0)).min(wl.1 + 0.3));
    let lo = (wl.1 - 0.15).max(0.0);
    let w = lv(item, lo - 0.1, hi + 0.02)?;
    let (thr, strict) = dip_levels(&w, an, lo, hi)?;
    let at = |r: (f64, f64, f64)| {
        let m = (wl.0 + wl.1) / 2.0 + WORD_MID_MARGIN;
        let t = if m <= r.1 { (r.0 + 0.01).max(m) } else { r.0 + 0.01 };
        [t, t]
    };
    let after = low_runs(&w, thr, 2).into_iter().filter(|r| r.0 < hi - 0.01 && r.1 >= wl.1 - 0.03).min_by(|a, b| a.2.total_cmp(&b.2));
    after.or_else(|| low_runs(&w, strict, 3).into_iter().rev().find(|r| r.1 < wl.1 - 0.03 && r.1 > lo && r.1 > wl.0)).map(at)
}

/// The cut at source `t` of `item` runs into sound (measured): the 20 ms kept next to it and the 30 ms thrown away
/// past it both sound, with no dip of 10 dB between them (the cut lab scorecard's clipped-word rule), in the file and
/// in the room around it ([`crate::cut_check::heard_in_room`]). `kept_after`: the clip plays from `t` on (a clip's
/// in), else up to `t` (its out). False when the sound or analysis is unknown.
pub(crate) fn cut_in_sound(s: &Session, item: ItemId, t: f64, kept_after: bool) -> bool {
    let Some(an) = audio_analysis::cached_for_item(s, item) else { return false };
    let Some(w) = audio_analysis::levels_window(s, item, t - 0.05, t + 0.05) else { return false };
    sounds_at(&w, &an, t, kept_after) && crate::cut_check::heard_in_room(&|a, b| audio_analysis::levels_window(s, item, a, b), t, kept_after)
}

/// [`cut_in_sound`] on levels already read (`w`, 10 ms frames covering `t` +-50 ms).
pub(crate) fn sounds_at(w: &(f64, Vec<f32>), an: &Analysis, t: f64, kept_after: bool) -> bool {
    let sound = (an.levels.floor_db + 15.0).max(an.levels.voice_db - 25.0);
    let span = |t0: f64, t1: f64| -> Vec<f64> {
        w.1.iter()
            .enumerate()
            .filter(|(i, _)| {
                let m = w.0 + *i as f64 * 0.01 + 0.005;
                t0 <= m && m < t1
            })
            .map(|(_, x)| f64::from(*x))
            .collect()
    };
    let (k, d) = if kept_after { (span(t, t + 0.02), span(t - 0.03, t)) } else { (span(t - 0.02, t), span(t, t + 0.03)) };
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let both: Vec<f64> = k.iter().chain(&d).copied().collect();
    let (lo, hi) = both.iter().fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(*x), b.max(*x)));
    !k.is_empty() && !d.is_empty() && mean(&k) > sound && mean(&d) > sound && lo > hi - 10.0
}

/// The 30 ms an edge at `t` throws away sounds (mean above the sound threshold): a cut into a word's onset (an in)
/// or its tail (an out), even where [`sounds_at`] sees a dip across the edge.
fn drops_sound(w: &(f64, Vec<f32>), an: &Analysis, t: f64, kept_after: bool) -> bool {
    let sound = (an.levels.floor_db + 15.0).max(an.levels.voice_db - 25.0);
    let (t0, t1) = if kept_after { (t - 0.03, t) } else { (t, t + 0.03) };
    let v: Vec<f64> = w.1.iter().enumerate().filter(|(i, _)| (t0..t1).contains(&(w.0 + *i as f64 * 0.01 + 0.005))).map(|(_, x)| f64::from(*x)).collect();
    !v.is_empty() && v.iter().sum::<f64>() / v.len() as f64 > sound
}

/// How far the physics guard moves an edge left inside sound.
const GUARD_REACH: f64 = 0.4;

/// Physics guard for one cut edge at source `t` of `item` (`kept_after`: a clip's in): when the cut runs into sound
/// (measured, [`sounds_at`]), the nearest point within [`GUARD_REACH`], in steps of `step` source seconds (whole
/// frames) and inside `[lo, hi]`, where the sound measures clean, and what the move adds or drops holds no transcript
/// word but fillers (a word's middle decides). See [`Guard`].
pub(crate) fn guard_edge(lv: Levels, item: u64, an: &Analysis, t: f64, kept_after: bool, step: f64, lo: f64, hi: f64) -> Guard {
    let Some(w) = lv(item, t - GUARD_REACH - 0.06, t + GUARD_REACH + 0.06) else { return Guard::Unknown };
    if !sounds_at(&w, an, t, kept_after) {
        return Guard::Clean(t);
    }
    let step = if step > 0.004 { step } else { 0.01 };
    let n = (GUARD_REACH / step).ceil() as i64;
    let only_fillers = |a: f64, b: f64| an.words.iter().filter(|x| (a..b).contains(&((x.0 + x.1) / 2.0))).all(|x| crate::clean_cut::is_sound_filler(&x.2));
    for k in 1..=n {
        for c in [t - k as f64 * step, t + k as f64 * step] {
            if c < lo || c > hi || !only_fillers(c.min(t), c.max(t)) {
                continue;
            }
            // a new edge also leaves the sound it drops behind it: never a few ms into a word's onset or tail
            if !sounds_at(&w, an, c, kept_after) && !drops_sound(&w, an, c, kept_after) {
                return Guard::Clean(c);
            }
        }
    }
    Guard::Rough
}

/// What [`guard_edge`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Guard {
    /// The sound is not known here (no media, no analysis): nothing measured.
    Unknown,
    /// The edge cuts clean at this source time (the same time when it already did).
    Clean(f64),
    /// No clean point within reach without adding or dropping a word: a word runs into a word.
    Rough,
}

/// Why a join stayed rough: no quiet and no dip on one side, the cut runs from sound into sound.
const ROUGH: &str = "no gap in the sound: word runs into word (abrupt, can clip a word); move the cut to a pause";

/// A run's first in (`r` has nothing right before it): seconds taken off its in (earlier in the source;
/// negative = later), so it opens in the quiet before the first kept word's onset (and its breath), never
/// inside a word. 0 when it already opens in quiet.
#[cfg(test)]
pub(crate) fn plan_head(r: &Seg, ra: &Analysis) -> (f64, Vec<&'static str>) {
    plan_head_lv(r, ra, &no_levels)
}

/// [`plan_head`] that also looks for the dip in the sound before the first kept word (`lv`) when no quiet is near.
pub(crate) fn plan_head_lv(r: &Seg, ra: &Analysis, lv: Levels) -> (f64, Vec<&'static str>) {
    let b = Side::new(ra);
    let i = r.src_in;
    let Some(ri) = b.first_kept(i, r.src_out()) else { return (0.0, vec![]) };
    let Some(wr) = b.word(ri) else { return (0.0, vec![]) };
    let pr = ri.checked_sub(1).and_then(|k| b.word(k));
    let mut hi = wr.0 + 0.03;
    for (e0, _) in b.events("breath", wr.0 - 0.4, wr.0).into_iter().chain(b.events("laugh", wr.0 - 0.6, wr.0)) {
        if pr.is_none_or(|p| e0 > p.1) {
            hi = hi.min(e0);
        }
    }
    // never further back than HEAD_REACH before the word: with no word before it in the transcript (the start of a
    // recording, a transcript of part of it) the last quiet can be any distance away (32 s in a noisy kitchen)
    let lo = pr.map_or(0.0, |p| p.1 - 0.03).max(wr.0 - HEAD_REACH);
    match if hi > lo { b.quiet_last(lo, hi) } else { None } {
        Some(q) if inside(i, q) => (0.0, vec![]),
        Some(q) => (i - (q[1] - 0.05f64.min((q[1] - q[0]) / 2.0)), vec!["first in"]),
        None => match onset_dip(lv, r.item, ra, wr, pr) {
            Some(q) => (i - q[0], vec!["first in", "measured dip"]),
            None => word_edge(ra, i).map_or((0.0, vec![]), |e| (i - e, vec!["first in", "to word edge"])),
        },
    }
}

/// How far before its first kept word a run's first in may open.
const HEAD_REACH: f64 = 1.0;

/// The kept range a builder placed that ends (`end`) or starts at source time `t` of `item`.
fn range_at(item: u64, t: f64, end: bool) -> Option<(u64, f64, f64, bool)> {
    RANGES.with(|r| r.borrow().iter().copied().find(|x| x.0 == item && ((if end { x.2 } else { x.1 }) - t).abs() <= 0.02))
}

/// The latest source time a run's last out may land at when its range ends at `hi` (given in seconds): `hi`, or the
/// measured safe out of a kept word still sounding there (staying inside never chops a word).
fn out_limit(l: &Seg, la: &Analysis, hi: f64) -> f64 {
    let a = Side::new(la);
    a.last_kept(l.src_in, hi).and_then(|i| a.word(i)).map_or(hi, |w| hi.max(w.5))
}

/// The earliest source time a run's first in may open at when its range starts at `lo` (given in seconds): `lo`, or
/// the measured safe in of a kept word already sounding there.
fn in_limit(r: &Seg, ra: &Analysis, lo: f64) -> f64 {
    let b = Side::new(ra);
    b.first_kept(lo, r.src_out()).and_then(|i| b.word(i)).map_or(lo, |w| lo.min(w.4))
}

/// A run's last out (`l` has nothing right after it): seconds added to its out, so it ends in the quiet after
/// the last kept word's tail (and a laugh after it), with a little air, never inside a word. 0 when it already
/// ends in quiet. With no quiet near, the dip in the sound after the last kept word (`lv`, [`tail_dip`]).
pub(crate) fn plan_tail_lv(l: &Seg, la: &Analysis, lv: Levels) -> (f64, Vec<&'static str>) {
    let a = Side::new(la);
    let o = l.src_out();
    let Some(li) = a.last_kept(l.src_in, o) else { return (0.0, vec![]) };
    let Some(wl) = a.word(li) else { return (0.0, vec![]) };
    // after the word's measured tail (a dip inside the tail is still the word)
    let mut lo = wl.1.max(wl.5) - 0.03;
    for (_, e1) in a.events("laugh", wl.1 - 0.1, wl.1 + 0.6) {
        lo = lo.max(e1);
    }
    let hi = a.word(li + 1).map_or(la.duration, |n| n.0 + 0.03);
    match if hi > lo { a.quiet_first(lo, hi) } else { None } {
        Some(q) if inside(o, q) => (0.0, vec![]),
        Some(q) => (q[0] + 0.15f64.min((q[1] - q[0]) / 2.0) - o, vec!["last out"]),
        None => match tail_dip(lv, l.item, la, wl, a.word(li + 1)) {
            Some(q) => (q[0] - o, vec!["last out", "measured dip"]),
            None => word_edge(la, o).map_or((0.0, vec![]), |e| (e - o, vec!["last out", "to word edge"])),
        },
    }
}

/// The shortest quiet inside a word that counts as a real pause (a shorter one is the closure of a stop
/// consonant: a cut there takes the end of the word with it).
const FILLER_PAUSE: f64 = 0.1;

/// A dropped filler between two kept words of one take, where the transcript's edges swallow the quiet
/// around it (a transcriber that stretches each word over the silence after it): the side with no quiet in
/// its usual window takes the real pause (>= [`FILLER_PAUSE`]) inside the stretched word (left: after the
/// kept word's first 0.1 s; right: after the filler's start). Kept only when the sound between the two
/// quiet stretches is no longer than the filler itself (nothing of a kept word goes with it).
/// `win` = the usual windows' ends (left, right), `found` = the quiet already found there.
/// None: no such pauses, the filler stays.
fn filler_pauses(
    a: &Analysis,
    l: &Seg,
    r: &Seg,
    wl: &audio_analysis::AWord,
    win: (f64, f64),
    found: (Option<[f64; 2]>, Option<[f64; 2]>),
) -> Option<([f64; 2], [f64; 2])> {
    let (o, i) = (l.src_out(), r.src_in);
    if l.item != r.item || o >= i || i > o + 1.5 {
        return None;
    }
    let gap: Vec<&audio_analysis::AWord> = a.words.iter().filter(|w| w.1 > o + 0.02 && w.0 < i - 0.02).collect();
    if gap.is_empty() || !gap.iter().all(|w| is_filler(&w.2)) {
        return None;
    }
    let (first, last) = (gap.first()?, gap.last()?);
    let long: Vec<[f64; 2]> = a.quiet.iter().copied().filter(|q| q[1] - q[0] >= FILLER_PAUSE).collect();
    let clip = |q: &[f64; 2], lo: f64, hi: f64| Some([q[0].max(lo), q[1].min(hi)]).filter(|c| c[1] - c[0] >= 0.04);
    let ql = match found.0 {
        Some(q) => q,
        None => long.iter().filter(|q| q[1] > wl.0 + 0.1 && q[0] < win.0).find_map(|q| clip(q, wl.0 + 0.1, win.0))?,
    };
    let qr = match found.1 {
        Some(q) => q,
        None => long.iter().rev().filter(|q| q[0] < win.1 && q[1] > first.0 + 0.05).find_map(|q| clip(q, first.0 + 0.05, win.1))?,
    };
    let sound = qr[0] - ql[1];
    (sound > 0.05 && sound <= (last.1 - first.0) + 0.15).then_some((ql, qr))
}

/// `(dl, dr, why)`: seconds added to the left clip's out and taken off the right clip's in.
#[cfg(test)]
pub(crate) fn plan_join(l: &Seg, r: &Seg, la: &Analysis, ra: &Analysis) -> (f64, f64, Vec<&'static str>) {
    plan_join_lv(l, r, la, ra, &no_levels)
}

/// [`plan_join`] that also reads the sound (`lv`): a side with no quiet near the transcript's edge cuts in the
/// measured dip between the two words ([`onset_dip`], [`tail_dip`]); a side left with no quiet or dip gives the
/// join its air from the other side.
pub(crate) fn plan_join_lv(l: &Seg, r: &Seg, la: &Analysis, ra: &Analysis, lv: Levels) -> (f64, f64, Vec<&'static str>) {
    let o = l.src_out();
    let i = r.src_in;
    let (a, b) = (Side::new(la), Side::new(ra));
    let (Some(li), Some(ri)) = (a.last_kept(l.src_in, o), b.first_kept(i, r.src_out())) else { return (0.0, 0.0, vec![]) };
    let (Some(wl), Some(wr)) = (a.word(li), b.word(ri)) else { return (0.0, 0.0, vec![]) };
    let nl = a.word(li + 1);
    let pr = ri.checked_sub(1).and_then(|k| b.word(k));
    // left: from the kept word's end (past a laugh that follows it) to the next (dropped) word
    // (after the word's measured tail: a dip inside the tail is still the word)
    let mut lo_l = wl.1.max(wl.5) - 0.03;
    for (_, e1) in a.events("laugh", wl.1 - 0.1, wl.1 + 0.6) {
        lo_l = lo_l.max(e1);
    }
    let hi_l = nl.map_or(la.duration, |n| n.0 + 0.03);
    let mut ql = if hi_l > lo_l { a.quiet_first(lo_l, hi_l) } else { None };
    // right: from the previous (dropped) word to the kept word's onset (before its breath / laugh)
    let mut hi_r = wr.0 + 0.03;
    for (e0, _) in b.events("breath", wr.0 - 0.4, wr.0).into_iter().chain(b.events("laugh", wr.0 - 0.6, wr.0)) {
        if pr.is_none_or(|p| e0 > p.1) {
            hi_r = hi_r.min(e0);
        }
    }
    let lo_r = pr.map_or(0.0, |p| p.1 - 0.03);
    let mut qr = if hi_r > lo_r { b.quiet_last(lo_r, hi_r) } else { None };
    // joined words with no quiet between their edges (fast run-on speech): the edges run late, the real
    // gap is a short dip just before them (left: inside the kept word's last 150 ms; right: before the onset)
    // a cut in such a dip goes in its middle (it is too short to give air, and frames round the edge)
    let (mut late_l, mut late_r) = (false, false);
    if ql.is_none() && wl.6 {
        let lo = (wl.1 - LATE_EDGE).max(wl.0 + 0.05);
        ql = if hi_l > lo { a.dip_last(lo, hi_l) } else { None };
        late_l = ql.is_some();
    }
    if qr.is_none() && pr.is_some_and(|p| p.6) {
        let lo = (wr.0 - LATE_EDGE).min(lo_r);
        qr = if hi_r > lo { b.dip_last(lo, hi_r) } else { None };
        late_r = qr.is_some();
    }
    let mut filler_pause = false;
    if (ql.is_none() || qr.is_none())
        && let Some((fl, fr)) = filler_pauses(la, l, r, wl, (hi_l, hi_r), (ql, qr))
    {
        (ql, qr) = (Some(fl), Some(fr));
        (late_l, late_r) = (false, false);
        filler_pause = true;
    }
    // no quiet near the transcript's edge (a built-in transcript's edges run late or early on joined words):
    // the dip measured in the sound between the two words
    let mut dip = false;
    if qr.is_none()
        && let Some(q) = onset_dip(lv, r.item, ra, wr, pr)
    {
        (qr, late_r, dip) = (Some(q), true, true);
    }
    if ql.is_none()
        && let Some(q) = tail_dip(lv, l.item, la, wl, nl)
    {
        (ql, late_l, dip) = (Some(q), true, true);
    }
    let late = late_l || late_r;
    let mid = |q: [f64; 2]| (q[0] + q[1]) / 2.0;
    let (Some(ql), Some(qr)) = (ql, qr) else {
        if l.item == r.item && o < i && i <= o + 1.5 {
            // a dropped filler word is put back; an untranscribed sound between two words (a cut pause) stays out
            let gap: Vec<_> = la.words.iter().filter(|w| w.1 > o + 0.02 && w.0 < i - 0.02).collect();
            if !gap.is_empty() && gap.iter().all(|w| is_filler(&w.2)) {
                return (i - o, 0.0, vec!["fused filler/noise put back"]);
            }
        }
        let (mut dl, mut dr) = (0.0, 0.0);
        let mut why = vec!["fused"];
        if late {
            why.push(if dip { "measured dip" } else { "late word edge" });
        }
        match ql {
            Some(q) if late_l => dl = mid(q) - o,
            Some(q) if !inside(o, q) => dl = q[0] + 0.03f64.min((q[1] - q[0]) / 2.0) - o,
            Some(_) => {}
            // no quiet in running speech: at least never cut inside a word
            None => {
                if let Some(e) = word_edge(la, o) {
                    dl = e - o;
                    why.push("to word edge");
                }
            }
        }
        match qr {
            Some(q) if late_r => dr = i - mid(q),
            Some(q) if !inside(i, q) => dr = i - (q[1] - 0.03f64.min((q[1] - q[0]) / 2.0)),
            Some(_) => {}
            None => {
                if let Some(e) = word_edge(ra, i) {
                    dr = i - e;
                    why.push("to word edge");
                }
            }
        }
        // the other side runs straight into sound: the join's air comes from the quiet side alone (it stays clear of
        // the sound past the quiet by half a crossfade plus a frame's rounding)
        if !NO_AIR.with(std::cell::Cell::get) {
            let target = a.pause(li).0;
            if let Some(q) = ql.filter(|_| !late_l && qr.is_none()) {
                let want = (q[0] + target).min(q[1] - 0.07);
                if want > o + dl + 0.01 {
                    dl = want - o;
                    why.push("pause+");
                }
            }
            if let Some(q) = qr.filter(|_| !late_r && ql.is_none()) {
                let want = (q[1] - target).max(q[0] + 0.07);
                if want < i - dr - 0.01 {
                    dr = i - want;
                    why.push("pause+");
                }
            }
        }
        return (dl, dr, why);
    };
    let mut why = if dip {
        vec!["measured dip"]
    } else if late {
        vec!["late word edge"]
    } else {
        Vec::new()
    };
    if filler_pause {
        why.push("filler cut in its pauses");
    }
    let mut new_o = if late_l {
        mid(ql)
    } else if inside(o, ql) {
        o
    } else {
        ql[0] + 0.05f64.min((ql[1] - ql[0]) / 2.0)
    };
    let mut new_i = if late_r {
        mid(qr)
    } else if inside(i, qr) {
        i
    } else {
        qr[1] - 0.05f64.min((qr[1] - qr[0]) / 2.0)
    };
    if new_o != o {
        why.push(if new_o > o { "tail" } else { "out to quiet" });
    }
    if new_i != i {
        why.push(if new_i < i { "onset/breath" } else { "in to quiet" });
    }
    let (target, p90) = a.pause(li);
    let heard = (new_o - ql[0]) + (qr[1] - new_i);
    if heard < 0.5 * target && !NO_AIR.with(std::cell::Cell::get) {
        let need = target - heard;
        let add_l = if late_l { 0.0 } else { need.min(ql[1] - 0.01 - new_o).max(0.0) };
        let add_r = if late_r { 0.0 } else { (need - add_l).min(new_i - qr[0] - 0.01).max(0.0) };
        if add_l + add_r > 0.01 {
            new_o += add_l;
            new_i -= add_r;
            why.push("pause+");
        }
    } else if heard > (1.2 * p90).max(1.0) {
        let cut = heard - target;
        let cr = cut.min(qr[1] - 0.01 - new_i).max(0.0);
        let cl = (cut - cr).min(new_o - ql[0] - 0.01).max(0.0);
        new_i += cr;
        new_o -= cl;
        why.push("pause-");
    }
    // a move never takes sound the transcript has no words for (the other person, a dropped word) with it:
    // the cut is put back instead (what it removed is fused to that sound)
    let loud = |t0: f64, t1: f64| la.untranscribed.iter().map(|q| (q[1].min(t1) - q[0].max(t0)).max(0.0)).sum::<f64>();
    if l.item == r.item && o < i && loud(new_o, o) + loud(i, new_i) >= UNTRANSCRIBED_KEPT {
        return (i - o, 0.0, vec![KEPT_SOUND]);
    }
    (new_o - o, i - new_i, why)
}

/// Seconds of loud untranscribed sound a snap move may not take with it.
const UNTRANSCRIBED_KEPT: f64 = 0.2;
const KEPT_SOUND: &str = "put back: a clean cut would take untranscribed speech";

// ------------------------------------------------------------------ a whole edit list

/// What a snap did.
#[derive(Debug, Default)]
pub(crate) struct Report {
    /// New joins checked, joins moved, why (counts).
    pub cuts: usize,
    pub moved: usize,
    /// New run edges (first in / last out) moved.
    pub edges: usize,
    pub why: BTreeMap<&'static str, usize>,
    pub duration: (f64, f64),
    /// Timeline seconds the moved joins gave back (put-back fillers, air added) minus what they took:
    /// a command's own "removed" total is off by this much.
    pub joins_added: f64,
    /// Dropped fillers put back (fused to the speech, no quiet to cut in): `{text, source: [in, out], why}`.
    pub left_in: Vec<Value>,
    /// Range edges that landed outside a range given in seconds (only to keep a word whole):
    /// `{range: [item, start, end], edge, at, why}`.
    pub range_edges: Vec<Value>,
    /// Joins left with no clean point in the sound (no quiet, no dip on a side): their timeline seconds after the snap.
    pub rough: Vec<Value>,
}

/// Notes a range edge that lands outside its range (given in seconds): only ever to keep a word whole.
fn outside(report: &mut Report, r: (u64, f64, f64, bool), edge: &str, at: f64) {
    let past = if edge == "end" { at - r.2 } else { r.1 - at };
    if past > 0.001 {
        let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
        report.range_edges.push(json!({"range": [r.0, r3(r.1), r3(r.2)], "edge": edge, "at": r3(at),
            "why": format!("{} s past the range: a kept word still sounds there (kept whole, never chopped)", r3(past))}));
    }
}

/// The edit list's tracks with every new join on the spoken track moved to a clean point (None:
/// nothing to move). `an` gives each item's analysis; joins in `skip` stay.
#[cfg(test)]
pub(crate) fn snap_list(list: &Value, an: &dyn Fn(u64) -> Option<Arc<Analysis>>, skip: &HashSet<Key>) -> (Option<Map<String, Value>>, Report) {
    snap_list_lv(list, an, &no_levels, skip)
}

/// [`snap_list`] reading the sound around cuts with no quiet near them (`lv`, [`Levels`]).
pub(crate) fn snap_list_lv(list: &Value, an: &dyn Fn(u64) -> Option<Arc<Analysis>>, lv: Levels, skip: &HashSet<Key>) -> (Option<Map<String, Value>>, Report) {
    let mut report = Report::default();
    let Some(tracks) = list.get("tracks").and_then(Value::as_object) else { return (None, report) };
    let mut memo: HashMap<u64, Option<Arc<Analysis>>> = HashMap::new();
    let mut get = |item: u64| memo.entry(item).or_insert_with(|| an(item)).clone();
    let spoken = |name: &str, r: &[Value]| !off(r) && (name.starts_with('A') || carries_sound(r));
    // the spoken track: the sound track (or picture rows carrying sound) with most analysed seconds
    let mut best: Option<(&String, f64)> = None;
    for (name, t) in tracks {
        let secs: f64 = rows(t).into_iter().filter(|r| spoken(name, r)).map(|r| seg(r)).filter(|s| get(s.item).is_some()).map(|s| s.end - s.start).sum();
        if secs > 0.0 && best.is_none_or(|(_, b)| secs > b) {
            best = Some((name, secs));
        }
    }
    let Some((ref_name, _)) = best else { return (None, report) };
    let mut ref_rows: Vec<&Vec<Value>> = tracks.get(ref_name).map(rows).unwrap_or_default().into_iter().filter(|r| spoken(ref_name, r)).collect();
    ref_rows.sort_by(|a, b| num(a, 0).total_cmp(&num(b, 0)));
    let segs: Vec<Seg> = ref_rows.iter().map(|r| seg(r)).collect();
    // moves are whole frames: a clip's edges sit on frames while its source in does not, so a part-frame
    // move comes back as a sliver (a few ms skipped or played twice) at the next join after rounding
    let fps = list.get("fps").and_then(Value::as_f64).filter(|f| f.is_finite() && *f > 0.0);
    let one = fps.map_or(0.0, |f| 1.0 / f);
    let frames = |x: f64| fps.map_or(x, |f| (x * f).round() / f);
    let floor_frames = |x: f64| fps.map_or(x, |f| (x * f + 1e-6).floor() / f);
    // boundaries: (T, dl, dr)
    let mut bounds: Vec<(f64, f64, f64)> = Vec::new();
    // joins left rough (timeline seconds before the snap)
    let mut rough_at: Vec<f64> = Vec::new();
    for k in 0..segs.len().saturating_sub(1) {
        let (a, b) = (segs[k], segs[k + 1]);
        if (a.end - b.start).abs() > 0.02 {
            continue;
        }
        if a.item == b.item && (a.src_out() - b.src_in).abs() < 0.02 {
            continue; // a through edit, not a cut
        }
        if skip.contains(&key(&a, &b)) {
            continue;
        }
        // placed by the clean-cut rules: already clean
        let planned = PLANNED.with(|m| {
            m.borrow().iter().any(|(item, o, i)| *item == a.item && a.item == b.item && (o - a.src_out()).abs() < 0.004 && (i - b.src_in).abs() < 0.004)
        });
        let (Some(la), Some(ra)) = (get(a.item), get(b.item)) else { continue };
        // where one source, or one range given in seconds, meets the next: a run's last out and the next run's first
        // in, each kept inside its range, not a cut inside one take (that adds air past the range or reaches back
        // before it, into speech the transcript may not even have)
        let (end_a, start_b) = (range_at(a.item, a.src_out(), true), range_at(b.item, b.src_in, false));
        let boundary = a.item != b.item || end_a.is_some_and(|r| r.3) || start_b.is_some_and(|r| r.3);
        // (a join the clean-cut rules placed is not planned again; the physics guard below still measures it)
        let (mut dl, mut dr, mut why) = if planned {
            (0.0, 0.0, vec![])
        } else if boundary {
            report.edges += 1;
            let (dl, mut why) = plan_tail_lv(&a, &la, lv);
            let (dr, w2) = plan_head_lv(&b, &ra, lv);
            why.extend(w2);
            (dl.max(-(a.src_out() - a.src_in) / 2.0), dr.min(b.src_in).max(-(b.src_out() - b.src_in) / 2.0), why)
        } else {
            report.cuts += 1;
            plan_join_lv(&a, &b, &la, &ra, lv)
        };
        let fused = why.contains(&"fused") && !why.contains(&"fused filler/noise put back");
        let lim_l = end_a.filter(|r| r.3).map(|r| (r, out_limit(&a, &la, r.2) - a.src_out()));
        let lim_r = start_b.filter(|r| r.3).map(|r| (r, b.src_in - in_limit(&b, &ra, r.1)));
        if let Some((_, m)) = lim_l {
            dl = dl.min(m);
        }
        if let Some((_, m)) = lim_r {
            dr = dr.min(m);
        }
        // never play material twice: on one source the left out stays before the right in
        // (2 ms of slack: rows carry milliseconds, whole frames do not)
        let twice = |dl: f64, dr: f64| a.item == b.item && b.src_in > a.src_in && a.src_out() + dl > b.src_in - dr + 0.002;
        if twice(dl, dr) {
            let mid = (a.src_out() + b.src_in) / 2.0;
            dl = (mid - a.src_out()).max(0.0);
            dr = (b.src_in - mid).max(0.0);
        }
        dr = dr.min(b.src_in);
        // source seconds -> whole timeline frames (sped clips); rounding never plays material twice
        let (mut tl, mut tr) = (frames(dl / a.speed), frames(dr / b.speed));
        for _ in 0..2 {
            if twice(tl * a.speed, tr * b.speed) || tr * b.speed > b.src_in + 0.002 {
                if tl >= tr { tl -= one } else { tr -= one }
            }
        }
        // a range given in seconds: whole frames rounded inward
        if let Some((_, m)) = lim_l
            && tl * a.speed > m + 0.001
        {
            tl = floor_frames(m / a.speed);
        }
        if let Some((_, m)) = lim_r
            && tr * b.speed > m + 0.001
        {
            tr = floor_frames(m / b.speed);
        }
        // physics: an edge still inside sound moves (whole frames) to the nearest clean point that adds or drops no
        // word; with none, the join is rough (reported, a craft call); with no sound to read, the planner's word
        let same = a.item == b.item && b.src_in > a.src_in;
        let (o_new, i_new) = (a.src_out() + tl * a.speed, b.src_in - tr * b.speed);
        let o_hi = lim_l.map_or(f64::INFINITY, |(_, m)| a.src_out() + m).min(if same { i_new - 0.002 } else { f64::INFINITY }).min(la.duration.max(o_new));
        // (never leaving a clip shorter than a sliver, 0.15 s)
        let go = guard_edge(lv, a.item, &la, o_new, false, one * a.speed, (a.src_in + (o_new - a.src_in) / 2.0).max(a.src_in + 0.15 * a.speed), o_hi);
        if let Guard::Clean(t) = go
            && (t - o_new).abs() > 1e-6
        {
            tl = (t - a.src_out()) / a.speed;
            why.push("out clear of sound (measured)");
        }
        let o_now = a.src_out() + tl * a.speed;
        let i_lo = lim_r.map_or(0.0, |(_, m)| b.src_in - m).max(if same { o_now + 0.002 } else { 0.0 });
        let gi = guard_edge(lv, b.item, &ra, i_new, true, one * b.speed, i_lo, (i_new + (b.src_out() - i_new) / 2.0).min(b.src_out() - 0.15 * b.speed));
        if let Guard::Clean(t) = gi
            && (t - i_new).abs() > 1e-6
        {
            tr = (b.src_in - t) / b.speed;
            why.push("in clear of sound (measured)");
        }
        // rough = an edge left in sound that the room around it hears too (a noisy room is not a word)
        let heard = |item: u64, t: f64, kept_after: bool| crate::cut_check::heard_in_room(&|x, y| lv(item, x, y), t, kept_after);
        let rough = match (go, gi) {
            (Guard::Rough, _) | (_, Guard::Rough) => (go == Guard::Rough && heard(a.item, o_new, false)) || (gi == Guard::Rough && heard(b.item, i_new, true)),
            (Guard::Unknown, _) | (_, Guard::Unknown) => fused,
            _ => false,
        };
        if rough {
            rough_at.push(a.end);
        }
        if let Some((r, _)) = lim_l {
            outside(&mut report, r, "end", a.src_out() + tl * a.speed);
        }
        if let Some((r, _)) = lim_r {
            outside(&mut report, r, "start", b.src_in - tr * b.speed);
        }
        if tl.abs() + tr.abs() >= 0.01 {
            report.moved += 1;
            // the cut closed up (the take plays straight through): what it removed is back
            if a.item == b.item && b.src_in > a.src_out() && (a.src_out() + tl * a.speed - (b.src_in - tr * b.speed)).abs() <= 0.002 {
                let text: Vec<&str> = la.words.iter().filter(|w| w.1 > a.src_out() + 0.02 && w.0 < b.src_in - 0.02).map(|w| w.2.as_str()).collect();
                let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
                let reason = if why.contains(&"fused filler/noise put back") {
                    "fused to the speech: no quiet to cut in without chopping a word"
                } else if why.contains(&KEPT_SOUND) {
                    "a clean cut would also take speech the transcript has no words for"
                } else {
                    "the clean cut points met: nothing left to cut"
                };
                report.left_in.push(json!({"text": text.join(" "), "source": [r3(a.src_out()), r3(b.src_in)], "why": reason}));
            }
            for w in why {
                *report.why.entry(w).or_default() += 1;
            }
            report.joins_added += tl + tr;
            bounds.push((a.end, tl, tr));
        }
    }
    // a run's first in and last out: no neighbour to pair with, only that side moves
    for (k, (head, tail)) in run_edges(&segs).into_iter().enumerate() {
        let c = segs[k];
        let Some(an) = get(c.item) else { continue };
        let mut plans: Vec<(f64, f64, f64, Vec<&'static str>)> = vec![];
        let hard_in = range_at(c.item, c.src_in, false).filter(|r| r.3);
        let hard_out = range_at(c.item, c.src_out(), true).filter(|r| r.3);
        // a range given in seconds is moved inside (frame rounding too), even when its edge needs no snap
        if head && (!skip.contains(&head_key(&c)) || hard_in.is_some_and(|r| c.src_in < r.1 - 0.001)) {
            let (dr, why) = plan_head_lv(&c, &an, lv);
            let mut dr = dr.min(c.src_in).max(-(c.src_out() - c.src_in) / 2.0);
            let lim = hard_in.map(|r| (r, c.src_in - in_limit(&c, &an, r.1)));
            if let Some((_, m)) = lim {
                dr = dr.min(m);
            }
            let mut dr = frames(dr / c.speed);
            if dr * c.speed > c.src_in + 1e-6 {
                dr -= one;
            }
            if let Some((r, m)) = lim {
                if dr * c.speed > m + 0.001 {
                    dr = floor_frames(m / c.speed);
                }
                outside(&mut report, r, "start", c.src_in - dr * c.speed);
            }
            let mut why = why;
            let i_new = c.src_in - dr * c.speed;
            let lo = hard_in.map_or(0.0, |r| in_limit(&c, &an, r.1));
            if let Guard::Clean(t) =
                guard_edge(lv, c.item, &an, i_new, true, one * c.speed, lo, (i_new + (c.src_out() - i_new) / 2.0).min(c.src_out() - 0.15 * c.speed))
                && (t - i_new).abs() > 1e-6
            {
                dr = (c.src_in - t) / c.speed;
                why.push("in clear of sound (measured)");
            }
            plans.push((c.start, 0.0, dr, why));
        }
        if tail && (!skip.contains(&tail_key(&c)) || hard_out.is_some_and(|r| c.src_out() > r.2 + 0.001)) {
            let (dl, why) = plan_tail_lv(&c, &an, lv);
            let room = if an.duration > 0.0 { an.duration - c.src_out() } else { f64::INFINITY };
            let mut dl = dl.max(-(c.src_out() - c.src_in) / 2.0).min(room);
            let lim = hard_out.map(|r| (r, out_limit(&c, &an, r.2) - c.src_out()));
            if let Some((_, m)) = lim {
                dl = dl.min(m);
            }
            let mut dl = frames(dl / c.speed);
            if dl * c.speed > room + 1e-6 {
                dl -= one;
            }
            if let Some((r, m)) = lim {
                if dl * c.speed > m + 0.001 {
                    dl = floor_frames(m / c.speed);
                }
                outside(&mut report, r, "end", c.src_out() + dl * c.speed);
            }
            let mut why = why;
            let o_new = c.src_out() + dl * c.speed;
            let hi = hard_out.map_or(if an.duration > 0.0 { an.duration } else { f64::INFINITY }, |r| out_limit(&c, &an, r.2));
            if let Guard::Clean(t) =
                guard_edge(lv, c.item, &an, o_new, false, one * c.speed, (o_new - (o_new - c.src_in) / 2.0).max(c.src_in + 0.15 * c.speed), hi)
                && (t - o_new).abs() > 1e-6
            {
                dl = (t - c.src_out()) / c.speed;
                why.push("out clear of sound (measured)");
            }
            plans.push((c.end, dl, 0.0, why));
        }
        for (t, dl, dr, why) in plans {
            if dl.abs() + dr.abs() >= 0.01 {
                report.edges += 1;
                for w in why {
                    *report.why.entry(w).or_default() += 1;
                }
                // an edge move changes the length too: the command's "removed" total follows it
                report.joins_added += dl + dr;
                bounds.push((t, dl, dr));
            }
        }
    }
    let old_d = list.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    report.duration = (old_d, old_d);
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    if bounds.is_empty() {
        report.rough = rough_at.iter().map(|t| json!(r3(*t))).collect();
        return (None, report);
    }
    let gaps: Vec<(f64, f64)> =
        segs.windows(2).filter_map(|w| if let [a, b] = w { (b.start - a.end > 0.02).then_some((a.end, b.start)) } else { None }).collect();
    let (out, new_d, marks) = shift_rows(tracks, &gaps, &mut bounds, &rough_at);
    report.rough = marks.into_iter().map(|t| json!(t)).collect();
    report.duration = (old_d, new_d);
    (Some(out), report)
}

/// Moves joins on every track: `bounds` = (timeline T of a join or run edge, seconds added to the left clip's out,
/// seconds taken off the right clip's in), everything after rippling with them; gaps on the spoken track (`gaps`)
/// absorb the ripple (what follows black stays in place). Returns the new rows per track, the new duration and the
/// new timeline times of `marks` (timeline seconds before the move).
pub(crate) fn shift_rows(
    tracks: &Map<String, Value>,
    gaps: &[(f64, f64)],
    bounds: &mut [(f64, f64, f64)],
    marks: &[f64],
) -> (Map<String, Value>, f64, Vec<f64>) {
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    bounds.sort_by(|a, b| a.0.total_cmp(&b.0));
    let bounds: &[(f64, f64, f64)] = bounds;
    let shift_before = |t: f64| -> f64 {
        // a gap ending where a run's first in moved absorbs what came before it, then that move counts
        let mut ev: Vec<(f64, u8, f64)> = bounds.iter().filter(|b| b.0 < t - 1e-6).map(|b| (b.0, 1, b.1 + b.2)).collect();
        ev.extend(gaps.iter().filter(|g| g.1 <= t + 1e-6).map(|g| (g.1, 0, g.1 - g.0)));
        ev.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut s = 0.0f64;
        for (_, kind, v) in ev {
            if kind == 1 {
                s += v;
            } else {
                s = if s > 0.0 { (s - v).max(0.0) } else { 0.0 };
            }
        }
        s
    };
    let at_bound = |t: f64| bounds.iter().find(|b| (b.0 - t).abs() <= 0.02).copied();
    let marks = marks.iter().map(|t| r3(at_bound(*t).map_or(*t + shift_before(*t), |(bt, dl, _)| bt + shift_before(bt) + dl))).collect();
    let mut out = Map::new();
    let mut new_d = 0.0f64;
    for (name, t) in tracks {
        let mut new_rows = Vec::new();
        // (row, new start, new end, new source in, moved at its start, moved at its end), by start
        let mut moved: Vec<(Vec<Value>, f64, f64, f64, bool, bool)> = Vec::new();
        for r in rows(t) {
            let (s0, s1, mut src_in) = (num(r, 0), num(r, 1), num(r, 3));
            let sp = speed(r);
            let ns0 = match at_bound(s0) {
                Some((bt, dl, dr)) => {
                    src_in = (src_in - dr * sp).max(0.0);
                    bt + shift_before(bt) + dl
                }
                None => s0 + shift_before(s0),
            };
            let ns1 = match at_bound(s1) {
                Some((bt, dl, _)) => bt + shift_before(bt) + dl,
                None => s1 + shift_before(s1),
            };
            moved.push((r.clone(), ns0, ns1, src_in, at_bound(s0).is_some(), at_bound(s1).is_some()));
        }
        moved.sort_by(|a, b| num(&a.0, 0).total_cmp(&num(&b.0, 0)));
        // a join edge moved past its whole clip (a short piece razored per camera shot) goes on into the next piece of
        // the same take (in later) / the piece before (out earlier), so the pieces never overlap
        let through = |a: &[Value], b: &[Value]| {
            (num(a, 1) - num(b, 0)).abs() < 0.002 && a.get(2) == b.get(2) && (num(a, 3) + (num(a, 1) - num(a, 0)) * speed(a) - num(b, 3)).abs() < 0.02
        };
        for k in 1..moved.len() {
            let (p, n) = (&moved[k - 1], &moved[k]);
            if p.4 && p.2 - p.1 <= 0.005 && through(&p.0, &n.0) {
                let (start, over) = (p.1, p.1 - n.1);
                let n = &mut moved[k];
                n.3 += over * speed(&n.0);
                n.1 = start;
                n.4 = true;
            }
        }
        for k in (1..moved.len()).rev() {
            let (p, n) = (&moved[k - 1], &moved[k]);
            if n.5 && n.2 - n.1 <= 0.005 && through(&p.0, &n.0) {
                let end = n.2;
                moved[k - 1].2 = end;
                moved[k - 1].5 = true;
            }
        }
        for (mut r, ns0, ns1, src_in, _, _) in moved {
            let (ns0, ns1) = (r3(ns0).max(0.0), r3(ns1));
            if ns1 - ns0 > 0.005 && r.len() >= 4 {
                r[0] = json!(ns0);
                r[1] = json!(ns1);
                r[3] = json!(r3(src_in));
                new_d = new_d.max(ns1);
                new_rows.push(Value::Array(r));
            }
        }
        out.insert(name.clone(), Value::Array(new_rows));
    }
    (out, new_d, marks)
}

/// Snap the new joins of sequence `seq` (joins in `skip` stay) and apply them (one Apply Edit List
/// step). Returns the report.
pub(crate) fn snap_sequence(s: &mut Session, seq: ItemId, skip: &HashSet<Key>) -> Result<Report> {
    let list = crate::edit_list::edit_list(s, &json!({"sequence": seq.0}))?;
    let an = |item: u64| audio_analysis::for_item(s, ItemId(item));
    let lv = |item: u64, t0: f64, t1: f64| audio_analysis::levels_window(s, ItemId(item), t0, t1);
    let (tracks, report) = snap_list_lv(&list, &an, &lv, skip);
    if let Some(tracks) = tracks {
        crate::edit_list::apply_edit_list(s, &json!({"list": {"tracks": tracks}, "sequence": seq.0}))?;
    }
    Ok(report)
}

// ------------------------------------------------------------------ sequence.snapCuts

const SNAP: &str = "sequence.snapCuts";

/// `sequence.snapCuts {sequence?}`: every join of the spoken track moved to a clean point (the
/// cut commands do this for the cuts they make; this one also takes cuts that were already there).
fn snap_cuts(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = seq_param(s, p).ok_or(crate::EngineError::NoSequence)?;
    if s.project.sequence(seq).is_none() {
        return Err(crate::commands::bad(SNAP, format!("item {} is not a sequence", seq.0)));
    }
    let r = snap_sequence(s, seq, &crate::cut_framework::set_by_you(s, seq))?;
    Ok(json!({"cuts": r.cuts, "moved": r.moved, "edges": r.edges, "why": r.why, "duration": [r.duration.0, (r.duration.1 * 1000.0).round() / 1000.0]}))
}

pub(crate) fn commands() -> Vec<crate::commands::CommandSpec> {
    vec![crate::commands::CommandSpec {
        id: SNAP,
        label: "Snap Cuts to Clean Points",
        menu: &[],
        shortcut: None,
        params: r#"{"sequence":id?} -> {cuts, moved, why:{reason:count}, duration:[before, after]}; every cut on the spoken track (clips with a transcript) moves into the quiet after the last kept word's tail and before the next word's onset (breaths and laughs kept whole), the pause becomes the speaker's natural pause, a filler fused to speech on both sides is put back; every track ripples with it (angles stay in sync, captions follow, what follows a gap stays); one Undo. Cut commands already do this for their own cuts (pass "snap": false to them to keep exact cut points)"#,
        enabled: crate::commands::has_seq,
        run: snap_cuts,
        journal: true,
    }]
}

// ------------------------------------------------------------------ the command hook

/// State taken before a command runs.
pub(crate) enum Before {
    /// A cut command with snapping on: its sequence and the joins already there; whether its new joins get a
    /// crossfade; whether it snaps (`sequence.tighten` snaps its own cuts); whether it is a builder (its reply says
    /// the joins are final).
    Snap(Option<ItemId>, HashSet<Key>, bool, bool, bool),
    /// A transcript import: the transcripts before it.
    Import(BTreeMap<ItemId, Arc<assembly_project::Transcript>>),
}

fn seq_param(s: &Session, p: &Value) -> Option<ItemId> {
    p.get("sequence").and_then(Value::as_u64).or_else(|| p.pointer("/list/sequence").and_then(Value::as_u64)).map(ItemId).or(s.state.active_sequence)
}

/// Before an outer command: takes the `snap` flag out of a cut command's params (the commands
/// never see it). Returns `(flag given, state)`; `flag given` is `Some(false)` for `"snap": false`.
pub(crate) fn before(s: &mut Session, id: &str, p: &mut Value) -> (Option<bool>, Option<Before>) {
    if IMPORTS.contains(&id) {
        return (None, Some(Before::Import(s.project.transcripts.clone())));
    }
    let snaps = COMMANDS.contains(&id);
    if REPORTED.contains(&id) {
        let seq = seq_param(s, p).filter(|q| s.project.sequence(*q).is_some());
        return (None, Some(Before::Snap(seq, HashSet::new(), false, false, false)));
    }
    if !snaps && !FADED.contains(&id) {
        return (None, None);
    }
    PLANNED.with(|m| m.borrow_mut().clear());
    RANGES.with(|m| m.borrow_mut().clear());
    // `sequence.tighten` reads its own `snap` flag
    let flag = if snaps { p.as_object_mut().and_then(|o| o.remove("snap")).map(|v| v.as_bool() != Some(false)) } else { None };
    if flag == Some(false) || (!snaps && p.get("snap").and_then(Value::as_bool) == Some(false)) {
        return (flag, None);
    }
    let seq = seq_param(s, p).filter(|q| s.project.sequence(*q).is_some());
    let keys = seq.and_then(|q| crate::edit_list::edit_list(s, &json!({"sequence": q.0})).ok()).map(|l| join_keys(&l)).unwrap_or_default();
    (flag, Some(Before::Snap(seq, keys, FADED.contains(&id), snaps, BUILDERS.contains(&id))))
}

/// A short crossfade (constant power) at every join on the sound tracks of `seq` that is not in `skip` and has none
/// yet, so no join pops. Centred on the cut when the sound just past both edges is quiet; else on the side whose
/// sound past the edge is quiet: a cut exactly at a word's onset (a removed filler right before it) must not play
/// the filler's tail again inside a centred fade. Returns how many were added.
pub(crate) fn crossfade_joins(s: &mut Session, seq: ItemId, skip: &HashSet<Key>) -> usize {
    if s.state.active_sequence != Some(seq) {
        return 0;
    }
    let Some(q) = s.project.sequence(seq) else { return 0 };
    let cs = |t: f64| (t * 100.0).round() as i64;
    let fade = crate::clean_cut::FADE_FRAMES as f64 / q.settings.frame_rate.as_f64().max(1.0);
    // source `[t0, t1]` of `item` is measured quiet (unknown sound: assume quiet, as before)
    let quiet = |item: ItemId, t0: f64, t1: f64| {
        audio_analysis::cached_for_item(s, item).is_none_or(|an| an.quiet.iter().any(|r| r[0] <= t0 + 0.005 && r[1] >= t1 - 0.005))
    };
    let mut clips = Vec::new();
    for t in q.audio_tracks.iter().filter(|t| !t.locked) {
        let mut items: Vec<&assembly_project::TrackItem> = t.items.iter().collect();
        items.sort_by_key(|i| i.start);
        for w in items.windows(2) {
            let [a, b] = w else { continue };
            if a.end() != b.start || !a.enabled || !b.enabled {
                continue;
            }
            let a_out = a.source_in.seconds() + a.duration.seconds() * a.speed;
            if a.item == b.item && (a_out - b.source_in.seconds()).abs() < 0.005 {
                continue; // a through edit
            }
            if skip.contains(&(a.item.0, cs(a_out), b.item.0, cs(b.source_in.seconds()))) {
                continue;
            }
            if t.transitions.iter().any(|x| x.from == Some(a.id) || x.to == Some(b.id)) {
                continue;
            }
            let b_in = b.source_in.seconds();
            let (out_ok, in_ok) = (quiet(a.item, a_out, a_out + fade / 2.0), quiet(b.item, b_in - fade / 2.0, b_in));
            // measured: the alignment whose extra sound (played past the out / before the in) is quietest, so a fade
            // never plays the onset of a dropped word (a centred fade at a cut right before a removed "uh")
            let loudest = |item: ItemId, t0: f64, t1: f64| {
                audio_analysis::levels_window(s, item, t0 - 0.01, t1 + 0.01).map(|w| {
                    w.1.iter()
                        .enumerate()
                        .filter(|(i, _)| (t0 - 0.005..t1).contains(&(w.0 + *i as f64 * 0.01 + 0.005)))
                        .fold(-120.0f64, |m, (_, x)| m.max(f64::from(*x)))
                })
            };
            let measured = match (loudest(a.item, a_out, a_out + fade), loudest(b.item, b_in - fade, b_in)) {
                (Some(post), Some(pre)) => {
                    let (ph, rh) = (loudest(a.item, a_out, a_out + fade / 2.0).unwrap_or(post), loudest(b.item, b_in - fade / 2.0, b_in).unwrap_or(pre));
                    let center = ph.max(rh);
                    Some(if center <= post.min(pre) + 3.0 {
                        "center"
                    } else if post < pre {
                        "start"
                    } else {
                        "end"
                    })
                }
                _ => None,
            };
            let align = if let Some(m) = measured {
                m
            } else if out_ok && in_ok {
                "center"
            } else if quiet(a.item, a_out, a_out + fade) {
                "start" // after the cut: only the outgoing clip's quiet sound past its out is heard again
            } else if quiet(b.item, b_in - fade, b_in) {
                "end"
            } else {
                "center"
            };
            clips.push((a.id, align));
        }
    }
    let mut n = 0;
    for (c, align) in clips {
        let p = json!({"clip": c.0, "edge": "out", "frames": crate::clean_cut::FADE_FRAMES, "align": align, "effect": "constant_power"});
        if s.execute("sequence.applyAudioTransition", p).is_ok() {
            n += 1;
        }
    }
    n
}

/// A cut command's reply says what the timeline really lost once its cuts were snapped: the removed
/// seconds lose what the snap gave back (put-back fillers, air), the cut count loses the put-back fillers
/// and the duration is the one after the snap.
fn honest_totals(v: &mut Value, r: &Report) {
    let Some(o) = v.as_object_mut() else { return };
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    // the duration first: a cut that removed nothing (a new cut whose last word was kept whole) still grew
    if r.duration.0 != r.duration.1 {
        for k in ["duration", "durationAfter", "duration_s"] {
            if o.get(k).is_some_and(Value::is_f64) {
                o.insert(k.into(), json!(r3(r.duration.1)));
            }
        }
    }
    let removed_key = if o.contains_key("removedSeconds") {
        "removedSeconds"
    } else if o.contains_key("removed_s") {
        "removed_s" // sequence.rippleDelete
    } else if o.contains_key("removed") {
        "seconds" // transcript.removePauses / removeFillers
    } else {
        return;
    };
    if let Some(x) = o.get(removed_key).and_then(Value::as_f64) {
        let secs = (x - r.joins_added).max(0.0);
        o.insert(removed_key.into(), json!(r3(secs)));
        if o.contains_key("ticks") {
            o.insert("ticks".into(), json!(assembly_time::Tick::from_seconds_f64(secs).0));
        }
    }
    for k in ["cuts", "count", "removed"] {
        if let Some(n) = o.get(k).and_then(Value::as_u64) {
            o.insert(k.into(), json!(n.saturating_sub(r.left_in.len() as u64)));
        }
    }
}

/// After an outer command succeeded: snap its new cuts (folded into its undo step) and say so in
/// its reply; after a transcript import, make the analysis of the items it changed.
pub(crate) fn after(s: &mut Session, b: Before, p: &Value, v: &mut Value) {
    match b {
        Before::Import(old) => {
            let t0 = std::time::Instant::now();
            let changed: Vec<ItemId> = s.project.transcripts.iter().filter(|(k, t)| old.get(k).is_none_or(|o| !Arc::ptr_eq(o, t))).map(|(k, _)| *k).collect();
            let mut made = 0;
            if let [one] = changed.as_slice() {
                crate::transcript_answers::import_summary(s, *one, v);
            }
            for i in changed {
                if audio_analysis::for_item(s, i).is_some() {
                    made += 1;
                }
            }
            if made > 0
                && let Some(o) = v.as_object_mut()
            {
                o.insert("audioAnalysis".into(), json!({"items": made, "seconds": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0}));
            }
        }
        Before::Snap(seq0, keys, fade, snaps, builder) => {
            let seq = v.get("sequence").and_then(Value::as_u64).map(ItemId).filter(|q| s.project.sequence(*q).is_some()).or_else(|| seq_param(s, p));
            let Some(seq) = seq.filter(|q| s.project.sequence(*q).is_some()) else { return };
            // a builder's cut is all new (a rebuild in place too): none of its joins were there before
            let mut skip = if seq0 == Some(seq) && !builder { keys } else { HashSet::new() };
            // joins Claude set by hand (`cut.join`) are never moved
            skip.extend(crate::cut_framework::set_by_you(s, seq));
            let undo = s.history.undo.len();
            let snapped = if snaps { snap_sequence(s, seq, &skip) } else { Ok(Report::default()) };
            PLANNED.with(|m| m.borrow_mut().clear());
            RANGES.with(|m| m.borrow_mut().clear());
            let fades = if fade && snapped.is_ok() { crossfade_joins(s, seq, &skip) } else { 0 };
            if fades > 0
                && let Some(o) = v.as_object_mut()
            {
                o.insert("crossfades".into(), json!(fades));
            }
            // the join report, measured in the sound (ROUGH joins with options; never "clean" unmeasured)
            let _ = builder;
            if s.state.active_sequence == Some(seq)
                && let Some(o) = v.as_object_mut()
            {
                o.insert("joins".into(), crate::cut_framework::report(s, seq, false));
            }
            if !snaps {
                if undo > 0 && s.history.undo.len() > undo {
                    s.history.undo.truncate(undo);
                }
                return;
            }
            let out = match snapped {
                Ok(r) => {
                    // one undo step with the command
                    if undo > 0 && s.history.undo.len() > undo {
                        s.history.undo.truncate(undo);
                    }
                    // a move to the start: its opening words as heard after the snap moved the first in (elsewhere the
                    // snap's ripple shifts the moved stretch, so the words stay the asked ones)
                    if r.edges > 0
                        && v.get("starts_with").is_some()
                        && let Some(at) = v.pointer("/now_at/0").and_then(Value::as_f64).filter(|t| *t < 0.01)
                    {
                        let words = crate::transcript::sequence_words(s);
                        let first: Vec<&str> = words.iter().filter(|w| w.start.seconds() >= at - 0.005).take(10).map(|w| w.text.as_str()).collect();
                        v["starts_with"] = json!(first.join(" "));
                    }
                    let asked = v.get("removed_s").and_then(Value::as_f64);
                    honest_totals(v, &r);
                    // a removal the snap gave all back: why, and the call that removes it as asked
                    if let (Some(x), Some(o)) = (asked.filter(|x| *x >= 0.03), v.as_object_mut())
                        && o.get("removed_s").and_then(Value::as_f64).is_some_and(|y| y < 0.034)
                        && let Some([a, b]) =
                            o.get("ranges").and_then(Value::as_array).and_then(|r| r.first()).and_then(|r| serde_json::from_value::<[f64; 2]>(r.clone()).ok())
                    {
                        o.insert(
                            "verdict".into(),
                            json!(format!(
                                "removed 0.0 s: the snap gave the {x:.2} s back (no quiet in {a:.2}-{b:.2} s); exact: exec sequence.rippleDelete sequence={} from={a} to={b} snap=false", seq.0
                            )),
                        );
                    }
                    (r.cuts + r.edges > 0).then(|| {
                        let mut x = json!({"cuts": r.cuts, "moved": r.moved, "edges": r.edges, "why": r.why, "duration": [r.duration.0, (r.duration.1 * 1000.0).round() / 1000.0]});
                        if !r.left_in.is_empty() {
                            x["leftIn"] = json!(r.left_in);
                        }
                        if !r.range_edges.is_empty() {
                            x["rangeEdges"] = json!(r.range_edges);
                        }
                        if !r.rough.is_empty() {
                            x["rough"] = json!({"at": r.rough, "why": ROUGH});
                        }
                        x
                    })
                }
                Err(e) => Some(json!({"error": e.to_string()})),
            };
            if let (Some(x), Some(o)) = (out, v.as_object_mut()) {
                o.insert("snap".into(), x);
            }
        }
    }
}

#[cfg(test)]
#[path = "audio_snap_tests.rs"]
mod tests;
