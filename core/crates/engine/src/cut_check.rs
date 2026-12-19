//! The cut as a flat list of source pieces, and a text check of how cleanly it is cut.
//!
//! - [`cut_list`]: a sequence as `{start_s, end_s, source, in_s, out_s, track, audio, speed?}` rows (nested
//!   sequences flattened, a multi-camera clip as its angle, generated items left out). A sped-up clip
//!   (> 1.5x) keeps its `speed` and drops `audio` even when muted, so it still reads as a sped clip.
//! - [`check`]: joins (a word cut mid-word, a word ending / "s" tail / start clipped, a click, a pause too
//!   tight or too long for that speaker, a cut through laughter or noise), dead air, filler words,
//!   repeated lines (a retake left in) and structure (black between pieces, slivers, ranges past the end
//!   of a source). Each issue says how to fix it. Sound levels are read from the clips' own audio
//!   around the places checked (and a sample of each source for its levels); transcripts are the items'.
//! - `sequence.cutCheck`: the whole check as a command (a full audit; `edit.apply`-style revisions only
//!   report what their change broke, see `edit_apply`).

use std::collections::{HashMap, HashSet};

use assembly_audio_dsp::biquad::{Biquad, Coeffs, FilterType};
use assembly_media::{MediaKind, SharedSource};
use assembly_project::{ItemId, ItemKind, MediaRef, Project, Sequence, TrackItem};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, u64_p};
use crate::{EngineError, Result, Session};

const CHECK: &str = "sequence.cutCheck";
const HOP: f64 = 0.01;
const SR: u32 = 16_000;
/// Hops per decoded chunk (10 s).
const CHUNK: i64 = 1000;
/// Chunks sampled per source for its levels (floor, speech, natural pauses).
const SAMPLE_CHUNKS: i64 = 12;
/// Seconds each side of a join whose levels set its own room (floor, speech): the cut lab scorecard's clip-sized
/// window, so a file whose room changes (a phone bridge, a noisy hall, a quiet pre-roll) reads each join against
/// the room it is in, not the whole file's quietest stretch.
const LOCAL: f64 = 15.0;
const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "hm", "mhm", "mm"];

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// `m:ss.ss` (h:mm:ss.ss past an hour).
pub fn tc(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    let s = t - m * 60.0;
    if m < 60.0 { format!("{}:{:05.2}", m as u64, s) } else { format!("{}:{:02}:{:05.2}", (m / 60.0).floor() as u64, m as u64 % 60, s) }
}

// ------------------------------------------------------------------ cut list

/// One source piece of the cut (seconds).
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub start: f64,
    pub end: f64,
    pub item: ItemId,
    /// The source's file name.
    pub source: String,
    pub src_in: f64,
    pub src_out: f64,
    /// `V1`, `V2`, `A1`...
    pub track: String,
    /// Heard (an audio clip, or a video clip with its linked audio).
    pub audio: bool,
    pub speed: f64,
    /// `"side_by_side"`: a picture piece cropped to part of the frame (as `multicam.setLayout` splits);
    /// marked in the cut list only when another picture piece shares its exact span.
    pub part: Option<&'static str>,
}

impl Seg {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"start_s": r3(self.start), "end_s": r3(self.end), "source": self.source, "in_s": r3(self.src_in), "out_s": r3(self.src_out), "track": self.track, "audio": self.audio});
        if self.speed > 1.5 {
            // a sped-up clip stays visible as a sped clip (no `audio: false`, even when muted)
            v["speed"] = json!(r3(self.speed));
            if !self.audio
                && let Some(o) = v.as_object_mut()
            {
                o.remove("audio");
            }
        }
        v
    }
}

/// A sequence as source pieces.
#[derive(Clone, Debug, Default)]
pub struct CutList {
    pub name: String,
    pub duration: f64,
    pub size: (u32, u32),
    pub fps: f64,
    pub segs: Vec<Seg>,
}

impl CutList {
    pub fn to_json(&self) -> Value {
        // pictures shown together (same span, one of them only part of the frame) get their `layout`
        let key = |g: &Seg| ((g.start * 1000.0).round() as i64, (g.end * 1000.0).round() as i64);
        let mut spans: HashMap<(i64, i64), (usize, Option<&'static str>)> = HashMap::new();
        for g in self.segs.iter().filter(|g| g.track.starts_with('V')) {
            let e = spans.entry(key(g)).or_default();
            e.0 += 1;
            e.1 = e.1.or(g.part);
        }
        let rows: Vec<Value> = self
            .segs
            .iter()
            .map(|g| {
                let mut v = g.to_json();
                if let Some((n, Some(layout))) = spans.get(&key(g)).filter(|_| g.track.starts_with('V'))
                    && *n >= 2
                {
                    v["layout"] = json!(layout);
                }
                v
            })
            .collect();
        json!({"segments": rows})
    }
}

fn file_name(p: &Project, item: ItemId) -> Option<String> {
    match &p.item(item)?.as_media()?.media {
        MediaRef::File { path } => Some(std::path::Path::new(path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned())),
        MediaRef::Generator(_) => None,
    }
}

/// `Seg::part`: a clip cropped from the sides (`multicam.setLayout` split: 25% each side).
fn part_of_frame(c: &TrackItem) -> Option<&'static str> {
    let num = |e: &assembly_project::EffectInstance, k: &str| match e.param(k).map(|p| &p.value) {
        Some(assembly_project::ParamValue::Float(x)) => *x,
        _ => 0.0,
    };
    c.effects.iter().any(|e| e.enabled && e.effect == "crop" && num(e, "left") + num(e, "right") >= 10.0).then_some("side_by_side")
}

/// The audio clip that only mirrors a linked video clip (same item and range).
fn partner<'a>(q: &'a Sequence, c: &TrackItem) -> Option<&'a TrackItem> {
    let link = c.link?;
    q.audio_tracks.iter().filter(|t| !t.muted).flat_map(|t| &t.items).find(|a| {
        a.link == Some(link)
            && a.enabled
            && a.start == c.start
            && a.duration == c.duration
            && a.source_in == c.source_in
            && a.item == c.item
            && a.speed == c.speed
    })
}

