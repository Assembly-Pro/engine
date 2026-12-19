//! The clean-cut rules (Cut Lab 2026-12-01/02, chosen by ear): where speech is cut, and how much of each pause stays.
//!
//! - **Pauses come from the sound**, never from gaps in the transcript: a pause is a run of quiet 10 ms frames
//!   (40 ms smoothing) of at least [`PAUSE_MIN`], quiet = below the floor + 30% of the floor-to-speech range of the
//!   30 s around it (10th and 70th percentile; a recording's quiet and loud stretches each get their own). A
//!   breath, a lip smack or someone else's quiet "yeah" splits a pause, so a cut never takes sound that is there.
//! - **How much of a pause stays** depends on what it follows (the transcript's punctuation, the best cheap signal
//!   for "a beat" vs "dead air"): after a speaker change, pauses over 1 s become 0.65 s; after a full stop or a
//!   question, over 0.8 s become 0.5 s; mid-sentence, over 0.5 s become 0.25 s.
//! - **The join**: the middle of the pause goes; 55% of what stays is kept after the last sound and 45% before the
//!   next; each edge sits at least [`GUARD`] inside the quiet. The cut commands add a short crossfade at every join
//!   ([`FADE_FRAMES`] frames, centred, constant power), so a join never pops.
//! - **um / uh, "most, not all"**: a filler is cut only where that is clean. A side with a pause is cut in that pause
//!   (the pause rules above set what stays of the silence before + after it); a side glued to a word is cut at
//!   that word's real onset, found in the sound (the biggest change in the sound and a dip in level within 80 ms,
//!   from the filler's own sound: the steady, one-pitch voiced run where the transcript marks it,
//!   at a point where no sound runs through the cut). No clean onset: the filler stays. A filler that is part of
//!   the delivery stays too (one that opens an answer after a question or a new speaker's turn, a thinking "um"
//!   alone between two sentences). Every filler left in is reported with why.
//!
//! [`measure`] runs once with the audio analysis (cached, [`crate::audio_analysis`]); [`plan`] runs per command.

use serde_json::{Value, json};

use crate::audio_analysis::{FILLERS, Features, FillerCut, InWord};

/// Analysis frame (seconds).
const HOP: f64 = 0.01;
/// The shortest pause.
pub(crate) const PAUSE_MIN: f64 = 0.15;
/// Quiet = below floor + this share of the floor-to-speech range.
const QUIET_FRAC: f64 = 0.30;
/// How far each cut edge stays inside the quiet.
const GUARD: f64 = 0.06;
/// The smallest cut worth making.
const MIN_REMOVE: f64 = 0.08;
/// Share of the kept pause after the last sound.
const LEAD_SHARE: f64 = 0.55;
/// A shorter quiet next to a filler is a clean break to cut in, not a pause to keep.
const MIN_SIDE: f64 = 0.12;
/// A thinking "um" between two sentences has at least this much quiet on both sides.
const BEAT_ALONE: f64 = 0.35;
/// How far from a filler's edge the next word's real onset is looked for.
const ONSET_WIN: f64 = 0.08;
/// The stretch the quiet threshold is measured over (frames), and how often it is measured again.
const LEVEL_WIN: usize = 3000;
const LEVEL_HOP: usize = 500;
/// A filler's sound: a steady voiced run (articulation change under the speaker's 40th percentile, pitch within
/// [`PITCH_ST`] semitones), [`RUN_MIN`]..[`RUN_MAX`] long, within [`REF_TOL`] of the transcript's span.
const RUN_MIN: f64 = 0.15;
const RUN_MAX: f64 = 1.2;
const PITCH_ST: f64 = 0.9;
const REF_TOL: f64 = 0.25;

/// Crossfade at every join the cut commands make (frames; 2 at 30 fps = 67 ms).
pub(crate) const FADE_FRAMES: i64 = 2;

