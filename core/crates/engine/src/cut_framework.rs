//! Cutting as a framework (lane A, 2026-12-03): every join on the spoken track is measured in the sound and
//! explained, and Claude makes the craft calls in its own words.
//!
//! - `cut.report`: one line per join (`join 4 @12.40 "...beneath me." | "For you"  pause 0.32 s (own 0.41)  in gap
//!   (-52 dB)  ok`); a join whose cut still runs into sound is ROUGH, with concrete options (`in="and it wasn't"
//!   (+0.21 s, clean)`). The cut commands add the same report to their reply (`joins`; brief lists only ROUGH and
//!   "set by you" lines).
//! - `cut.why`: the levels around one join, every edge tried and why it was rejected.
//! - `cut.join`: an override in words (`in="and it wasn't"`, `out="crude oil"`, `pause=0.5`). The join is marked
//!   "set by you" (sequence metadata [`SET_BY_YOU`]); later snaps, `sequence.tighten` and `qc.fix` leave it. The
//!   physics stays guaranteed: a crossfade at the join (a micro-fade even when the words run together).
//! - `cut.shorter`: "N seconds shorter" as a menu of clean candidates (long pauses, fillers with a gap, whole
//!   sentences), each with its real seconds (cut, snapped and measured, then put back), its words and whether every
//!   join it leaves is clean; running totals, the closest pick, and an honest floor.
//!
//! "Measured" here = the 10 ms levels of the source ([`crate::audio_analysis::levels_window`]) with the cut lab's
//! clipped-word rule ([`crate::audio_snap::sounds_at`], and in the room around the cut:
//! [`crate::cut_check::heard_in_room`]); words only label things.
use std::collections::HashSet;
use std::sync::Arc;

use assembly_project::{ItemId, TrackItem};
use serde_json::{Value, json};

use crate::audio_analysis::{self, AWord, Analysis};
use crate::audio_snap::{Key, sounds_at};
use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// Sequence metadata: the joins Claude set by hand (`[[left item, out cs, right item, in cs], ...]`).
pub(crate) const SET_BY_YOU: &str = "assembly.cut.setByYou";

const REPORT: &str = "cut.report";
const WHY: &str = "cut.why";
const JOIN: &str = "cut.join";
const SHORTER: &str = "cut.shorter";

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn cs(t: f64) -> i64 {
    (t * 100.0).round() as i64
}

// ------------------------------------------------------------------ joins on the spoken track

/// One join on the spoken track: two enabled clips that meet and are not a through edit.
#[derive(Clone, Debug)]
pub(crate) struct Join {
    /// 1-based, timeline order.
    pub n: usize,
    /// Timeline seconds.
    pub at: f64,
    pub a: TrackItem,
    pub b: TrackItem,
    /// Source seconds: the left clip's out, the right clip's in.
    pub out: f64,
    pub inn: f64,
    /// A transition sits on the join.
    pub fade: bool,
}

impl Join {
    pub(crate) fn key(&self) -> Key {
        (self.a.item.0, cs(self.out), self.b.item.0, cs(self.inn))
    }
}

fn src_out(c: &TrackItem) -> f64 {
    c.source_in.seconds() + c.duration.seconds() * c.speed
}

/// The joins of the spoken track of `seq` (the sound track with most seconds of analysed speech).
pub(crate) fn joins(s: &Session, seq: ItemId) -> Vec<Join> {
    let Some(q) = s.project.sequence(seq) else { return vec![] };
    let mut best: Option<(usize, f64)> = None;
    for (ti, t) in q.audio_tracks.iter().enumerate() {
        let secs: f64 = t.items.iter().filter(|c| c.enabled && audio_analysis::for_item(s, c.item).is_some()).map(|c| c.duration.seconds()).sum();
        if secs > 0.0 && best.is_none_or(|(_, b)| secs > b) {
            best = Some((ti, secs));
        }
    }
    let Some((ti, _)) = best else { return vec![] };
    let Some(t) = q.audio_tracks.get(ti) else { return vec![] };
    let mut items: Vec<&TrackItem> = t.items.iter().filter(|c| c.enabled).collect();
    items.sort_by_key(|c| c.start);
    let mut out = Vec::new();
    for w in items.windows(2) {
        let [a, b] = w else { continue };
        if a.end() != b.start {
            continue;
        }
        let (o, i) = (src_out(a), b.source_in.seconds());
        if a.item == b.item && (o - i).abs() < 0.005 {
            continue;
        }
        let fade = t.transitions.iter().any(|x| x.from == Some(a.id) || x.to == Some(b.id));
        out.push(Join { n: out.len() + 1, at: b.start.seconds(), a: (*a).clone(), b: (*b).clone(), out: o, inn: i, fade });
    }
    out
}

/// The joins Claude set by hand on `seq`.
pub(crate) fn set_by_you(s: &Session, seq: ItemId) -> HashSet<Key> {
    let Some(raw) = s.project.item(seq).and_then(|it| it.metadata.get(SET_BY_YOU)) else { return HashSet::new() };
    let list: Vec<(u64, i64, u64, i64)> = serde_json::from_str(raw).unwrap_or_default();
    list.into_iter().collect()
}

fn save_set_by_you(s: &mut Session, seq: ItemId, keys: &HashSet<Key>) -> Result<()> {
    let mut v: Vec<&Key> = keys.iter().collect();
    v.sort();
    s.execute("metadata.set", json!({"item": seq.0, "field": SET_BY_YOU, "value": serde_json::to_string(&v).unwrap_or_default()}))?;
    Ok(())
}

// ------------------------------------------------------------------ measuring one join