/// Pieces of `q` inside `[from, to)` of its timeline, mapped to `at + (t - from) / speed`.
fn collect(
    p: &Project,
    q: &Sequence,
    video: bool,
    audio: bool,
    angle: Option<usize>,
    map: (f64, f64, f64, f64),
    label: Option<&str>,
    depth: u32,
    out: &mut Vec<Seg>,
) {
    let (from, to, at, speed) = map;
    let mut folded = HashSet::new();
    let audio_seq;
    let q_audio = match angle {
        Some(a) if q.multicam.is_some() => {
            audio_seq = q.with_angle_audio(Some(a));
            &audio_seq
        }
        _ => q,
    };
    let emit = |c: &TrackItem, track: String, heard: bool, out: &mut Vec<Seg>| {
        let (st, en, inn, sp) = (c.start.seconds(), c.end().seconds(), c.source_in.seconds(), c.speed.abs().max(1e-6));
        let (a, b) = (st.max(from), en.min(to));
        if b <= a {
            return;
        }
        let t0 = at + (a - from) / speed;
        let t1 = at + (b - from) / speed;
        let s0 = inn + (a - st) * sp;
        let s1 = inn + (b - st) * sp;
        match p.item(c.item).map(|i| &i.kind) {
            Some(ItemKind::Media(_)) => {
                if let Some(source) = file_name(p, c.item) {
                    let track = match label {
                        Some(l) if track == "V1" => l.to_string(),
                        _ => track,
                    };
                    out.push(Seg {
                        start: t0,
                        end: t1,
                        item: c.item,
                        source,
                        src_in: s0,
                        src_out: s1,
                        track,
                        audio: heard,
                        speed: sp * speed,
                        part: part_of_frame(c),
                    });
                }
            }
            Some(ItemKind::Sequence(nested)) if depth < 3 => {
                let angle = c.multicam_angle(nested);
                let lab = if track.starts_with('V') { Some(track.as_str()) } else { None };
                collect(p, nested, track.starts_with('V'), heard, angle, (s0, s1, t0, sp * speed), lab, depth + 1, out);
            }
            _ => {}
        }
    };
    if video {
        let only = angle.and_then(|a| q.angle_video_track_index(a));
        for (vi, t) in q.video_tracks.iter().enumerate() {
            if !t.enabled || only.is_some_and(|o| o != vi) {
                continue;
            }
            for c in t.items.iter().filter(|c| c.enabled) {
                let heard = audio && partner(q_audio, c).is_some();
                if let Some(a) = partner(q, c) {
                    folded.insert(a.id);
                }
                emit(c, format!("V{}", vi + 1), heard, out);
            }
        }
    }
    if audio {
        for (ai, t) in q_audio.audio_tracks.iter().enumerate() {
            if t.muted {
                continue;
            }
            for c in t.items.iter().filter(|c| c.enabled && !(video && folded.contains(&c.id))) {
                emit(c, format!("A{}", ai + 1), true, out);
            }
        }
    }
}

/// Sequence `seq` as source pieces, in time order.
pub fn cut_list(p: &Project, seq: ItemId) -> Option<CutList> {
    let q = p.sequence(seq)?;
    let mut segs = Vec::new();
    collect(p, q, true, true, None, (0.0, f64::MAX, 0.0, 1.0), None, 0, &mut segs);
    segs.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.track.cmp(&b.track)));
    Some(CutList {
        name: p.item(seq).map(|i| i.name.clone()).unwrap_or_default(),
        duration: q.duration().seconds(),
        size: (q.settings.width, q.settings.height),
        fps: (q.settings.frame_rate.as_f64() * 1000.0).round() / 1000.0,
        segs,
    })
}

// ------------------------------------------------------------------ transcripts

#[derive(Clone, Debug)]
pub(crate) struct Wd {
    pub s: f64,
    pub e: f64,
    pub text: String,
    pub norm: String,
    /// Sentence number (from end punctuation).
    pub sent: usize,
}

pub(crate) struct Words {
    pub words: Vec<Wd>,
    starts: Vec<f64>,
}

impl Words {
    fn new(t: &assembly_project::Transcript) -> Self {
        let mut sent = 0;
        let mut words = Vec::new();
        for w in &t.words {
            let norm = assembly_project::transcript::normalize_word(&w.text);
            if norm.is_empty() {
                continue;
            }
            words.push(Wd { s: w.start.seconds(), e: w.end.seconds(), text: w.text.clone(), norm, sent });
            if w.text.ends_with(['.', '!', '?']) {
                sent += 1;
            }
        }
        words.sort_by(|a, b| a.s.total_cmp(&b.s));
        let starts = words.iter().map(|w| w.s).collect();
        Words { words, starts }
    }

    fn first_word_index(&self, t: f64) -> usize {
        self.starts.partition_point(|s| *s < t - 5.0)
    }

    /// Words whose middle is inside `[t0, t1]`.
    pub fn words_in(&self, t0: f64, t1: f64) -> Vec<&Wd> {
        self.words[self.first_word_index(t0)..].iter().take_while(|w| w.s <= t1).filter(|w| (t0..=t1).contains(&((w.s + w.e) / 2.0))).collect()
    }

    fn straddle(&self, t: f64, tol: f64) -> Option<&Wd> {
        self.words[self.first_word_index(t)..].iter().take_while(|w| w.s <= t).find(|w| w.s < t - tol && w.e > t + tol)
    }

    fn near(&self, t0: f64, t1: f64) -> bool {
        self.words[self.first_word_index(t0)..].iter().take_while(|w| w.s <= t1).any(|w| w.e > t0)
    }

    fn sent_len(&self, si: usize) -> usize {
        self.words.iter().filter(|w| w.sent == si).count()
    }
}

// ------------------------------------------------------------------ sound levels

/// Levels (dB per 10 ms hop, full band and above 4 kHz) of one source, decoded in 10 s chunks
/// on demand.
struct Audio {
    src: Option<SharedSource>,
    hops: i64,
    chunks: HashMap<i64, (Vec<f32>, Vec<f32>)>,
    /// (floor, speech) of the [`LOCAL`] window around each second.
    local: HashMap<i64, (f32, f32)>,
    floor: f32,
    hf_floor: f32,
    speech: f32,
    voiced: f32,
    nat_med: f64,
    nat_p90: f64,
}

fn pct(v: &mut [f32], q: f64) -> Option<f32> {
    v.sort_by(f32::total_cmp);
    v.get(((v.len() as f64 * q) as usize).min(v.len().saturating_sub(1))).copied()
}

/// A room's floor (10th percentile) and speech (70th) levels from its 10 ms levels `w`; None: no sound at all.
fn room(mut w: Vec<f32>) -> Option<(f32, f32)> {
    w.retain(|x| *x > -95.0);
    Some((pct(&mut w, 0.1)?, pct(&mut w, 0.7)?))
}