pub(crate) const SPEAKER_CHANGE: &str = "speaker_change";
pub(crate) const QUESTION: &str = "question";
pub(crate) const SENTENCE_END: &str = "sentence_end";
pub(crate) const MID: &str = "mid";

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn norm(w: &str) -> String {
    w.chars().flat_map(char::to_lowercase).filter(|c| c.is_ascii_alphanumeric() || *c == '\'').collect()
}

/// An um / uh (a sound filler, not a word such as "like").
pub(crate) fn is_sound_filler(text: &str) -> bool {
    FILLERS.contains(&norm(text).as_str())
}

fn percentile(v: &[f32], p: f64) -> Option<f64> {
    let mut v: Vec<f32> = v.to_vec();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let i = ((v.len() - 1) as f64 * p / 100.0).round() as usize;
    v.get(i.min(v.len() - 1)).map(|x| f64::from(*x))
}

fn runs(mask: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, v) in mask.iter().enumerate() {
        match (*v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, mask.len()));
    }
    out
}

/// The class of a pause at `mid`, from the words around it (`skip_fillers`: um / uh ignored).
pub(crate) fn classify(words: &[InWord], mid: f64, skip_fillers: bool) -> &'static str {
    let mut ws = words.iter().filter(|w| !skip_fillers || !is_sound_filler(&w.text));
    let (mut prev, mut next) = (None, None);
    for w in ws.by_ref() {
        if w.start < mid {
            prev = Some(w);
        } else {
            next = Some(w);
            break;
        }
    }
    let (Some(a), Some(b)) = (prev, next) else { return MID };
    if a.speaker != b.speaker {
        return SPEAKER_CHANGE;
    }
    let t = a.text.trim_end();
    if t.ends_with('?') {
        QUESTION
    } else if t.ends_with(['.', '!']) {
        SENTENCE_END
    } else {
        MID
    }
}

// ------------------------------------------------------------------ measuring (once, with the analysis)

/// The sound's articulation: mel-cepstrum coefficients 1-12 of 25 ms windows of the 8 kHz sound.
struct Cepstrum {
    window: Vec<f64>,
    cos: Vec<Vec<f64>>,
    sin: Vec<Vec<f64>>,
    mel: Vec<Vec<f64>>,
    dct: Vec<Vec<f64>>,
}

const WIN: usize = 200;
const BINS: usize = WIN / 2 + 1;
const MELS: usize = 26;
const CEPS: usize = 12;

impl Cepstrum {
    fn new() -> Self {
        let tau = std::f64::consts::TAU;
        let window: Vec<f64> = (0..WIN).map(|n| 0.5 - 0.5 * (tau * n as f64 / WIN as f64).cos()).collect();
        let cos = (0..BINS).map(|k| (0..WIN).map(|n| (tau * (k * n) as f64 / WIN as f64).cos()).collect()).collect();
        let sin = (0..BINS).map(|k| (0..WIN).map(|n| (tau * (k * n) as f64 / WIN as f64).sin()).collect()).collect();
        let hz_mel = |f: f64| 2595.0 * (1.0 + f / 700.0).log10();
        let mel_hz = |m: f64| 700.0 * (10f64.powf(m / 2595.0) - 1.0);
        let top = hz_mel(4000.0);
        let edges: Vec<f64> = (0..MELS + 2).map(|i| mel_hz(top * i as f64 / (MELS + 1) as f64)).collect();
        let mel = (0..MELS)
            .map(|m| {
                let (lo, c, hi) = (edges[m], edges[m + 1], edges[m + 2]);
                (0..BINS)
                    .map(|k| {
                        let f = k as f64 * 8000.0 / WIN as f64;
                        if f <= lo || f >= hi {
                            0.0
                        } else if f <= c {
                            (f - lo) / (c - lo).max(1e-9)
                        } else {
                            (hi - f) / (hi - c).max(1e-9)
                        }
                    })
                    .collect()
            })
            .collect();
        let dct = (1..=CEPS)
            .map(|q| (0..MELS).map(|m| (std::f64::consts::PI * q as f64 * (m as f64 + 0.5) / MELS as f64).cos() * (2.0 / MELS as f64).sqrt()).collect())
            .collect();
        Cepstrum { window, cos, sin, mel, dct }
    }