/// What the sound says about one join.
pub(crate) struct Look {
    pub left: String,
    pub right: String,
    /// The cut runs into sound (None: not measured: no media or analysis).
    pub out_sound: Option<bool>,
    pub in_sound: Option<bool>,
    /// The heard pause at the join (quiet before the out + after the in), and the speaker's own (median) pause.
    pub pause: Option<f64>,
    pub own: f64,
    /// Level (dB) of the 20 ms kept next to each edge.
    pub out_db: Option<f64>,
    pub in_db: Option<f64>,
    pub set_by_you: bool,
    /// (edge, words, delta seconds (+ = longer), clean) candidates for a ROUGH join.
    pub options: Vec<(&'static str, String, f64, bool)>,
    /// Every edge tried: (edge, at, words, verdict).
    pub tried: Vec<Value>,
    /// A side with no words whose edge sounds: what sounds there (a word of the take just past the edge, a breath,
    /// ...), and that piece's timeline range when it is a sliver (under [`SLIVER`]) a ripple delete removes.
    pub no_words: Option<(String, Option<(f64, f64)>)>,
    /// A clean join the cut audit (`sequence.cutCheck`) finds with no breathing room: its words, and the
    /// sentence-edge options `(edge, words, delta seconds)` ([`mark_tight`]).
    pub tight: Option<(String, Vec<(&'static str, String, f64)>)>,
}

/// A piece with no words shorter than this (seconds) next to a join is a leftover: removing it is an option.
const SLIVER: f64 = 1.0;

/// What sounds at `t` (source seconds) where a side with no words is cut: a word of the take just past the edge
/// (`after`: the sound goes on after `t`), a breath or laugh, sound the transcript has no words for, else the room.
fn sound_at(an: &Analysis, t: f64, after: bool) -> String {
    let near = |a: f64, b: f64| if after { a < t + 0.15 && b > t - 0.02 } else { b > t - 0.15 && a < t + 0.02 };
    if let Some(w) = an.words.iter().find(|w| near(w.0, w.1)) {
        return format!("{} of \"{}\"", if after { "the start" } else { "the end" }, w.2);
    }
    if let Some(e) = an.events.iter().find(|e| e.1 <= t + 0.05 && e.2 >= t - 0.05 && (e.0 == "breath" || e.0 == "laugh")) {
        return format!("a {}", e.0);
    }
    if an.untranscribed.iter().any(|u| u[0] <= t + 0.05 && u[1] >= t - 0.05) {
        return "sound with no words in the transcript".into();
    }
    "background sound".into()
}

impl Look {
    pub(crate) fn rough(&self) -> bool {
        self.out_sound == Some(true) || self.in_sound == Some(true)
    }
    /// What sounds at the edge of a side with no words is not a word (a breath, the room): no word is cut there.
    pub(crate) fn no_word_cut(&self) -> bool {
        self.no_words.as_ref().is_some_and(|(x, _)| !x.contains('"'))
    }
    /// TIGHT with an option that adds room: a warning. Without one it is a fact (`tight (no quiet to add here)`).
    pub(crate) fn tight_warn(&self) -> bool {
        self.tight.as_ref().is_some_and(|(_, o)| !o.is_empty())
    }
    fn measured(&self) -> bool {
        self.out_sound.is_some() && self.in_sound.is_some()
    }
}

fn words_text(ws: &[&AWord]) -> String {
    ws.iter().map(|w| w.2.as_str()).collect::<Vec<_>>().join(" ")
}

/// Index of the last word whose middle is before `t` (and after `from`), and of the first whose middle is at or after `t`.
fn last_before(an: &Analysis, from: f64, t: f64) -> Option<usize> {
    an.words.iter().enumerate().rev().find(|(_, w)| (w.0 + w.1) / 2.0 < t && (w.0 + w.1) / 2.0 >= from).map(|(i, _)| i)
}

fn first_from(an: &Analysis, t: f64, to: f64) -> Option<usize> {
    an.words.iter().position(|w| (w.0 + w.1) / 2.0 >= t && (w.0 + w.1) / 2.0 < to)
}

fn mean_db(w: &(f64, Vec<f32>), t0: f64, t1: f64) -> Option<f64> {
    let v: Vec<f64> = w.1.iter().enumerate().filter(|(i, _)| (t0..t1).contains(&(w.0 + *i as f64 * 0.01 + 0.005))).map(|(_, x)| f64::from(*x)).collect();
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// Quiet seconds next to `t` in the sound (`forward`: after it), up to `max`.
fn quiet_run(w: &(f64, Vec<f32>), an: &Analysis, t: f64, forward: bool, max: f64) -> f64 {
    let thr = if an.levels.pause_db < 0.0 { an.levels.pause_db } else { an.levels.floor_db + 10.0 };
    let mut n = 0.0;
    let mut x = t;
    while n < max {
        let c = if forward { x + 0.005 } else { x - 0.005 };
        let i = ((c - w.0) / 0.01).floor();
        let Some(v) = (i >= 0.0).then(|| w.1.get(i as usize)).flatten() else { break };
        if f64::from(*v) >= thr {
            break;
        }
        n += 0.01;
        x = if forward { x + 0.01 } else { x - 0.01 };
    }
    n
}

/// The quiet beside a word edge `t` (`forward`: after it) before the neighbouring word, `room` seconds away: the
/// word's own fading sound right at the edge (up to 0.15 s) is skipped, then the quiet run that follows it (at least
/// 30 ms, never past the neighbour). (skipped, quiet) seconds; (0, 0) when the sound does not drop there.
fn air_beside(w: &(f64, Vec<f32>), an: &Analysis, t: f64, forward: bool, room: f64) -> (f64, f64) {
    let mut d = 0.0;
    while d <= 0.15 && d + 0.03 <= room {
        let q = quiet_run(w, an, if forward { t + d } else { t - d }, forward, room - d);
        if q >= 0.03 {
            return (d, q);
        }
        d += 0.01;
    }
    (0.0, 0.0)
}

/// The latest clean in point at or before `onset` (+20 ms), back to `lo`.
fn clean_in(w: &(f64, Vec<f32>), an: &Analysis, onset: f64, lo: f64) -> Option<f64> {
    let mut t = onset + 0.02;
    while t >= lo.max(onset - 0.3) {
        if !sounds_at(w, an, t, true) {
            return Some(t);
        }
        t -= 0.01;
    }
    None
}

/// The earliest clean out point at or after `end` (-20 ms), up to `hi`.
fn clean_out(w: &(f64, Vec<f32>), an: &Analysis, end: f64, hi: f64) -> Option<f64> {
    let mut t = end - 0.02;
    while t <= hi.min(end + 0.3) {
        if !sounds_at(w, an, t, false) {
            return Some(t);
        }
        t += 0.01;
    }
    None
}

/// The edge also runs into sound in the room around it ([`crate::cut_check::heard_in_room`]).
fn in_room(s: &Session, item: ItemId, t: f64, kept_after: bool) -> bool {
    crate::cut_check::heard_in_room(&|a, b| audio_analysis::levels_window(s, item, a, b), t, kept_after)
}

pub(crate) fn look(s: &Session, j: &Join, mine: &HashSet<Key>) -> Look {
    let la = audio_analysis::for_item(s, j.a.item);
    let ra = audio_analysis::for_item(s, j.b.item);
    let mut lk = Look {
        left: String::new(),
        right: String::new(),
        out_sound: None,
        in_sound: None,
        pause: None,
        own: 0.3,
        out_db: None,
        in_db: None,
        set_by_you: mine.contains(&j.key()),
        options: vec![],
        tried: vec![],
        no_words: None,
        tight: None,
    };
    let same = j.a.item == j.b.item;
    if let Some(an) = &la {
        let li = last_before(an, j.a.source_in.seconds(), j.out);
        if let Some(li) = li {
            let ws: Vec<&AWord> = an.words[li.saturating_sub(2)..=li].iter().collect();
            lk.left = format!("...{}", words_text(&ws));
            lk.own = an.pause(an.words[li].3).0.clamp(0.15, 0.8);
        }
        if let Some(w) = audio_analysis::levels_window(s, j.a.item, j.out - 1.0, j.out + 0.5) {
            lk.out_sound = Some(sounds_at(&w, an, j.out, false) && in_room(s, j.a.item, j.out, false));
            lk.out_db = mean_db(&w, j.out - 0.02, j.out);
            lk.pause = Some(quiet_run(&w, an, j.out, false, 1.0));
            lk.tried.push(json!({"edge": "out", "at": r2(j.out), "verdict": if lk.out_sound == Some(true) { "runs into sound (no 10 dB dip across it)" } else { "clean" }, "now": true}));
            if lk.out_sound == Some(true) && li.is_none() {
                let d = j.a.duration.seconds();
                lk.no_words = Some((sound_at(an, j.out, true), (d < SLIVER).then(|| (r2(j.at - d), r2(j.at)))));
            }
            if lk.out_sound == Some(true)
                && let Some(li) = li
            {
                // keep more words (up to the right clip's in on one take), or end a word earlier
                let hi = if same && j.inn > j.out { j.inn - 0.05 } else { f64::INFINITY };
                for k in [li + 1, li + 2, li.wrapping_sub(1)] {
                    let Some(wk) = an.words.get(k) else { continue };
                    let words: Vec<&AWord> = an.words[k.saturating_sub(2)..=k].iter().collect();
                    let text = words_text(&words);
                    match clean_out(&w, an, wk.1, hi) {
                        Some(t) => {
                            lk.options.push(("out", text.clone(), t - j.out, true));
                            lk.tried.push(json!({"edge": "out", "at": r2(t), "words": text, "verdict": "clean"}));
                        }
                        None => lk.tried.push(json!({"edge": "out", "words": text, "verdict": "no clean point after these words (they run into the next)"})),
                    }
                }
            }
        }
    }
    if let Some(an) = &ra {
        let ri = first_from(an, j.inn, src_out(&j.b));
        if let Some(ri) = ri {
            let ws: Vec<&AWord> = an.words[ri..(ri + 3).min(an.words.len())].iter().collect();
            lk.right = words_text(&ws);
        }
        if let Some(w) = audio_analysis::levels_window(s, j.b.item, j.inn - 1.0, j.inn + 1.0) {
            lk.in_sound = Some(sounds_at(&w, an, j.inn, true) && in_room(s, j.b.item, j.inn, true));
            lk.in_db = mean_db(&w, j.inn, j.inn + 0.02);
            lk.pause = Some(lk.pause.unwrap_or(0.0) + quiet_run(&w, an, j.inn, true, 1.0));
            lk.tried.push(json!({"edge": "in", "at": r2(j.inn), "verdict": if lk.in_sound == Some(true) { "runs into sound (no 10 dB dip across it)" } else { "clean" }, "now": true}));
            if lk.in_sound == Some(true) && ri.is_none() && lk.no_words.is_none() {
                let d = j.b.duration.seconds();
                lk.no_words = Some((sound_at(an, j.inn, false), (d < SLIVER).then(|| (r2(j.at), r2(j.at + d)))));
            }
            if lk.in_sound == Some(true)
                && let Some(ri) = ri
            {
                // open on earlier words (put a dropped word back), or a word later
                let lo = if same && j.inn > j.out { j.out + 0.05 } else { 0.0 };
                for k in [ri.wrapping_sub(1), ri.wrapping_sub(2), ri + 1] {
                    let Some(wk) = an.words.get(k) else { continue };
                    let words: Vec<&AWord> = an.words[k..(k + 3).min(an.words.len())].iter().collect();
                    let text = words_text(&words);
                    let lw = audio_analysis::levels_window(s, j.b.item, wk.0 - 0.4, wk.0 + 0.1);
                    match lw.and_then(|lw| clean_in(&lw, an, wk.0, lo)) {
                        Some(t) => {
                            lk.options.push(("in", text.clone(), j.inn - t, true));
                            lk.tried.push(json!({"edge": "in", "at": r2(t), "words": text, "verdict": "clean"}));
                        }
                        None => {
                            lk.tried.push(json!({"edge": "in", "words": text, "verdict": "no clean point before these words (the word before runs into them)"}))
                        }
                    }
                }
            }
        }
    }
    lk.options.sort_by(|a, b| a.2.abs().total_cmp(&b.2.abs()));
    lk.options.truncate(2);
    lk
}

/// The joins of `seq` the cut audit (`sequence.cutCheck`, the scorer's rule) finds with no breathing room:
/// (timeline seconds, its words "no breathing room (0.04 s; speaker pauses ~0.21 s)...").
pub(crate) fn tight_joins(s: &Session, seq: ItemId) -> Vec<(f64, String)> {
    let Some(list) = crate::cut_check::cut_list(&s.project, seq) else { return vec![] };
    let scope = crate::cut_check::Scope { cuts_only: true, ..Default::default() };
    crate::cut_check::check(s, seq, &list.segs, &scope)
        .1
        .into_iter()
        .filter(|i| i.kind == "join")
        .filter_map(|i| i.msg.find("no breathing room").map(|k| (i.t, i.msg[k..].to_string())))
        .collect()
}

/// One verdict: a join the audit finds with no breathing room says so on its line, with what adds room there (the
/// nearest sentence edges, a pause where the source has quiet); with none it is a fact, not a warning
/// ([`Look::tight_warn`]).
pub(crate) fn mark_tight(s: &Session, j: &Join, lk: &mut Look, tight: &[(f64, String)]) {
    if !lk.measured() || lk.rough() {
        return;
    }
    if let Some((_, why)) = tight.iter().find(|(t, _)| (t - j.at).abs() < 0.05) {
        let (la, ra) = (audio_analysis::for_item(s, j.a.item), audio_analysis::for_item(s, j.b.item));
        let why = why.split(':').next().unwrap_or(why).to_string();
        let mut opts = sentence_edges(la.as_deref(), ra.as_deref(), j);
        // a pause adds air only where the source has quiet next to the words (not on a join you set, nor a side
        // with no words)
        if !lk.set_by_you
            && !lk.left.is_empty()
            && !lk.right.is_empty()
            && let (Some(a), Some(b)) = (la.as_deref(), ra.as_deref())
        {
            let (tail, head, al, ar) = quiet_beside(s, j, a, b, j.out, j.inn);
            let room = if j.a.item == j.b.item && j.inn > j.out { (al + ar).min(head - tail) } else { al + ar };
            if room >= (0.3 * lk.own).max(0.06) + 0.05
                && room > lk.pause.unwrap_or(0.0) + 0.05
                && let Some(p) = clean_pause(s, j, (tail, head, al, ar), room.min(lk.own), lk.pause.unwrap_or(0.0) + 0.05)
            {
                opts.push(("pause", String::new(), p));
            }
        }
        lk.tight = Some((why, opts));
    }
}

/// The longest pause up to `want` (and over `least`) that `cut.join pause=` can put on `j` without cutting into
/// sound: its edges, on whole frames, measured like the join line does after the move. The quiet beside a word can
/// end in the next word's lead-in, so a pause that fills it may come out ROUGH.
fn clean_pause(s: &Session, j: &Join, quiet: (f64, f64, f64, f64), want: f64, least: f64) -> Option<f64> {
    let fps = s.sequence_rate().as_f64().max(1.0);
    let frames = |x: f64| (x * fps).round() / fps;
    let mut p = (want * 100.0).round() / 100.0;
    while p > least {
        let (tail, head, al, ar) = quiet;
        let (l, r) = share_pause(p, al, ar);
        let mut to = j.clone();
        to.out = j.out + frames((tail + l - j.out) / j.a.speed) * j.a.speed;
        to.inn = j.inn - frames((j.inn - (head - r)) / j.b.speed) * j.b.speed;
        if !look(s, &to, &HashSet::new()).rough() {
            return Some(p);
        }
        p = ((p - 0.02) * 100.0).round() / 100.0;
    }
    None
}

/// How a pause of `want` seconds is shared between the quiet after the left words and before the right ones.
fn share_pause(want: f64, avail_l: f64, avail_r: f64) -> (f64, f64) {
    let l = (want * 0.55).min(avail_l);
    let r = (want - l).min(avail_r).max(0.0);
    ((want - r).min(avail_l).max(l), r)
}

/// Ends with a sentence mark.
fn ends_sentence(w: &str) -> bool {
    w.ends_with(['.', '?', '!'])
}

/// The nearest sentence edges around a join (within 1.5 s): the left side ending on its sentence end (`out`, longer),
/// the right side opening on its sentence start (`in`, longer). None where that side already sits on one.
fn sentence_edges(la: Option<&Analysis>, ra: Option<&Analysis>, j: &Join) -> Vec<(&'static str, String, f64)> {
    let mut out = Vec::new();
    if let Some(an) = la
        && let Some(li) = last_before(an, j.a.source_in.seconds(), j.out)
        && !ends_sentence(&an.words[li].2)
    {
        let hi = if j.a.item == j.b.item && j.inn > j.out { j.inn.min(j.out + 1.5) } else { j.out + 1.5 };
        if let Some(k) = (li + 1..an.words.len()).take_while(|k| an.words[*k].1 <= hi).find(|k| ends_sentence(&an.words[*k].2)) {
            let ws: Vec<&AWord> = an.words[k.saturating_sub(2)..=k].iter().collect();
            out.push(("out", words_text(&ws), an.words[k].1 - j.out));
        }
    }
    if let Some(an) = ra
        && let Some(ri) = first_from(an, j.inn, src_out(&j.b))
        && ri > 0
        && !ends_sentence(&an.words[ri - 1].2)
    {
        let lo = if j.a.item == j.b.item && j.inn > j.out { j.out.max(j.inn - 1.5) } else { j.inn - 1.5 };
        if let Some(k) = (1..ri).rev().take_while(|k| an.words[*k].0 >= lo).find(|k| ends_sentence(&an.words[*k - 1].2)) {
            let ws: Vec<&AWord> = an.words[k..(k + 3).min(an.words.len())].iter().collect();
            out.push(("in", words_text(&ws), j.inn - an.words[k].0));
        }
    }
    out
}

/// The report line of one join.
pub(crate) fn line(j: &Join, lk: &Look) -> String {
    let side = |t: &str| if t.is_empty() { "(no words)".to_string() } else { format!("\"{t}\"") };
    let head = format!("join {} @{:.2} {} | {}", j.n, j.at, side(&lk.left), side(&lk.right));
    if !lk.measured() {
        return format!("{head}  not measured (no sound or transcript analysis for this clip)");
    }
    let pause = lk.pause.map_or(String::new(), |p| format!("  pause {p:.2} s (own {:.2})", lk.own));
    if lk.rough() {
        let first = |t: &str| t.split_whitespace().next().unwrap_or("").to_string();
        let what = match &lk.no_words {
            // a side with no words: what really sounds at its edge
            Some((sound, _)) if lk.left.is_empty() && lk.out_sound == Some(true) => format!("{sound} is cut while it still sounds"),
            Some((sound, _)) => format!("{sound} sounds where it opens"),
            None if lk.in_sound == Some(true) => format!("\"{}\" starts at full voice, no gap", first(&lk.right)),
            None => format!("\"{}\" is cut while it still sounds", lk.left.rsplit(' ').next().unwrap_or("")),
        };
        let mut opts: Vec<String> = lk.options.iter().map(|(edge, words, d, _)| format!("{edge}=\"{words}\" ({:+.2} s, clean)", d)).collect();
        if let Some((_, Some((a, b)))) = &lk.no_words {
            opts.push(format!("remove the {:.2} s piece with no words: sequence.rippleDelete from={a} to={b}", b - a));
        }
        // no word of the take is cut when the sound is not one
        let keep = if lk.no_word_cut() { "keep as is (no word is cut)" } else { "keep as is (audible)" };
        opts.push(keep.to_string());
        let opts: Vec<String> = opts.into_iter().enumerate().map(|(k, o)| format!("({}) {o}", (b'a' + k as u8) as char)).collect();
        let by_you = if lk.set_by_you { "  set by you" } else { "" };
        return format!("{head}  ROUGH: {what}{by_you}  options: {} -> cut.why join={}", opts.join(" "), j.n);
    }
    let db = lk.out_db.into_iter().chain(lk.in_db).fold(f64::MIN, f64::max);
    let fade = if j.fade { "" } else { "  no crossfade" };
    let tail = if lk.set_by_you { "set by you" } else { "ok" };
    if lk.tight_warn()
        && let Some((why, edges)) = &lk.tight
    {
        let opts: Vec<String> = edges
            .iter()
            .map(|(e, w, d)| if *e == "pause" { format!("pause={d:.2} (quiet in the source)") } else { format!("{e}=\"{w}\" ({d:+.2} s, sentence edge)") })
            .collect();
        let by_you = if lk.set_by_you { "  set by you" } else { "" };
        return format!("{head}  TIGHT: {why}, clean ({db:.0} dB){by_you}  options: {}", opts.join(" "));
    }
    let tail = if lk.tight.is_some() { format!("tight (no quiet to add here)  {tail}") } else { tail.to_string() };
    format!("{head}{pause}  clean ({db:.0} dB at the cut){fade}  {tail}")
}

/// The join report of `seq`: `{n, ok, rough, setByYou, notMeasured, lines}`; `full` = every join, else only ROUGH,
/// "set by you" and unmeasured lines.
pub(crate) fn report(s: &Session, seq: ItemId, full: bool) -> Value {
    let mine = set_by_you(s, seq);
    let js = joins(s, seq);
    let (mut ok, mut rough, mut by_you, mut unmeasured, mut tight) = (0, 0, 0, 0, 0);
    let mut lines = Vec::new();
    let mut no_room = Vec::new();
    let tj = if js.is_empty() { vec![] } else { tight_joins(s, seq) };
    for j in &js {
        let mut lk = look(s, j, &mine);
        mark_tight(s, j, &mut lk, &tj);
        let interesting = lk.rough() || lk.set_by_you || !lk.measured() || !j.fade || lk.tight_warn();
        if !lk.measured() {
            unmeasured += 1;
        } else if lk.rough() {
            rough += 1;
        } else if lk.tight_warn() {
            tight += 1;
        } else {
            ok += 1;
            if lk.tight.is_some() {
                no_room.push(j.n.to_string());
            }
        }
        if lk.set_by_you {
            by_you += 1;
        }
        if full || interesting {
            lines.push(line(j, &lk));
        }
    }
    let mut v = json!({"n": js.len(), "ok": ok, "rough": rough, "lines": lines});
    if by_you > 0 {
        v["setByYou"] = json!(by_you);
    }
    if unmeasured > 0 {
        v["notMeasured"] = json!(unmeasured);
    }
    if tight > 0 {
        v["tight"] = json!(tight);
    }
    // a fact, said once: no option adds room at these joins
    if !no_room.is_empty() && !full {
        v["noRoom"] = json!(format!("join{} {}: tight (no quiet to add here)", if no_room.len() > 1 { "s" } else { "" }, no_room.join(", ")));
    }
    if !full && js.len() > lines.len() {
        v["more"] = json!("cut.report full=true lists every join");
    }
    v
}

// ------------------------------------------------------------------ commands

fn seq_of(s: &Session, p: &Value, cmd: &str) -> Result<ItemId> {
    let seq = u64_p(p, "sequence").map(ItemId).or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    if s.project.sequence(seq).is_none() {
        return Err(bad(cmd, format!("item {} is not a sequence", seq.0)));
    }
    Ok(seq)
}

/// How far (source seconds) the words of a join override may sit from a join and still name it.
const NEAR_JOIN: f64 = 5.0;

/// How far `out` words end from `j`'s out and `in` words start from its in (source seconds, summed); None when one
/// of them is not said within 30 s of its side.
fn words_off(s: &Session, j: &Join, out: Option<&str>, inn: Option<&str>) -> Option<f64> {
    let mut d = 0.0;
    if let Some(t) = out {
        let la = audio_analysis::for_item(s, j.a.item)?;
        let (_, k) = find_words(&la, t, j.out)?;
        d += (la.words.get(k)?.1 - j.out).abs();
    }
    if let Some(t) = inn {
        let ra = audio_analysis::for_item(s, j.b.item)?;
        let (k, _) = find_words(&ra, t, j.inn)?;
        d += (ra.words.get(k)?.0 - j.inn).abs();
    }
    Some(d)
}

fn pick_join(s: &Session, seq: ItemId, p: &Value, cmd: &str) -> Result<Join> {
    let js = joins(s, seq);
    if js.is_empty() {
        return Err(bad(cmd, "no joins on the spoken track (no two analysed speech clips meet)"));
    }
    // the words are a join's real name: a re-cut renumbers joins, so `join=18 out="in 2015 uh"` from an older build
    // finds the join those words are said at (a number whose own join is clearly farther from them is stale)
    if let Some(t) = str_p(p, "join").filter(|t| t.trim().parse::<f64>().is_err()) {
        // said as the left side's last words or the right side's first ones
        let hit = js.iter().filter_map(|j| words_off(s, j, Some(t), None).into_iter().chain(words_off(s, j, None, Some(t))).reduce(f64::min).map(|d| (j, d)));
        return hit
            .filter(|(_, d)| *d <= NEAR_JOIN)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(j, _)| j.clone())
            .ok_or_else(|| bad(cmd, format!("join=\"{t}\": those words are not said at any join (cut.report lists them)")));
    }
    if let Some(n) = u64_p(p, "join") {
        let numbered = js.get((n as usize).wrapping_sub(1));
        let (out, inn) = (str_p(p, "out"), str_p(p, "in"));
        if out.is_some() || inn.is_some() {
            let own = numbered.and_then(|j| words_off(s, j, out, inn));
            let best = js.iter().filter_map(|j| words_off(s, j, out, inn).map(|d| (j, d))).min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((j, _)) = best.filter(|(_, d)| *d <= NEAR_JOIN && own.is_none_or(|o| o > d + 1.0)) {
                return Ok(j.clone());
            }
        }
        return numbered.cloned().ok_or_else(|| bad(cmd, format!("join {n}: there are {} joins (cut.report lists them)", js.len())));
    }
    if let Some(t) = f64_p(p, "at") {
        return js.iter().min_by(|a, b| (a.at - t).abs().total_cmp(&(b.at - t).abs())).cloned().ok_or_else(|| bad(cmd, "no join"));
    }
    Err(bad(cmd, "pass join (its number in cut.report) or at (timeline seconds)"))
}

fn cut_report(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = seq_of(s, p, REPORT)?;
    Ok(json!({"joins": report(s, seq, bool_p(p, "full").unwrap_or(false))}))
}

fn cut_why(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = seq_of(s, p, WHY)?;
    let j = pick_join(s, seq, p, WHY)?;
    let lk = look(s, &j, &set_by_you(s, seq));
    // levels around the join as heard: the left clip's sound up to its out, the right clip's from its in (20 ms steps)
    let lv = |item: ItemId, t0: f64, t1: f64| {
        audio_analysis::levels_window(s, item, t0, t1)
            .map(|w| w.1.chunks(2).map(|c| c.iter().map(|x| f64::from(*x)).fold(f64::MIN, f64::max).round() as i64).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let verdict = if !lk.measured() {
        "not measured"
    } else if lk.rough() {
        "ROUGH"
    } else {
        "clean"
    };
    Ok(json!({
        "join": j.n,
        "at": r2(j.at),
        "line": line(&j, &lk),
        "verdict": verdict,
        "left": {"words": lk.left, "out": r2(j.out), "item": j.a.item.0},
        "right": {"words": lk.right, "in": r2(j.inn), "item": j.b.item.0},
        "levels": {"step": 0.02, "before": lv(j.a.item, j.out - 0.3, j.out), "after": lv(j.b.item, j.inn, j.inn + 0.3), "db": "loudest per 20 ms; the cut is between `before` and `after`"},
        "pause": {"heard": lk.pause.map(r2), "own": r2(lk.own)},
        "crossfade": j.fade,
        "tried": lk.tried,
        "setByYou": lk.set_by_you,
        "override": format!("cut.join join={} in=\"<words>\" | out=\"<words>\" | pause=<seconds>", j.n),
    }))
}

/// The words `text` in `an` nearest source time `near` (within 30 s): (first word index, last word index).
fn find_words(an: &Analysis, text: &str, near: f64) -> Option<(usize, usize)> {
    let norm = |w: &str| w.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric() || *c == '\'').collect::<String>();
    let want: Vec<String> = text.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
    if want.is_empty() {
        return None;
    }
    let words: Vec<String> = an.words.iter().map(|w| norm(&w.2)).collect();
    (0..words.len().saturating_sub(want.len() - 1))
        .filter(|&i| words[i..i + want.len()] == want[..])
        .filter(|&i| (an.words[i].0 - near).abs() <= 30.0)
        .min_by(|&a, &b| (an.words[a].0 - near).abs().total_cmp(&(an.words[b].0 - near).abs()))
        .map(|i| (i, i + want.len() - 1))
}

/// The quiet the source has at a join (out / in at `out` / `inn`): where the last kept word's sound really ends and
/// the first kept word's starts (measured from the transcript's edges), and the quiet after / before them.
fn quiet_beside(s: &Session, j: &Join, la: &Analysis, ra: &Analysis, out: f64, inn: f64) -> (f64, f64, f64, f64) {
    let lk = last_before(la, j.a.source_in.seconds(), out);
    let rk = first_from(ra, inn, src_out(&j.b));
    let lw = lk.and_then(|k| la.words.get(k)).map(|w| w.1);
    let rw = rk.and_then(|k| ra.words.get(k)).map(|w| w.0);
    // the words said next to them in the source (the quiet beside a word ends where its neighbour starts)
    let next = lk.and_then(|k| la.words.get(k + 1)).map(|w| w.0);
    let prev = rk.and_then(|k| k.checked_sub(1)).and_then(|k| ra.words.get(k)).map(|w| w.1);
    let wl = audio_analysis::levels_window(s, j.a.item, out - 1.5, out + 3.0);
    let wr = audio_analysis::levels_window(s, j.b.item, inn - 3.0, inn + 1.5);
    let tail = match (&wl, lw) {
        (Some(w), Some(e)) => clean_out(w, la, e, e + 0.3).unwrap_or(e),
        _ => out - quiet_run(wl.as_ref().unwrap_or(&(0.0, vec![])), la, out, false, 3.0),
    };
    let head = match (&wr, rw) {
        (Some(w), Some(o)) => clean_in(w, ra, o, o - 0.3).unwrap_or(o),
        _ => inn + quiet_run(wr.as_ref().unwrap_or(&(0.0, vec![])), ra, inn, true, 3.0),
    };
    let (sl, avail_l) = wl.as_ref().map_or((0.0, 0.0), |w| air_beside(w, la, tail, true, next.map_or(3.0, |n| (n - tail).min(3.0))));
    let (sr, avail_r) = wr.as_ref().map_or((0.0, 0.0), |w| air_beside(w, ra, head, false, prev.map_or(3.0, |p| (head - p).min(3.0))));
    // the edges start past the words' fading sound; only the quiet after it counts as air
    (tail + sl, head - sr, avail_l, avail_r)
}

fn cut_join(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = seq_of(s, p, JOIN)?;
    if s.state.active_sequence != Some(seq) {
        s.execute("sequence.open", json!({"item": seq.0})).ok();
    }
    let j = pick_join(s, seq, p, JOIN)?;
    let (Some(la), Some(ra)) = (audio_analysis::for_item(s, j.a.item), audio_analysis::for_item(s, j.b.item)) else {
        return Err(bad(JOIN, "this join's clips have no transcript or sound analysis: trim them with timeline.trim"));
    };
    let same = j.a.item == j.b.item;
    let mut new_out = j.out;
    let mut new_in = j.inn;
    let mut set = serde_json::Map::new();
    let mut no_air = None;
    if let Some(t) = str_p(p, "out") {
        let (_, k) = find_words(&la, t, j.out).ok_or_else(|| bad(JOIN, format!("out: \"{t}\" is not said within 30 s of this join")))?;
        let end = la.words[k].1;
        let hi = if same && j.inn > j.out { j.inn - 0.02 } else { la.duration.max(end + 0.3) };
        let w = audio_analysis::levels_window(s, j.a.item, end - 0.1, end + 0.4);
        new_out = w.and_then(|w| clean_out(&w, &la, end, hi)).unwrap_or(end + 0.01);
        set.insert("out".into(), json!(t));
    }
    if let Some(t) = str_p(p, "in") {
        let (k, _) = find_words(&ra, t, j.inn).ok_or_else(|| bad(JOIN, format!("in: \"{t}\" is not said within 30 s of this join")))?;
        let onset = ra.words[k].0;
        let lo = if same && j.inn > j.out { new_out + 0.02 } else { 0.0 };
        let w = audio_analysis::levels_window(s, j.b.item, onset - 0.4, onset + 0.1);
        new_in = w.and_then(|w| clean_in(&w, &ra, onset, lo)).unwrap_or((onset - 0.01).max(lo));
        set.insert("in".into(), json!(t));
    }
    if let Some(want) = f64_p(p, "pause") {
        if !(0.0..=3.0).contains(&want) {
            return Err(bad(JOIN, "pause: seconds 0-3"));
        }
        let (tail, head, avail_l, avail_r) = quiet_beside(s, &j, &la, &ra, new_out, new_in);
        let (l, r) = share_pause(want, avail_l, avail_r);
        if same && j.inn > j.out && tail + l > head - r {
            return Err(bad(JOIN, "pause: that is the whole gap between the two words already (the take plays through)"));
        }
        // a pause that adds nothing over what is heard now: the source has no room here (a fact, said once)
        let heard = look(s, &j, &set_by_you(s, seq)).pause.unwrap_or(0.0);
        if want >= 0.05 && (l + r < 0.05 || (want > heard + 0.05 && l + r <= heard + 0.05)) {
            // said whole (a relay line), not cut off at the end of the reply's line; the edges stay where they are
            // (moving them to the word edges would cut into both words)
            no_air = Some(format!(
                "join {}: no air can be added here: the source has {:.2} s of quiet between these words (they run straight on); the join is left as it was",
                j.n,
                avail_l + avail_r
            ));
            if set.is_empty() {
                return Ok(json!({"join": j.n, "moved": {"out": 0.0, "in": 0.0}, "relay": no_air.map(|n| vec![n])}));
            }
        } else {
            new_out = tail + l;
            new_in = head - r;
            set.insert("pause".into(), json!(r2(l + r)));
            if l + r + 0.01 < want {
                set.insert("pauseNote".into(), json!(format!("only {:.2} s of quiet around the join; the rest would be the words themselves", l + r)));
            }
        }
    }
    if set.is_empty() {
        return Err(bad(JOIN, "pass in=\"<words>\", out=\"<words>\" and/or pause=<seconds>"));
    }
    // move the join (whole frames), everything after it ripples, a crossfade stays on it
    let fps = s.sequence_rate().as_f64().max(1.0);
    let frames = |x: f64| (x * fps).round() / fps;
    let dl = frames((new_out - j.out) / j.a.speed);
    let dr = frames((j.inn - new_in) / j.b.speed);
    let list = crate::edit_list::edit_list(s, &json!({"sequence": seq.0}))?;
    let Some(tracks) = list.get("tracks").and_then(Value::as_object) else { return Err(bad(JOIN, "no tracks")) };
    if dl.abs() + dr.abs() >= 0.001 {
        let mut bounds = vec![(j.at, dl, dr)];
        let (rows, _, _) = crate::audio_snap::shift_rows(tracks, &[], &mut bounds, &[]);
        crate::edit_list::apply_edit_list(s, &json!({"list": {"tracks": rows}, "sequence": seq.0}))?;
    }
    // the moved join's key, marked as Claude's; the physics: a crossfade on it
    let now = joins(s, seq);
    let moved = now.iter().min_by(|a, b| (a.at - (j.at + dl)).abs().total_cmp(&(b.at - (j.at + dl)).abs())).cloned();
    let Some(m) = moved else { return Err(bad(JOIN, "the join closed up (the take now plays straight through)")) };
    let others: HashSet<Key> = now.iter().filter(|x| x.n != m.n).map(Join::key).collect();
    crate::audio_snap::crossfade_joins(s, seq, &others);
    let mut mine = set_by_you(s, seq);
    mine.remove(&j.key());
    mine.insert(m.key());
    save_set_by_you(s, seq, &mine)?;
    let m = joins(s, seq).into_iter().find(|x| x.key() == m.key()).unwrap_or(m);
    let lk = look(s, &m, &mine);
    // the pause said is the one the line measures after the move
    if let (Some(x), true) = (lk.pause, set.contains_key("pause")) {
        set.insert("pause".into(), json!(r2(x)));
    }
    let mut r = json!({"join": m.n, "set": set, "moved": {"out": r2(dl), "in": r2(-dr)}, "line": line(&m, &lk), "duration": r2(s.active_sequence().map_or(0.0, |q| q.duration().seconds()))});
    if let Some(n) = no_air {
        r["relay"] = json!([n]);
    }
    // named by an old number or by words: say which join that is now (the build line can stay as it is)
    if u64_p(p, "join") != Some(j.n as u64) {
        r["found"] = json!(format!("join {} by its words", j.n));
    }
    Ok(r)
}

// ------------------------------------------------------------------ registration

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: REPORT,
            label: "Join Report",
            menu: &[],
            shortcut: None,
            params: r#"{sequence?: id, full?: bool} -> {joins: {n, ok, rough, setByYou?, notMeasured?, lines}}: every join on the spoken track measured in the sound, one line each: `join 4 @12.40 "...beneath me." | "For you, it's like"  pause 0.32 s (own 0.41)  clean (-52 dB at the cut)  ok`; ROUGH lines (the cut runs into sound: a chopped or abrupt word) carry concrete options (`(a) in="and it wasn't" (+0.21 s, clean) (b) keep as is (audible)`). Without full only ROUGH, "set by you", unmeasured and uncrossfaded joins are listed. The cut commands add the same report to their reply as `joins`"#,
            enabled: has_seq,
            run: cut_report,
            journal: false,
        },
        CommandSpec {
            id: WHY,
            label: "Why This Join",
            menu: &[],
            shortcut: None,
            params: r#"{join: n (from cut.report) | at: timeline seconds, sequence?: id} -> {join, at, line, verdict: clean|ROUGH|not measured, left {words, out}, right {words, in}, levels {step, before, after} (dB, 20 ms steps), pause {heard, own}, crossfade, tried: [{edge, at, words, verdict}], setByYou, override}: why a join is clean or rough, the edges tried and why each was rejected"#,
            enabled: has_seq,
            run: cut_why,
            journal: false,
        },
        CommandSpec {
            id: JOIN,
            label: "Set Join",
            menu: &[],
            shortcut: None,
            params: r#"{join: n | "words said at it" | at: seconds, in?: "words the right side opens on", out?: "words the left side ends on", pause?: seconds, sequence?: id} -> {join, set, moved {out, in} (seconds), line, duration, found?}: your craft call on one join (after a re-cut renumbers joins, the in/out words find their join: found says which), in words (searched within 30 s of the join; the edge goes to the clean point next to them) and/or the heard pause; everything after ripples, the join keeps a crossfade (no click even where words run together) and is marked "set by you": later snaps, sequence.tighten and qc.fix never move it. One undo step"#,
            enabled: has_seq,
            run: cut_join,
            journal: true,
        },
        CommandSpec {
            id: SHORTER,
            label: "Shorter Menu",
            menu: &[],
            shortcut: None,
            params: r#"{by: seconds | target: seconds, from?, to? (seconds or "quote:<words>"), pick?: ["A","C"], sequence?: id} -> without pick: {asked, menu: [{id, kind: pause|filler|sentence|repeats|stretch, at, seconds (real, after the snap), words, clean, total}], closest: "A+C = 5.1 s", floor?}: "N seconds shorter" as a menu of clean candidates, each measured by cutting, snapping and putting it back; floor says when the clean ones cannot reach N ("floor reached: 3.3 s clean; more = drop a line"). With pick: cuts those (one undo step, joins snapped and crossfaded) -> {removed, duration, joins}"#,
            enabled: has_seq,
            run: crate::notes::cut_shorter,
            journal: true,
        },
    ]
}

#[cfg(test)]
#[path = "cut_framework_tests.rs"]
mod tests;

// ------------------------------------------------------------------ crossfades move with their joins

/// After any command: a transition the command did not change itself follows its edit point (the incoming clip's start,
/// or the outgoing clip's end for a fade to nothing) when the command moved that clip (`sequence.speed`, an insert, a
/// ripple of any kind). Without this a crossfade stays behind, the join plays as a raw splice and the stranded
/// transition sat inside other sound. Returns how many moved.
pub(crate) fn transitions_follow(old: &assembly_project::Project, s: &mut Session) -> usize {
    let mut shifts: Vec<(ItemId, assembly_project::TrackId, usize, assembly_time::Tick)> = Vec::new();
    for it in s.project.sequences() {
        let (Some(q), Some(q0)) = (s.project.sequence(it.id), old.sequence(it.id)) else { continue };
        if std::ptr::eq(q, q0) {
            continue;
        }
        for t in q.all_tracks() {
            let Some(t0) = q0.track(t.id) else { continue };
            for (k, tr) in t.transitions.iter().enumerate() {
                let Some(tr0) = t0.transitions.iter().find(|x| x.id == tr.id) else { continue };
                if tr0.duration != tr.duration || tr0.align != tr.align {
                    continue; // the command changed the transition itself
                }
                // it keeps where it sat against its edit point
                if let (Some(a0), Some(a1)) = (assembly_edit::transition_anchor(t0, tr0), assembly_edit::transition_anchor(t, tr)) {
                    let want = a1 - (a0 - tr0.start);
                    if want != tr.start {
                        shifts.push((it.id, t.id, k, want - tr.start));
                    }
                }
            }
        }
    }
    if shifts.is_empty() {
        return 0;
    }
    let p = Arc::make_mut(&mut s.project);
    for (seq, tid, k, d) in &shifts {
        if let Some(tr) = p.sequence_mut(*seq).and_then(|q| q.track_mut(*tid)).and_then(|t| t.transitions.get_mut(*k)) {
            tr.start += *d;
        }
    }
    s.bump();
    shifts.len()
}