/// The 10 ms levels `w` (its first hop = hop `i0` of the source) around an edge at source `t`, smoothed over 3 hops
/// (30 ms) as the cut lab scorecard reads them: (the 20 ms kept next to the edge, the 30 ms dropped past it).
/// `kept_after`: a clip's in.
fn edge_sides(w: &[f32], i0: i64, t: f64, kept_after: bool) -> (Vec<f32>, Vec<f32>) {
    // one quiet hop inside a word is no gap
    let sm: Vec<f32> = (0..w.len())
        .map(|i| {
            let n = &w[i.saturating_sub(1)..(i + 2).min(w.len())];
            n.iter().sum::<f32>() / n.len() as f32
        })
        .collect();
    let span = |a: f64, b: f64| -> Vec<f32> {
        let (x, y) = (((a / HOP) as i64 - i0).max(0) as usize, ((b / HOP) as i64 - i0).max(0) as usize);
        sm.get(x..y.max(x + 1).min(sm.len())).map(<[f32]>::to_vec).unwrap_or_default()
    };
    if kept_after { (span(t, t + 0.02), span(t - 0.03, t)) } else { (span(t - 0.02, t), span(t, t + 0.03)) }
}

/// Both sides of an edge sound in a room `(floor, speech)`: over floor + 15 dB and speech - 25 dB.
fn sides_sound(k: &[f32], d: &[f32], (fl, sp): (f32, f32)) -> bool {
    let thr = (fl + 15.0).max(sp - 25.0);
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    !k.is_empty() && !d.is_empty() && mean(k) > thr && mean(d) > thr
}

/// The cut lab scorecard's clipped-word rule on 10 ms levels `w` (its first hop = hop `i0` of the source) around an
/// edge at source `t`, in a room `(floor, speech)`: the 20 ms kept next to it and the 30 ms dropped past it both sound
/// with no dip of 10 dB across them. `kept_after`: a clip's in.
fn edge_in_sound(w: &[f32], i0: i64, t: f64, kept_after: bool, room: (f32, f32)) -> bool {
    let (k, d) = edge_sides(w, i0, t, kept_after);
    let (lo, hi) = k.iter().chain(&d).fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(*x), b.max(*x)));
    sides_sound(&k, &d, room) && lo > hi - 10.0
}

/// Both sides of an edge at source `t` sound in the room it is in ([`LOCAL`] each side; the word-cut findings' room
/// and levels): an edge the file-wide rule ([`crate::audio_snap::sounds_at`], which reads the dip) calls in sound is
/// ROUGH only when this holds too (the builders' snap report, `cut.report`, `cut.why`, qc). A room louder than the
/// file's quietest stretch (a phone bridge, a kitchen) no longer reads as speech. `lv(t0, t1)`: the source's 10 ms
/// levels from the hop at or before `t0` ([`crate::audio_analysis::levels_window`], up to 4 s a read). True when the
/// sound is unknown (the caller's own measure stands).
pub(crate) fn heard_in_room(lv: &dyn Fn(f64, f64) -> Option<(f64, Vec<f32>)>, t: f64, kept_after: bool) -> bool {
    let (k, end) = (t.floor() - LOCAL, t.floor() + 1.0 + LOCAL);
    let mut w = Vec::new();
    let mut a = k;
    while a < end {
        w.extend(lv(a, (a + 4.0).min(end)).map(|x| x.1).unwrap_or_default());
        a += 4.0;
    }
    let (Some(r), Some((w0, e))) = (room(w), lv(t - 0.05, t + 0.05)) else { return true };
    let (k, d) = edge_sides(&e, (w0 / HOP).round() as i64, t, kept_after);
    sides_sound(&k, &d, r)
}

impl Audio {
    fn new(src: Option<SharedSource>) -> Self {
        let src = src.filter(|s| s.info().audio.is_some());
        let hops = src.as_ref().map_or(0, |s| (s.info().duration.seconds() / HOP).floor().max(0.0) as i64);
        let mut a = Audio {
            src,
            hops,
            chunks: HashMap::new(),
            local: HashMap::new(),
            floor: -60.0,
            hf_floor: -70.0,
            speech: -45.0,
            voiced: -35.0,
            nat_med: 0.35,
            nat_p90: 1.0,
        };
        if a.hops > 0 {
            a.stats();
        }
        a
    }

    fn ok(&self) -> bool {
        self.hops > 0
    }

    fn stats(&mut self) {
        let n = ((self.hops + CHUNK - 1) / CHUNK).max(1);
        let picks: Vec<i64> = if n <= SAMPLE_CHUNKS { (0..n).collect() } else { (0..SAMPLE_CHUNKS).map(|k| k * n / SAMPLE_CHUNKS).collect() };
        let (mut full, mut hf) = (Vec::new(), Vec::new());
        let mut chunks = Vec::new();
        for c in picks {
            let (f, h) = self.chunk(c).clone();
            full.extend(f.iter().copied().filter(|x| *x > -95.0));
            hf.extend(h.iter().copied().filter(|x| *x > -95.0));
            chunks.push(f);
        }
        self.floor = pct(&mut full, 0.1).unwrap_or(-60.0);
        self.hf_floor = pct(&mut hf, 0.1).unwrap_or(-70.0);
        self.speech = self.floor + 15.0;
        let mut v: Vec<f32> = full.iter().copied().filter(|x| *x >= self.speech).collect();
        self.voiced = pct(&mut v, 0.5).unwrap_or(self.speech + 10.0);
        let mut runs = Vec::new();
        for f in &chunks {
            let mut k = 0;
            for &x in f {
                if x < self.speech {
                    k += 1;
                } else {
                    if (12..=300).contains(&k) {
                        runs.push(k as f64 * HOP);
                    }
                    k = 0;
                }
            }
        }
        runs.sort_by(f64::total_cmp);
        if !runs.is_empty() {
            self.nat_med = runs[runs.len() / 2];
            self.nat_p90 = runs[((runs.len() as f64 * 0.9) as usize).min(runs.len() - 1)];
        }
    }

    fn chunk(&mut self, c: i64) -> &(Vec<f32>, Vec<f32>) {
        let src = self.src.clone();
        let hops = self.hops;
        self.chunks.entry(c).or_insert_with(|| {
            let per = (f64::from(SR) * HOP) as usize;
            let first = c * CHUNK;
            let count = (hops - first).clamp(0, CHUNK) as usize;
            let mut full = Vec::with_capacity(count);
            let mut hf = Vec::with_capacity(count);
            let Some(src) = src.filter(|_| count > 0) else { return (full, hf) };
            let Ok(buf) = src.audio(first * per as i64, count * per, SR) else { return (vec![-120.0; count], vec![-120.0; count]) };
            let len = buf.channels.iter().map(Vec::len).min().unwrap_or(0);
            let nch = buf.channels.len().max(1) as f32;
            let mono: Vec<f32> = (0..len).map(|i| buf.channels.iter().map(|ch| ch.get(i).copied().unwrap_or(0.0)).sum::<f32>() / nch).collect();
            let mut high = mono.clone();
            let co = Coeffs::design(FilterType::HighPass, f64::from(SR), 4000.0, std::f64::consts::FRAC_1_SQRT_2, 0.0);
            for _ in 0..2 {
                Biquad::new().process(&co, &mut high);
            }
            let db = |x: &[f32]| {
                let rms = if x.is_empty() { 0.0 } else { (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64).sqrt() };
                (20.0 * (rms + 1e-5).log10()) as f32
            };
            for k in 0..count {
                let (a, b) = ((k * per).min(len), ((k + 1) * per).min(len));
                full.push(db(&mono[a..b]));
                hf.push(db(&high[a..b]));
            }
            (full, hf)
        })
    }