    /// Coefficients of 10 ms frame `k` (window centred on the frame).
    fn frame(&self, lo: &[f32], k: usize) -> [f64; CEPS] {
        let c = (k * 80 + 40) as i64;
        let x: Vec<f64> = (0..WIN)
            .map(|n| {
                let i = c - (WIN / 2) as i64 + n as i64;
                let s = if i >= 0 { lo.get(i as usize).copied().map_or(0.0, f64::from) } else { 0.0 };
                s * self.window.get(n).copied().unwrap_or(0.0)
            })
            .collect();
        let power: Vec<f64> = self
            .cos
            .iter()
            .zip(&self.sin)
            .map(|(cs, sn)| {
                let (mut re, mut im) = (0.0, 0.0);
                for ((v, a), b) in x.iter().zip(cs).zip(sn) {
                    re += v * a;
                    im -= v * b;
                }
                re * re + im * im
            })
            .collect();
        let logmel: Vec<f64> = self.mel.iter().map(|w| 10.0 * (w.iter().zip(&power).map(|(a, b)| a * b).sum::<f64>().max(1e-10)).log10()).collect();
        let mut out = [0.0; CEPS];
        for (o, d) in out.iter_mut().zip(&self.dct) {
            *o = d.iter().zip(&logmel).map(|(a, b)| a * b).sum();
        }
        out
    }
}

/// What [`measure`] finds.
pub(crate) struct Measured {
    pub pause_db: f64,
    pub pauses: Vec<(f64, f64, String)>,
    pub fillers: Vec<FillerCut>,
}

struct Sound<'a> {
    sm: Vec<f32>,
    loud: Vec<bool>,
    /// (floor, speech) per [`LEVEL_HOP`] frames.
    levels: Vec<(f64, f64)>,
    f: &'a Features,
    ceps: Cepstrum,
    memo: std::collections::HashMap<usize, [f64; CEPS]>,
}