    fn at(&mut self, i: i64, hf: bool) -> Option<f32> {
        if i < 0 || i >= self.hops {
            return None;
        }
        let c = self.chunk(i / CHUNK);
        let v = if hf { &c.1 } else { &c.0 };
        v.get((i % CHUNK) as usize).copied()
    }

    /// Hops `[t0, t1)` (at least one), clamped to the source.
    fn win(&mut self, t0: f64, t1: f64, hf: bool) -> Vec<f32> {
        let i0 = ((t0 / HOP) as i64).max(0);
        let i1 = ((t1 / HOP) as i64).max(i0 + 1).min(self.hops);
        (i0..i1).filter_map(|i| self.at(i, hf)).collect()
    }

    fn mean_db(&mut self, t0: f64, t1: f64, hf: bool) -> f32 {
        let w = self.win(t0, t1, hf);
        if w.is_empty() { -100.0 } else { w.iter().sum::<f32>() / w.len() as f32 }
    }

    /// The room around source `t` ([`LOCAL`] each side): its floor (10th percentile) and speech (70th) levels.
    fn local(&mut self, t: f64) -> (f32, f32) {
        let k = t.floor() as i64;
        if let Some(v) = self.local.get(&k) {
            return *v;
        }
        let v = room(self.win(k as f64 - LOCAL, k as f64 + 1.0 + LOCAL, false)).unwrap_or((self.floor, self.speech));
        self.local.insert(k, v);
        v
    }

    /// The speech level at `t`: the file's, raised to 15 dB over the local room where the room is louder.
    fn speech_at(&mut self, t: f64) -> f32 {
        self.speech.max(self.local(t).0 + 15.0)
    }

    /// An edge at source `t` runs into sound (the cut lab scorecard's clipped-word rule, on the local room): the
    /// 20 ms kept next to it and the 30 ms dropped past it both sound (over the local floor + 15 dB and speech - 25 dB)
    /// with no dip of 10 dB across them. `kept_after`: a clip's in. A word cut the sound does not hear is no word cut.
    fn runs_into_sound(&mut self, t: f64, kept_after: bool) -> bool {
        let room = self.local(t);
        let w = self.win(t - 0.05, t + 0.05, false);
        edge_in_sound(&w, (((t - 0.05) / HOP) as i64).max(0), t, kept_after, room)
    }

    fn loud(&mut self, t: f64) -> bool {
        let sp = self.speech_at(t);
        self.win(t - 0.01, t + 0.01, false).iter().any(|x| *x >= sp)
    }

    fn loud_frac(&mut self, t0: f64, t1: f64) -> f64 {
        let sp = self.speech_at((t0 + t1) / 2.0);
        let w = self.win(t0, t1, false);
        if w.is_empty() { 0.0 } else { w.iter().filter(|x| **x >= sp).count() as f64 / w.len() as f64 }
    }

    fn silence_back(&mut self, t: f64) -> f64 {
        let sp = self.speech_at(t);
        let mut i = ((t / HOP) as i64).min(self.hops) - 1;
        let mut n = 0;
        while i >= 0 && (n as f64) * HOP < 3.0 && self.at(i, false).is_some_and(|x| x < sp) {
            i -= 1;
            n += 1;
        }
        n as f64 * HOP
    }

    fn silence_fwd(&mut self, t: f64) -> f64 {
        let sp = self.speech_at(t);
        let mut i = (t / HOP) as i64;
        let mut n = 0;
        while (n as f64) * HOP < 3.0 && self.at(i, false).is_some_and(|x| x < sp) {
            i += 1;
            n += 1;
        }
        n as f64 * HOP
    }

    /// First quiet point (two hops below speech) after `t`, within 0.5 s.
    fn sound_end(&mut self, t: f64) -> Option<f64> {
        let sp = self.speech_at(t);
        let mut i = (t / HOP) as i64;
        while i < self.hops - 1 && (i as f64 - t / HOP) * HOP < 0.5 {
            if self.at(i, false).is_some_and(|x| x < sp) && self.at(i + 1, false).is_some_and(|x| x < sp) {
                return Some(i as f64 * HOP);
            }
            i += 1;
        }
        None
    }

    fn sound_start(&mut self, t: f64) -> Option<f64> {
        let sp = self.speech_at(t);
        let mut i = (t / HOP) as i64 - 1;
        while i > 0 && (t / HOP - i as f64) * HOP < 0.5 {
            if self.at(i, false).is_some_and(|x| x < sp) && self.at(i - 1, false).is_some_and(|x| x < sp) {
                return Some((i + 1) as f64 * HOP);
            }
            i -= 1;
        }
        None
    }
}

// ------------------------------------------------------------------ media of one check

/// Sources, levels and words of one check run (each read once).
pub(crate) struct Media<'a> {
    s: &'a Session,
    audio: HashMap<ItemId, Audio>,
    words: HashMap<ItemId, Option<std::rc::Rc<Words>>>,
}

impl<'a> Media<'a> {
    pub fn new(s: &'a Session) -> Self {
        Media { s, audio: HashMap::new(), words: HashMap::new() }
    }

    fn audio(&mut self, item: ItemId) -> &mut Audio {
        let s = self.s;
        self.audio.entry(item).or_insert_with(|| Audio::new(s.media.full_res_source(&s.project, item, &*s.services)))
    }

    fn duration(&self, item: ItemId) -> Option<f64> {
        self.s.project.item(item).and_then(|i| i.as_media()).map(|m| m.duration().seconds())
    }

    fn is_still(&self, item: ItemId) -> bool {
        self.s.project.item(item).and_then(|i| i.as_media()).is_some_and(|m| m.info.kind == MediaKind::Still)
    }