impl Sound<'_> {
    fn n(&self) -> usize {
        self.sm.len()
    }

    fn lvl(&self, k: usize) -> f64 {
        self.sm.get(k).map_or(-120.0, |x| f64::from(*x))
    }

    fn is_loud(&self, k: usize) -> bool {
        self.loud.get(k).copied().unwrap_or(false)
    }

    fn fr(&self, t: f64) -> usize {
        ((t / HOP).max(0.0) as usize).min(self.n().saturating_sub(1))
    }

    /// The floor and speech level around frame `k`.
    fn at(&self, k: usize) -> (f64, f64) {
        self.levels.get(k / LEVEL_HOP).or(self.levels.last()).copied().unwrap_or((-60.0, -40.0))
    }

    /// The filler's own sound near the transcript's span `[t0, t1]`: the first steady voiced run (one pitch, the
    /// mouth holding one shape) within [`REF_TOL`] of it, widened while the sound stays steady (<= 120 ms a side).
    fn steady_run(&mut self, t0: f64, t1: f64, thr: f64) -> Option<(usize, usize)> {
        let (a, b) = (self.fr(t0 - REF_TOL - RUN_MAX - 0.1), self.fr(t1 + REF_TOL + RUN_MAX + 0.1));
        let mut mask: Vec<bool> = (a..b).map(|k| self.is_loud(k) && self.f.pitch(k) > 0.0 && self.fs(k) < thr).collect();
        // bridge gaps of up to 2 frames
        let on: Vec<usize> = mask.iter().enumerate().filter(|(_, v)| **v).map(|(i, _)| i).collect();
        for w in on.windows(2) {
            if let [p, q] = w
                && q - p > 1
                && q - p <= 3
            {
                for m in mask.iter_mut().take(*q).skip(*p) {
                    *m = true;
                }
            }
        }
        let lim = 1.6 * thr;
        for (i, j) in runs(&mask) {
            let (i, j) = (a + i, a + j);
            let dur = (j - i) as f64 * HOP;
            if !(RUN_MIN..=RUN_MAX).contains(&dur) {
                continue;
            }
            let st: Vec<f64> = (i..j).map(|k| self.f.pitch(k)).filter(|p| *p > 0.0).map(|p| 12.0 * p.log2()).collect();
            if st.len() < 5 {
                continue;
            }
            let m = st.iter().sum::<f64>() / st.len() as f64;
            if (st.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / st.len() as f64).sqrt() > PITCH_ST {
                continue;
            }
            let mut s = i;
            while s + 12 > i && s > 0 && self.is_loud(s - 1) && self.fs(s - 1) < lim {
                s -= 1;
            }
            let mut e = j;
            while e < j + 12 && e < self.n() && self.is_loud(e) && self.fs(e) < lim {
                e += 1;
            }
            if (s as f64 * HOP) - REF_TOL < t1 && t0 < (e as f64 * HOP) + REF_TOL {
                return Some((s, e));
            }
        }
        None
    }

    /// The quiet run touching frame `k` (starting within 4 frames), going right (`dir` > 0) or left.
    fn quiet_run(&self, k: usize, dir: i32) -> Option<[f64; 2]> {
        let n = self.n();
        if dir > 0 {
            let mut s = k;
            while s < (k + 4).min(n) && self.is_loud(s) {
                s += 1;
            }
            if s >= n || self.is_loud(s) {
                return None;
            }
            let mut e = s;
            while e < n && !self.is_loud(e) {
                e += 1;
            }
            Some([s as f64 * HOP, e as f64 * HOP])
        } else {
            let mut e = k.min(n);
            while e > k.saturating_sub(4) && e > 0 && self.is_loud(e - 1) {
                e -= 1;
            }
            if e == 0 || self.is_loud(e - 1) {
                return None;
            }
            let mut s = e;
            while s > 0 && !self.is_loud(s - 1) {
                s -= 1;
            }
            Some([s as f64 * HOP, e as f64 * HOP])
        }
    }

    fn ceps(&mut self, k: usize) -> [f64; CEPS] {
        if let Some(c) = self.memo.get(&k) {
            return *c;
        }
        let c = self.ceps.frame(self.f.lo(), k);
        self.memo.insert(k, c);
        c
    }

    fn flux(&mut self, k: usize) -> f64 {
        if k == 0 {
            return 0.0;
        }
        let (a, b) = (self.ceps(k - 1), self.ceps(k));
        a.iter().zip(&b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt()
    }

    /// Articulation change at `k`, smoothed over 50 ms.
    fn fs(&mut self, k: usize) -> f64 {
        let ks: Vec<usize> = (k.saturating_sub(2)..=k + 2).filter(|j| *j < self.n()).collect();
        let n = ks.len().max(1) as f64;
        ks.into_iter().map(|j| self.flux(j)).sum::<f64>() / n
    }

    /// No sound runs through a cut edge at `t` (kept audio on the `before` side, or after).
    fn clean_at(&self, t: f64, before: bool) -> bool {
        let (floor, speech) = self.at((t / HOP).max(0.0) as usize);
        let sound = (floor + 15.0).max(speech - 25.0);
        let w = |t0: f64, t1: f64| -> Vec<f64> {
            let a = (t0 / HOP).max(0.0) as usize;
            let b = ((t1 / HOP).max(0.0) as usize).max(a + 1);
            (a..b).map(|k| self.lvl(k)).collect()
        };
        let (k, d) = if before { (w(t - 0.02, t), w(t, t + 0.03)) } else { (w(t, t + 0.02), w(t - 0.03, t)) };
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let both: Vec<f64> = k.iter().chain(&d).copied().collect();
        let (mn, mx) = both.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
        !(mean(&k) > sound && mean(&d) > sound && mn > mx - 10.0)
    }

    fn robust_clean(&self, t: f64, before: bool) -> bool {
        [-0.01, 0.0, 0.01].iter().all(|d| self.clean_at(t + d, before))
    }

    /// The real boundary near `t`: among points within [`ONSET_WIN`] where no sound runs through the cut, the one
    /// with the biggest rise in articulation change and the lowest level. None: no clean point.
    fn onset(&mut self, t: f64, before: bool, thr: f64) -> Option<f64> {
        let k0 = (((t - ONSET_WIN) / HOP).max(0.0) as usize).max(1);
        let k1 = (((t + ONSET_WIN) / HOP).max(0.0) as usize).min(self.n().saturating_sub(2));
        let mut best: Option<(f64, f64)> = None;
        for k in k0..k1 {
            let tt = k as f64 * HOP + HOP / 2.0;
            if !self.robust_clean(tt, before) {
                continue;
            }
            let (a, b) = (self.fs(k - 1), self.fs(k + 1));
            let rise = if before { a - b } else { b - a };
            let score = rise / (thr + 1e-6) - (self.lvl(k) - self.at(k).0) / 20.0;
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, tt));
            }
        }
        best.map(|(_, t)| r3(t))
    }
}

/// Why a filler is part of the delivery (it stays), if it is.
fn delivery(words: &[InWord], start: f64, end: f64, l: Option<[f64; 2]>, r: Option<[f64; 2]>) -> Option<&'static str> {
    let real = |w: &&InWord| !is_sound_filler(&w.text);
    let p = words.iter().filter(real).rfind(|w| w.start < start - 0.02)?;
    let n = words.iter().filter(real).find(|w| w.start >= end - 0.05);
    let t = p.text.trim_end();
    if t.ends_with('?') {
        return Some("opens an answer after a question");
    }
    if n.is_some_and(|n| n.speaker != p.speaker) {
        return Some("opens a new speaker's turn");
    }
    let long = |q: Option<[f64; 2]>| q.is_some_and(|q| q[1] - q[0] >= BEAT_ALONE);
    (t.ends_with(['.', '!', '?']) && long(l) && long(r)).then_some("a thinking beat between two sentences")
}

/// The clean-cut rules' input, from the analysis features (`e` = 10 ms levels) and the transcript words (sorted).
pub(crate) fn measure(f: &Features, e: &[f32], words: &[InWord]) -> Measured {
    let nf = e.len();
    // 40 ms smoothing, centred on the frame's end
    let sm: Vec<f32> = (0..nf)
        .map(|k| {
            let w = e.get(k.saturating_sub(1)..(k + 3).min(nf)).unwrap_or(&[]);
            w.iter().sum::<f32>() / w.len().max(1) as f32
        })
        .collect();
    // floor (10th percentile) and speech (70th) of the 30 s around each stretch of 5 s
    let levels: Vec<(f64, f64)> = (0..nf.div_ceil(LEVEL_HOP))
        .map(|j| {
            let c = j * LEVEL_HOP + LEVEL_HOP / 2;
            let (a, b) = (c.saturating_sub(LEVEL_WIN / 2), (c + LEVEL_WIN / 2).min(nf));
            let valid: Vec<f32> = sm.get(a..b).unwrap_or(&[]).iter().copied().filter(|x| *x > -95.0).collect();
            let floor = percentile(&valid, 10.0).unwrap_or(-60.0);
            (floor, percentile(&valid, 70.0).unwrap_or(floor + 20.0))
        })
        .collect();
    let thr_at = |k: usize| levels.get(k / LEVEL_HOP).map_or(-40.0, |(f, s)| f + QUIET_FRAC * (s - f));
    let loud: Vec<bool> = sm.iter().enumerate().map(|(k, x)| f64::from(*x) >= thr_at(k)).collect();
    let mut thrs: Vec<f32> = (0..levels.len()).map(|j| thr_at(j * LEVEL_HOP) as f32).collect();
    thrs.sort_by(f32::total_cmp);
    let pause_db = thrs.get(thrs.len() / 2).map_or(-40.0, |x| f64::from(*x));
    let quiet: Vec<bool> = loud.iter().map(|l| !l).collect();
    let pauses = runs(&quiet)
        .into_iter()
        .filter(|(a, b)| (b - a) as f64 * HOP >= PAUSE_MIN - 1e-9)
        .map(|(a, b)| {
            let (s, e) = (a as f64 * HOP, b as f64 * HOP);
            (r3(s), r3(e), classify(words, (s + e) / 2.0, false).to_string())
        })
        .collect();
    let mut snd = Sound { sm, loud, levels, f, ceps: Cepstrum::new(), memo: Default::default() };
    let fills: Vec<&InWord> = words.iter().filter(|w| is_sound_filler(&w.text)).collect();
    // how much the sound changes in this speaker's voiced speech around the fillers (40th percentile)
    let mut pool: Vec<f32> = Vec::new();
    for w in &fills {
        let (a, b) = (snd.fr(w.start - 0.5), snd.fr(w.end + 0.5));
        for k in a..b {
            if snd.is_loud(k) && f.pitch(k) > 0.0 {
                pool.push(snd.fs(k) as f32);
            }
        }
    }
    let thr = percentile(&pool, 40.0).unwrap_or(1.0);
    let mut fillers = Vec::new();
    for w in fills {
        // its sound: the steady voiced run where the transcript marks it, else the transcript's span clipped to
        // the loud frames in it
        let (mut i, mut j) = (snd.fr(w.start), snd.fr(w.end).max(snd.fr(w.start) + 1));
        if let Some(run) = snd.steady_run(w.start, w.end, thr) {
            (i, j) = run;
        } else {
            let lf: Vec<usize> = (i..j).filter(|k| snd.is_loud(*k)).collect();
            if let (Some(a), Some(b)) = (lf.first(), lf.last()) {
                (i, j) = (*a, b + 1);
            }
        }
        let (start, end) = (r3(i as f64 * HOP), r3(j as f64 * HOP));
        // two transcript fillers in one sound are one filler
        if fillers.last().is_some_and(|p: &FillerCut| start < p.end) {
            continue;
        }
        let (mut l, mut r) = (snd.quiet_run(i, -1), snd.quiet_run(j, 1));
        let (mut lo, mut ro) = (start, end);
        let (mut gap_l, mut gap_r) = (false, false);
        if let Some(q) = l.filter(|q| q[1] - q[0] < MIN_SIDE) {
            (lo, l, gap_l) = (r3((q[0] + q[1]) / 2.0), None, true);
        }
        if let Some(q) = r.filter(|q| q[1] - q[0] < MIN_SIDE) {
            (ro, r, gap_r) = (r3((q[0] + q[1]) / 2.0), None, true);
        }
        let mut fc = FillerCut { text: w.text.clone(), start, end, lo, ro, quiet_l: l, quiet_r: r, ..Default::default() };
        if let Some(why) = delivery(words, start, end, l, r) {
            fc.keep = why.into();
        } else {
            let lo = if l.is_none() && !gap_l { snd.onset(lo, true, thr) } else { Some(lo) };
            let ro = if r.is_none() && !gap_r { snd.onset(ro, false, thr) } else { Some(ro) };
            match (lo, ro) {
                (Some(a), Some(b)) => (fc.lo, fc.ro) = (a, b),
                _ => fc.keep = "glued to a word with no clean place to cut in the sound".into(),
            }
        }
        let mid = match (l, r) {
            (Some(a), Some(b)) => (a[0] + b[1]) / 2.0,
            (Some(a), None) | (None, Some(a)) => (a[0] + a[1]) / 2.0,
            (None, None) => (start + end) / 2.0,
        };
        fc.class = classify(words, mid, true).to_string();
        fillers.push(fc);
    }
    Measured { pause_db, pauses, fillers }
}