    /// The item's transcript, else one of a recording as long as it (several files recorded together
    /// share one).
    pub fn words(&mut self, item: ItemId) -> Option<std::rc::Rc<Words>> {
        if let Some(w) = self.words.get(&item) {
            return w.clone();
        }
        let p = &self.s.project;
        let t = p.transcripts.get(&item).filter(|t| !t.words.is_empty()).or_else(|| {
            let d = self.duration(item).filter(|d| *d > 60.0)?;
            p.transcripts
                .iter()
                .find(|(id, t)| **id != item && !t.words.is_empty() && self.duration(**id).is_some_and(|o| (o - d).abs() <= (0.02 * d).max(2.0)))
                .map(|(_, t)| t)
        });
        let w = t.map(|t| std::rc::Rc::new(Words::new(t)));
        self.words.insert(item, w.clone());
        w
    }
}

// ------------------------------------------------------------------ checks

/// One problem: kind, timeline time, what and how to fix it; `key` stays the same for the same
/// problem in another version of the cut (no timeline times or piece numbers).
#[derive(Clone, Debug)]
pub struct Issue {
    pub kind: &'static str,
    pub t: f64,
    pub msg: String,
    pub key: String,
    /// A join that cuts into a word (mid-word, a clipped ending or start).
    pub word_cut: bool,
}

/// Counts of a check.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub duration: f64,
    pub pieces: usize,
    pub sped: usize,
    pub joins: usize,
    pub bad_joins: usize,
    pub dead_air: f64,
    pub speech: f64,
    pub fillers: usize,
    /// Fillers the sound analysis says are fused to a word (cutting one chops the word): kept on purpose, not issues.
    pub fillers_kept: usize,
    pub repeated: usize,
    pub no_transcript: Vec<String>,
}

/// What to check: everything, or only the given kinds of problems and only joins not in `skip`.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    /// Only structure and joins (no dead air, fillers or repeated lines).
    pub cuts_only: bool,
    /// Join keys to leave out (already checked in an earlier version of the cut).
    pub skip_joins: HashSet<String>,
}

#[derive(Clone)]
struct Piece {
    t0: f64,
    t1: f64,
    item: ItemId,
    b0: f64,
    b1: f64,
    speed: f64,
    src: String,
    i0: usize,
    i1: usize,
    atrack: bool,
}

impl Piece {
    fn normal(&self) -> bool {
        (0.8..=1.5).contains(&self.speed)
    }
    fn tl(&self, b: f64) -> f64 {
        self.t0 + (b - self.b0) / self.speed
    }
    fn segs(&self) -> String {
        if self.i1 != self.i0 { format!("seg {}-{}", self.i0, self.i1) } else { format!("seg {}", self.i0) }
    }
}

fn pieces(segs: &[Seg], m: &mut Media) -> Vec<Piece> {
    let mut cand: Vec<Piece> = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        if s.end <= s.start + 1e-3 || !s.audio || m.is_still(s.item) {
            continue;
        }
        let d = s.end - s.start;
        cand.push(Piece {
            t0: s.start,
            t1: s.end,
            item: s.item,
            b0: s.src_in,
            b1: s.src_out,
            speed: if d > 0.0 { (s.src_out - s.src_in) / d } else { 1.0 },
            src: s.source.clone(),
            i0: i,
            i1: i,
            atrack: s.track.starts_with('A'),
        });
    }
    // sound-only tracks first: where pieces overlap, the one heard is the one checked
    cand.sort_by(|a, b| b.atrack.cmp(&a.atrack).then(a.t0.total_cmp(&b.t0)));
    let mut taken: Vec<Piece> = Vec::new();
    for p in cand {
        let cov: f64 = taken.iter().map(|q| (p.t1.min(q.t1) - p.t0.max(q.t0)).max(0.0)).sum();
        if cov < 0.8 * (p.t1 - p.t0) {
            taken.push(p);
        }
    }
    taken.sort_by(|a, b| a.t0.total_cmp(&b.t0));
    let mut merged: Vec<Piece> = Vec::new();
    for p in taken {
        if let Some(q) = merged.last_mut()
            && q.item == p.item
            && (q.t1 - p.t0).abs() < 0.05
            && (q.b1 - p.b0).abs() < 0.05
            && (q.speed - p.speed).abs() < 0.02
        {
            q.t1 = p.t1;
            q.b1 = p.b1;
            q.i1 = p.i1;
            continue;
        }
        merged.push(p);
    }
    merged
}

/// Key of a join, the same wherever it sits on the timeline.
fn join_key(a: &Piece, b: &Piece) -> String {
    format!("{}@{:.2}>{}@{:.2}", a.item.0, a.b1, b.item.0, b.b0)
}

pub(crate) const WORD_CUT: &[&str] = &["mid-word", "word ending cut off", "word start", "\"s\" tail"];