// ------------------------------------------------------------------ planning (per command)

/// What a cut command asked for.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rules {
    /// Remove pauses: None = no; Some(None) = the rules by class; Some(Some(x)) = pauses over x s (any class).
    pub pauses: Option<Option<f64>>,
    /// Kept air at every shortened pause (overrides the class's).
    pub keep: Option<f64>,
    /// The um / uh to remove (normalised words); empty = none.
    pub fillers: Vec<String>,
}

impl Rules {
    /// (longer than this is shortened, to this).
    fn rule(&self, class: &str) -> (f64, f64) {
        let (over, keep): (f64, f64) = match class {
            SPEAKER_CHANGE => (1.0, 0.65),
            SENTENCE_END | QUESTION => (0.8, 0.5),
            _ => (0.5, 0.25),
        };
        let (over, keep) = match self.pauses {
            Some(Some(x)) => (x, keep.min(x)),
            Some(None) => (over, keep),
            None => (f64::INFINITY, keep),
        };
        (over, self.keep.unwrap_or(keep))
    }

    /// Seconds of a `dur` pause of `class` that stay.
    fn kept(&self, class: &str, dur: f64) -> f64 {
        let (over, k) = self.rule(class);
        let k = if dur > over { k } else { dur };
        if k < dur { k.max(2.0 * GUARD + 0.02).min(dur) } else { dur }
    }
}