fn check_join(a: &Piece, b: &Piece, m: &mut Media) -> Option<Issue> {
    let (wa, wb) = (m.words(a.item), m.words(b.item));
    if !(m.audio(a.item).ok() && m.audio(b.item).ok()) {
        return None;
    }
    let (out, inn) = (a.b1, b.b0);
    let mut found: Vec<String> = Vec::new();
    // an edge the sound analysis measured clean (in a pause, on a removed filler's own cut point, in the real gap
    // before a late word edge) cuts no word, whatever a padded transcript word or this check's own level says
    // (the builders and the snap put cuts there; `qc.review` reads them the same way)
    let s = m.s;
    let clean = |item: ItemId, t: f64, is_in: bool| crate::audio_snap::measured_clean(s, item, t, is_in) || crate::audio_snap::in_late_gap(s, item, t);
    let (clean_o, clean_i) = (clean(a.item, out, false), clean(b.item, inn, true));
    // a word cut is one the sound hears: the edge runs into sound (a padded transcript word or a noisy room alone is not)
    let (snd_o, snd_i) = (!clean_o && m.audio(a.item).runs_into_sound(out, false), !clean_i && m.audio(b.item).runs_into_sound(inn, true));
    let mut sw_o = if snd_o { wa.as_ref().and_then(|w| w.straddle(out, 0.06).cloned()) } else { None };
    let mut sw_i = if snd_i { wb.as_ref().and_then(|w| w.straddle(inn, 0.06).cloned()) } else { None };
    // fast run-on speech: the transcript's edges run late, the real gap between two joined words is a short dip
    // up to 150 ms before the word's (transcript) end; a cut in that dip is the clean cut (audio_snap makes it)
    let joined = |ws: &Option<std::rc::Rc<Words>>, w: &Wd| ws.as_ref().is_some_and(|x| x.near(w.e + 0.001, w.e + 0.08));
    let late_o = sw_o.as_ref().is_some_and(|w| w.e - out <= 0.15 && joined(&wa, w)) && m.audio(a.item).loud_frac(out - 0.03, out + 0.03) < 1.0;
    let late_i = sw_i.as_ref().is_some_and(|w| w.e - inn <= 0.15 && joined(&wb, w)) && m.audio(b.item).loud_frac(inn - 0.03, inn + 0.03) < 1.0;
    if late_o {
        sw_o = None;
    }
    if late_i {
        sw_i = None;
    }
    if let Some(w) = &sw_o {
        let v = if out - w.s > (w.e - w.s) / 2.0 { w.e + 0.03 } else { w.s - 0.03 };
        found.push(format!("cuts \"{}\" mid-word: out_s -> {v:.2}", w.text));
    }
    if let Some(w) = &sw_i {
        let v = if w.e - inn > (w.e - w.s) / 2.0 { w.s - 0.03 } else { w.e + 0.02 };
        found.push(format!("starts mid-word \"{}\": in_s -> {v:.2}", w.text));
    }
    let nxt = wa.as_ref().is_some_and(|w| w.near(out + 0.02, out + 0.12) && w.straddle(out, 0.02).is_none());
    {
        let ja = m.audio(a.item);
        if clean_o {
        } else if snd_o && sw_o.is_none() && !late_o && ja.loud(out - 0.01) && ja.loud_frac(out + 0.03, out + 0.12) >= 0.5 && !nxt {
            found.push(match ja.sound_end(out) {
                Some(e) => format!("word ending cut off: out_s -> {:.2}", e + 0.03),
                None => format!("word ending cut off, no gap (word runs into word): `cut.why at={:.2}` lists clean options", a.t1),
            });
        } else if sw_o.is_none() && !late_o && !nxt {
            let hfw = ja.mean_db(out + 0.03, out + 0.12, true);
            if hfw >= ja.hf_floor + 15.0
                && ja.mean_db(out - 0.02, out, true) >= ja.hf_floor + 15.0
                && hfw >= ja.mean_db(out + 0.03, out + 0.12, false) - 10.0
                && ja.mean_db(out + 0.03, out + 0.12, false) >= ja.floor + 10.0
            {
                found.push(format!("\"s\" tail cut off: out_s -> {:.2}", out + 0.1));
            }
        }
    }
    let prv = wb.as_ref().is_some_and(|w| w.near(inn - 0.12, inn - 0.02) && w.straddle(inn, 0.02).is_none());
    {
        let jb = m.audio(b.item);
        if snd_i && sw_i.is_none() && !late_i && jb.loud(inn + 0.01) && jb.loud_frac(inn - 0.1, inn - 0.01) >= 0.5 && !prv {
            let said = found.iter().any(|f| f.contains("no gap"));
            found.push(match jb.sound_start(inn) {
                Some(s0) => format!("word start/breath cut off: in_s -> {:.2}", s0 - 0.03),
                None if said => "word start cut off too".into(),
                None => format!("word start cut off, no gap (word runs into word): `cut.why at={:.2}` lists clean options", a.t1),
            });
        }
    }
    let (a_end, a_voiced, a_back, a_med, a_p90) = {
        let ja = m.audio(a.item);
        (ja.mean_db(out - 0.01, out, false), ja.voiced, ja.silence_back(out), ja.nat_med, ja.nat_p90)
    };
    let (b_start, b_voiced, b_fwd, b_med, b_p90) = {
        let jb = m.audio(b.item);
        (jb.mean_db(inn, inn + 0.01, false), jb.voiced, jb.silence_fwd(inn), jb.nat_med, jb.nat_p90)
    };
    if a_end >= a_voiced - 6.0 && b_start >= b_voiced - 6.0 {
        found.push("click (hard join in loud sound): put both edges in a pause".into());
    }
    let heard = a_back + b_fwd;
    let (nat_med, nat_p90) = ((a_med + b_med) / 2.0, a_p90.max(b_p90));
    if heard < (0.3 * nat_med).max(0.06) {
        found.push(format!("no breathing room ({heard:.2} s; speaker pauses ~{nat_med:.2} s): leave ~{:.2} s more", nat_med - heard));
    } else if heard > (1.5 * nat_p90).max(1.2) {
        found.push(format!("pause too long ({heard:.2} s): trim ~{:.1} s", heard - nat_med));
    }
    let noise_a = {
        let ja = m.audio(a.item);
        ja.loud_frac(out - 0.2, out) > 0.9 && ja.loud_frac(out, out + 0.2) > 0.9
    } && !wa.as_ref().is_some_and(|w| w.near(out - 0.1, out + 0.1));
    let noise_b = {
        let jb = m.audio(b.item);
        jb.loud_frac(inn - 0.2, inn) > 0.9 && jb.loud_frac(inn, inn + 0.2) > 0.9
    } && !wb.as_ref().is_some_and(|w| w.near(inn - 0.1, inn + 0.1));
    if noise_a || noise_b {
        found.push("cuts through laughter/noise: move to where it ends".into());
    }
    if found.is_empty() {
        return None;
    }
    let word_cut = found.iter().any(|f| WORD_CUT.iter().any(|w| f.contains(w)));
    Some(Issue {
        kind: "join",
        t: a.t1,
        msg: format!("seg {} (out {out:.2}) > seg {} (in {inn:.2}): {}", a.i1, b.i0, found.join("; ")),
        key: join_key(a, b),
        word_cut,
    })
}

/// Black between pieces, slivers and ranges past a source's end, read from the sequence itself
/// (graphics and generated clips fill the picture too).
fn structure(p: &Project, seq: ItemId, segs: &[Seg], m: &Media, issues: &mut Vec<Issue>) {
    if let Some(q) = p.sequence(seq) {
        let mut clips: Vec<(f64, f64, ItemId, f64)> = q
            .video_tracks
            .iter()
            .filter(|t| t.enabled)
            .flat_map(|t| t.items.iter().filter(|c| c.enabled))
            .map(|c| (c.start.seconds(), c.end().seconds(), c.item, c.source_in.seconds()))
            .collect();
        clips.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut end = 0.0f64;
        let mut last: Option<(ItemId, f64)> = None;
        for (st, en, item, inn) in clips {
            let g = st - end;
            if end > 0.0 && g > 0.04 && g < 1.0 {
                let before = last.map_or(String::new(), |(i, t)| format!("{}@{t:.2}", i.0));
                issues.push(Issue {
                    kind: "structure",
                    t: end,
                    msg: format!("{g:.2} s of black between pieces: close the gap"),
                    key: format!("black {before}>{}@{inn:.2}", item.0),
                    word_cut: false,
                });
            }
            if en > end {
                end = en;
                let out = inn + (en - st);
                last = Some((item, out));
            }
        }
    }
    for s in segs {
        let d = s.end - s.start;
        if d > 0.0 && d < 0.1 && !m.is_still(s.item) {
            issues.push(Issue {
                kind: "structure",
                t: s.start,
                msg: format!("{d:.2} s sliver of {} on {}: remove it or join it to its neighbour", s.source, s.track),
                key: format!("sliver {}@{:.2} {}", s.item.0, s.src_in, s.track),
                word_cut: false,
            });
        }
        if let Some(du) = m.duration(s.item).filter(|_| !m.is_still(s.item))
            && s.src_in.max(s.src_out) > du + 0.1
        {
            issues.push(Issue {
                kind: "structure",
                t: s.start,
                msg: format!("{} {:.2}-{:.2} runs past its end ({du:.2} s)", s.source, s.src_in, s.src_out),
                key: format!("past {}@{:.2}", s.item.0, s.src_in),
                word_cut: false,
            });
        }
    }
}

/// Keys of the joins of a cut (to check only the joins a change made).
pub fn join_keys(s: &Session, segs: &[Seg]) -> HashSet<String> {
    let mut m = Media::new(s);
    let pcs = pieces(segs, &mut m);
    pcs.iter().zip(pcs.iter().skip(1)).map(|(a, b)| join_key(a, b)).collect()
}

/// The structure problems of sequence `seq` of `p` (black, slivers, past the end).
pub fn structure_issues(s: &Session, p: &Project, seq: ItemId, segs: &[Seg]) -> Vec<Issue> {
    let mut out = Vec::new();
    structure(p, seq, segs, &Media::new(s), &mut out);
    out
}

/// Word-level similarity of two lines (longest common subsequence, 0..1).
fn similarity(a: &[&str], b: &[&str]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut prev = vec![0usize; b.len() + 1];
    for x in a {
        let mut cur = vec![0usize; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y { prev[j] + 1 } else { cur[j].max(prev[j + 1]) };
        }
        prev = cur;
    }
    2.0 * prev[b.len()] as f64 / (a.len() + b.len()) as f64
}

/// Check the cut of sequence `seq` (`segs` = its [`cut_list`]).
pub fn check(s: &Session, seq: ItemId, segs: &[Seg], scope: &Scope) -> (Info, Vec<Issue>) {
    let mut m = Media::new(s);
    let pcs = pieces(segs, &mut m);
    let mut issues = Vec::new();
    let mut info = Info { duration: segs.iter().map(|x| x.end).fold(0.0, f64::max), pieces: pcs.len(), ..Default::default() };
    info.sped = pcs.iter().filter(|p| !p.normal()).count();
    info.speech = pcs.iter().filter(|p| p.normal()).map(|p| p.t1 - p.t0).sum();
    structure(&s.project, seq, segs, &m, &mut issues);
    // joins
    for (a, b) in pcs.iter().zip(pcs.iter().skip(1)) {
        if !(a.normal() && b.normal()) || b.t0 - a.t1 > 0.5 || scope.skip_joins.contains(&join_key(a, b)) {
            continue;
        }
        if !(m.audio(a.item).ok() && m.audio(b.item).ok()) {
            continue;
        }
        info.joins += 1;
        if let Some(i) = check_join(a, b, &mut m) {
            info.bad_joins += 1;
            issues.push(i);
        }
    }
    let mut seen = HashSet::new();
    info.no_transcript = pcs.iter().filter(|p| m.words(p.item).is_none() && seen.insert(p.item)).map(|p| p.src.clone()).collect();
    if scope.cuts_only {
        return (info, issues);
    }
    // dead air
    for p in pcs.iter().filter(|p| p.normal()) {
        if !m.audio(p.item).ok() {
            continue;
        }
        let mut gaps = Vec::new();
        if let Some(ws) = m.words(p.item) {
            let kw = ws.words_in(p.b0, p.b1);
            let (Some(first), Some(last)) = (kw.first(), kw.last()) else { continue };
            gaps.push((p.b0, first.s));
            gaps.extend(kw.windows(2).map(|w| (w[0].e, w[1].s)));
            gaps.push((last.e, p.b1));
            gaps.retain(|(g0, g1)| g1 - g0 >= 1.0);
            match crate::audio_analysis::cached_for_item(m.s, p.item) {
                // the pauses the sound measured (what the builders cut) and its quiet runs: dead air is one of them
                // over 1 s, not a transcript gap that holds a breath, a laugh or a sound between two shorter quiets
                Some(an) => {
                    gaps = gaps
                        .iter()
                        .filter_map(|&(g0, g1)| {
                            an.pauses
                                .iter()
                                .map(|q| (q.0, q.1))
                                .chain(an.quiet.iter().map(|q| (q[0], q[1])))
                                .map(|q| (q.0.max(g0), q.1.min(g1)))
                                .filter(|q| q.1 - q.0 >= 1.0)
                                .max_by(|x, y| (x.1 - x.0).total_cmp(&(y.1 - y.0)))
                        })
                        .collect();
                }
                None => {
                    let au = m.audio(p.item);
                    gaps.retain(|(g0, g1)| au.loud_frac(*g0, *g1) <= 0.3);
                }
            }
        } else {
            let au = m.audio(p.item);
            if au.loud_frac(p.b0, p.b1) < 0.2 {
                continue;
            }
            let (i0, i1) = ((p.b0 / HOP) as i64, ((p.b1 / HOP) as i64).min(au.hops));
            let mut q0: Option<i64> = None;
            for k in i0..=i1 {
                let quiet = k < i1 && au.at(k, false).is_some_and(|x| x < au.speech);
                match (quiet, q0) {
                    (true, None) => q0 = Some(k),
                    (false, Some(a)) => {
                        if (k - a) as f64 * HOP >= 1.5 {
                            gaps.push((a as f64 * HOP, k as f64 * HOP));
                        }
                        q0 = None;
                    }
                    _ => {}
                }
            }
        }
        for (g0, g1) in gaps {
            info.dead_air += g1 - g0;
            issues.push(Issue {
                kind: "dead air",
                t: p.tl(g0),
                msg: format!("{:.1} s of silence ({}, source {g0:.2}-{g1:.2}): cut it, keep ~0.3 s", g1 - g0, p.segs()),
                key: format!("dead {}@{g0:.2}", p.item.0),
                word_cut: false,
            });
        }
    }
    // fillers and kept words
    let mut kept: Vec<(f64, Wd, usize)> = Vec::new();
    for (pi, p) in pcs.iter().enumerate() {
        if let Some(ws) = m.words(p.item) {
            kept.extend(ws.words_in(p.b0, p.b1).into_iter().map(|w| (p.tl(w.s), w.clone(), pi)));
        }
    }
    kept.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (t, w, pi) in kept.iter().filter(|(_, w, pi)| pcs[*pi].normal() && FILLERS.contains(&w.norm.as_str())) {
        // fused to a word (the analysis found no clean place to cut it): the builders leave it on purpose
        let fused = crate::audio_analysis::cached_for_item(m.s, pcs[*pi].item)
            .is_some_and(|an| an.filler_cuts.iter().any(|f| !f.keep.is_empty() && f.start < w.e && w.s < f.end));
        if fused {
            info.fillers_kept += 1;
            continue;
        }
        info.fillers += 1;
        issues.push(Issue {
            kind: "filler",
            t: *t,
            msg: format!("\"{}\" (seg {}, source {:.2}-{:.2}): cut it", w.text, pcs[*pi].i0, w.s, w.e),
            key: format!("filler {}@{:.2}", pcs[*pi].item.0, w.s),
            word_cut: false,
        });
    }
    // repeated lines: a sentence kept (mostly) twice
    let mut by: Vec<((ItemId, usize), Vec<(f64, Wd, usize)>)> = Vec::new();
    for k in &kept {
        let key = (pcs[k.2].item, k.1.sent);
        match by.iter_mut().find(|(x, _)| *x == key) {
            Some((_, v)) => v.push(k.clone()),
            None => by.push((key, vec![k.clone()])),
        }
    }
    let mut lines: Vec<(f64, String, ItemId, f64, String)> = Vec::new();
    for ((item, si), v) in &by {
        let total = m.words(*item).map_or(v.len(), |w| w.sent_len(*si).max(1));
        if v.len() >= 4 && v.len() as f64 >= 0.6 * total as f64 {
            let text = v.iter().map(|x| x.1.norm.as_str()).collect::<Vec<_>>().join(" ");
            lines.push((v[0].0, text, *item, v[0].1.s, pcs[v[0].2].src.clone()));
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut grams: HashMap<[String; 3], Vec<usize>> = HashMap::new();
    for i in 0..lines.len() {
        let ws: Vec<&str> = lines[i].1.split(' ').collect();
        let g: Vec<[String; 3]> = ws.windows(3).map(|w| [w[0].to_string(), w[1].to_string(), w[2].to_string()]).collect();
        let mut cands: Vec<usize> = g.iter().filter_map(|x| grams.get(x)).flatten().copied().collect();
        cands.sort_unstable();
        cands.dedup();
        for j in cands {
            let (o, l) = (&lines[j], &lines[i]);
            if o.2 == l.2 && (o.3 - l.3).abs() < 5.0 {
                continue;
            }
            let ow: Vec<&str> = o.1.split(' ').collect();
            if similarity(&ow, &ws) >= 0.75 {
                info.repeated += 1;
                let short: String = l.1.chars().take(60).collect();
                issues.push(Issue {
                    kind: "repeated line",
                    t: l.0,
                    msg: format!("\"{short}\" is said again (first at {}, {}): keep one take", tc(o.0), o.4),
                    key: format!("repeat {}@{:.2}", l.2.0, l.3),
                    word_cut: false,
                });
                break;
            }
        }
        for x in g {
            grams.entry(x).or_default().push(i);
        }
    }
    (info, issues)
}

/// Words said in `[a, b]` of `item`'s source, quoted and shortened (empty without a transcript).
pub(crate) fn said(s: &Session, item: ItemId, a: f64, b: f64) -> String {
    let mut m = Media::new(s);
    let Some(w) = m.words(item) else { return String::new() };
    let ws: Vec<&str> = w.words_in(a, b).iter().map(|w| w.text.as_str()).collect();
    if ws.is_empty() {
        return " (no words)".into();
    }
    let txt = ws.join(" ");
    let short: String = txt.chars().take(70).collect();
    format!(" \"{short}{}\"{}", if txt.chars().count() > 70 { "..." } else { "" }, if ws.len() > 12 { format!(" ({} words)", ws.len()) } else { String::new() })
}

// ------------------------------------------------------------------ command

const ORDER: &[&str] = &["structure", "join", "dead air", "filler", "repeated line"];

fn cut_check(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = u64_p(p, "sequence").map(ItemId).or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    let list = cut_list(&s.project, seq).ok_or_else(|| bad(CHECK, format!("item {} is not a sequence", seq.0)))?;
    let (info, mut issues) = check(s, seq, &list.segs, &Scope::default());
    issues.sort_by(|a, b| {
        let o = |k: &str| ORDER.iter().position(|x| *x == k).unwrap_or(9);
        o(a.kind).cmp(&o(b.kind)).then(a.t.total_cmp(&b.t))
    });
    let all = p.get("all").and_then(Value::as_bool).unwrap_or(false);
    let shown: Vec<String> = issues.iter().take(if all { usize::MAX } else { 12 }).map(|i| format!("@{} {}: {}", tc(i.t), i.kind, i.msg)).collect();
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for i in &issues {
        match kinds.iter_mut().find(|k| k.0 == i.kind) {
            Some(k) => k.1 += 1,
            None => kinds.push((i.kind, 1)),
        }
    }
    let verdict = if issues.is_empty() {
        "ok, cuts are clean".to_string()
    } else {
        format!("{} issue(s): {}", issues.len(), kinds.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", "))
    };
    let mut out = json!({
        "length": tc(info.duration),
        "pieces": info.pieces,
        "sped": info.sped,
        "joins": info.joins,
        "badJoins": info.bad_joins,
        "deadAir": r3(info.dead_air),
        "fillers": info.fillers,
        "repeatedLines": info.repeated,
        "issues": shown,
        "verdict": verdict,
    });
    if info.fillers_kept > 0 {
        out["fillersKept"] = json!(format!("{}, fused to a word: cutting one chops the word, so they stay", info.fillers_kept));
    }
    if issues.len() > shown.len() {
        out["more"] = json!(format!("{} more (all: true lists every one)", issues.len() - shown.len()));
    }
    if !info.no_transcript.is_empty() {
        out["noTranscript"] = json!(info.no_transcript);
    }
    Ok(out)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CHECK,
        label: "Cut Check",
        menu: &[],
        shortcut: None,
        params: r#"{"sequence":id?,"all":bool? (every issue; default the first 12)} -> {length, pieces, joins, badJoins, deadAir, fillers, repeatedLines, issues:["@m:ss.ss kind: what + fix"], verdict}: a full text audit of how cleanly the sequence is cut (joins, dead air, fillers, retakes left, black, slivers); local, no images"#,
        enabled: crate::commands::has_seq,
        run: cut_check,
        journal: false,
    }]
}