/// The pause cuts inside source range `[a, b]` (source out, source in): the middle of each pause the rules shorten,
/// each edge at least [`GUARD`] inside the quiet. None when `rules` keeps pauses.
pub(crate) fn pause_cuts(an: &crate::audio_analysis::Analysis, a: f64, b: f64, rules: &Rules) -> Vec<(f64, f64)> {
    if rules.pauses.is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (s, e, class) in an.pauses.iter().filter(|(s, e, _)| inside(*s, *e, a, b)) {
        let dur = e - s;
        let keep = rules.kept(class, dur);
        if dur - keep < MIN_REMOVE {
            continue;
        }
        let o = s + GUARD.max(LEAD_SHARE * keep);
        let i = e - GUARD.max(keep - (o - s));
        if i - o >= MIN_REMOVE {
            out.push((o, i));
        }
    }
    out
}

/// A heard pause the pause rules can shorten inside source range `[a, b]` (not at its edges).
fn inside(s: f64, e: f64, a: f64, b: f64) -> bool {
    s > a + 0.05 && e < b - 0.05
}

/// The heard pauses inside source range `[a, b]` the pause cuts look at: (start, end).
pub(crate) fn inner_pauses(an: &crate::audio_analysis::Analysis, a: f64, b: f64) -> impl Iterator<Item = (f64, f64)> + '_ {
    an.pauses.iter().filter(move |(s, e, _)| inside(*s, *e, a, b)).map(|(s, e, _)| (*s, *e))
}

/// One cut: source out, source in, out point exact (it sits right at a sound), in point exact.
type Cut = (f64, f64, bool, bool);

/// The cut plan of one kept range.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// Heard pieces: (source in, frames).
    pub pieces: Vec<(f64, i64)>,
    pub pauses_cut: usize,
    pub fillers_cut: usize,
    /// Fillers that stay: {text, source: [start, end], why}.
    pub left_in: Vec<Value>,
}

/// The heard pieces of source range `[a, b]` under `rules` (`fps`: the timeline's frames per second). Piece
/// lengths are whole frames; where a cut sits right at a sound (a filler cut at a word's onset) that point stays
/// exact and the piece's other end, in quiet, takes the rounding.
pub(crate) fn plan(an: &crate::audio_analysis::Analysis, a: f64, b: f64, rules: &Rules, fps: f64) -> Plan {
    let mut out = Plan::default();
    let mut cuts: Vec<Cut> = Vec::new();
    let mut regions: Vec<(f64, f64)> = Vec::new();
    if !rules.fillers.is_empty() {
        for f in &an.filler_cuts {
            if f.start < a + 0.1 || f.end > b - 0.1 || !rules.fillers.contains(&norm(&f.text)) {
                continue;
            }
            let left = |why: &str| json!({"text": f.text, "source": [r3(f.start), r3(f.end)], "why": why});
            if !f.keep.is_empty() {
                out.left_in.push(left(&f.keep));
                continue;
            }
            if f.quiet_l.is_some_and(|q| q[0] < a + 0.05) || f.quiet_r.is_some_and(|q| q[1] > b - 0.05) {
                out.left_in.push(left("at the edge of the kept range"));
                continue;
            }
            let dur = match (f.quiet_l, f.quiet_r) {
                (Some(l), Some(r)) => (l[1] - l[0]) + (r[1] - r[0]),
                (Some(q), None) | (None, Some(q)) => q[1] - q[0],
                (None, None) => 0.0,
            };
            let keep = if dur > 0.0 { rules.kept(&f.class, dur) } else { 0.0 };
            let (o, i) = match (f.quiet_l, f.quiet_r) {
                (Some(l), Some(r)) => {
                    let o: f64 = (l[0] + GUARD.max(LEAD_SHARE * keep)).min(l[1] - 0.01);
                    let rest = GUARD.max(keep - (o - l[0]));
                    (o, (r[1] - rest).max(r[0]))
                }
                (Some(l), None) => (l[0] + keep.max(GUARD).min(l[1] - l[0]), f.ro),
                (None, Some(r)) => (f.lo, r[1] - keep.max(GUARD).min(r[1] - r[0])),
                (None, None) => (f.lo, f.ro),
            };
            if i - o < 0.05 {
                out.left_in.push(left("too short to cut"));
                continue;
            }
            cuts.push((o, i, f.quiet_l.is_none(), f.quiet_r.is_none()));
            regions.push((f.quiet_l.map_or(o, |q| q[0]).min(o) - 0.01, f.quiet_r.map_or(i, |q| q[1]).max(i) + 0.01));
            out.fillers_cut += 1;
        }
    }
    for (o, i) in pause_cuts(an, a, b, rules) {
        if !regions.iter().any(|(r0, r1)| o < *r1 && *r0 < i) {
            cuts.push((o, i, false, false));
            out.pauses_cut += 1;
        }
    }
    cuts.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut merged: Vec<Cut> = Vec::new();
    for c in cuts {
        if let Some(m) = merged.last_mut()
            && c.0 <= m.1 + 0.02
        {
            if c.1 >= m.1 {
                m.3 = c.3;
            }
            m.1 = m.1.max(c.1);
            continue;
        }
        merged.push(c);
    }
    let fps = if fps.is_finite() && fps > 0.0 { fps } else { 30.0 };
    let frames = |len: f64| ((len * fps).round() as i64).max(1);
    let (mut at, mut at_exact) = (a, false);
    for (o, i, exact_o, exact_i) in merged {
        if o <= at {
            continue;
        }
        // an exact out point: the piece's in point (in quiet) takes the frame rounding
        let n = frames(o - at);
        if exact_o && !at_exact {
            at = o - n as f64 / fps;
        }
        out.pieces.push((at, n));
        (at, at_exact) = (i, exact_i);
    }
    if b > at {
        out.pieces.push((at, frames(b - at)));
    }
    out
}

#[cfg(test)]
#[path = "clean_cut_tests.rs"]
mod tests;
