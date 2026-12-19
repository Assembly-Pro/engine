//! Basic audio analysis of a spoken source file, made once and cached (no AI, no models, local):
//! where each word's sound really ends (tail) and starts (onset), quiet stretches a cut can land
//! in, breaths and laughs between words, and each speaker's natural pause. The cut commands use it
//! to put every cut at a clean point ([`crate::audio_snap`]).
//!
//! Inputs: the item's transcript word timings + the file's sound (mono, 16 kHz): a 10 ms level,
//! the level above 4 kHz (breath noise) and a cheap voicing check (normalised autocorrelation at
//! 8 kHz) on the frames between words.
//!
//! The cache file (`<media cache>/Audio Analysis/<file name>.<key>.audio.json`, `key` = file size,
//! modified time and transcript) has this shape:
//! `{version, tier: "basic", source, duration, made_s, key, levels: {floor_db, speech_db},
//!   speakers: {"<id>": {pause_med, pause_p90}}, words: [[start, end, text, speaker, safe_in, safe_out, joined_next]],
//!   events: [[laugh|breath|filler|stutter, start, end]], quiet: [[start, end]], untranscribed: [[start, end]],
//!   pauses: [[start, end, class]], filler_cuts: [{text, start, end, keep?, lo, ro, quiet_l, quiet_r, class}]}`
//! (seconds, media time; `levels.voice_db` = the median level under the words). `pauses` and `filler_cuts` are
//! the clean-cut rules' input ([`crate::clean_cut`]).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use assembly_project::{ItemId, ItemKind, MediaRef};
use serde::{Deserialize, Serialize};

use crate::Session;

/// Analysis sample rate.
pub const SR: u32 = 16_000;
/// Frame hop (seconds) and samples per frame.
const HOP: f64 = 0.01;
const FRAME: usize = 160;
/// Longest file analysed (seconds); the rest of a longer file is left out.
const MAX_SECONDS: f64 = 6.0 * 3600.0;
const VERSION: u32 = 3;
/// The first analysis version with the clean-cut rules' measures (`pauses`, `filler_cuts`).
pub(crate) const CLEAN_CUT_VERSION: u32 = 3;

pub(crate) const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "hm", "mhm", "mm"];

/// One transcript word (media seconds).
#[derive(Clone, Debug, PartialEq)]
pub struct InWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Levels {
    pub floor_db: f64,
    pub speech_db: f64,
    /// The median level under the transcript's words (the voice).
    #[serde(default)]
    pub voice_db: f64,
    /// Below this a 10 ms frame (smoothed over 40 ms) is quiet for the clean-cut rules: the floor (10th
    /// percentile) + 30% of the floor-to-speech (70th percentile) range.
    #[serde(default)]
    pub pause_db: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeakerPause {
    /// Median and 90th percentile of the heard pause between this speaker's words (0.12-3 s).
    pub pause_med: f64,
    pub pause_p90: f64,
}

/// `[start, end, text, speaker, safe_in, safe_out, joined_next]`.
pub type AWord = (f64, f64, String, u32, f64, f64, bool);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub version: u32,
    pub tier: String,
    pub source: String,
    pub duration: f64,
    #[serde(default)]
    pub made_s: f64,
    #[serde(default)]
    pub key: String,
    pub levels: Levels,
    pub speakers: BTreeMap<String, SpeakerPause>,
    pub words: Vec<AWord>,
    /// `(kind, start, end)`: laugh | breath | filler | stutter.
    pub events: Vec<(String, f64, f64)>,
    /// Runs (>= 20 ms) where nothing sounds: clean places for a cut.
    pub quiet: Vec<[f64; 2]>,
    /// Runs (>= 30 ms) as loud as the voice (within 12 dB of its median level, and at speech level) away
    /// from every word: speech the transcript has no words for (crosstalk, a dropped word), music, a bang.
    #[serde(default)]
    pub untranscribed: Vec<[f64; 2]>,
    /// The pauses heard in the sound (the clean-cut rules): quiet runs >= [`PAUSE_MIN`] below
    /// [`Levels::pause_db`], each with the class the transcript gives it: "speaker_change", "question",
    /// "sentence_end" or "mid".
    #[serde(default)]
    pub pauses: Vec<(f64, f64, String)>,
    /// How each transcript um / uh can be cut cleanly (or why it stays).
    #[serde(default)]
    pub filler_cuts: Vec<FillerCut>,
}

/// A transcript filler (um, uh) located in the sound, and the clean cut around it ("most, not all"): where a
/// side has quiet, the cut goes in that quiet; where the filler runs straight into a word, the cut goes at that
/// word's real onset found in the sound. A filler with no clean place to cut, or one that is part of the
/// delivery, stays (`keep` says why).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FillerCut {
    pub text: String,
    /// Its sound (media seconds).
    pub start: f64,
    pub end: f64,
    /// Why it stays; empty when it can be cut.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub keep: String,
    /// The cut's out / in point where that side has no pause to keep (a short gap's middle, or the
    /// neighbouring word's real onset).
    pub lo: f64,
    pub ro: f64,
    /// The pause before / after it (>= 0.12 s of quiet), if any.
    pub quiet_l: Option<[f64; 2]>,
    pub quiet_r: Option<[f64; 2]>,
    /// The class of the pause the cut leaves (from the words around it, fillers ignored).
    pub class: String,
}

impl Analysis {
    /// The natural pause of `speaker` (median, p90), with defaults for a speaker with few pauses.
    pub fn pause(&self, speaker: u32) -> (f64, f64) {
        self.speakers.get(&speaker.to_string()).map_or((0.3, 1.0), |s| (s.pause_med, s.pause_p90))
    }
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn norm(w: &str) -> String {
    w.chars().flat_map(char::to_lowercase).filter(|c| c.is_ascii_alphanumeric() || *c == '\'').collect()
}

/// Runs of `true` as `(i0, i1)` (end exclusive).
fn runs(mask: impl IntoIterator<Item = bool>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    let mut n = 0;
    for (i, v) in mask.into_iter().enumerate() {
        match (v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
        n = i + 1;
    }
    if let Some(s) = start {
        out.push((s, n));
    }
    out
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

fn semitones(hz: f64) -> f64 {
    12.0 * (hz.max(1.0) / 100.0).log2()
}

/// A second-order high-pass section (RBJ cookbook).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn highpass(f0: f64, q: f64, sr: f64) -> Self {
        let w0 = std::f64::consts::TAU * f0 / sr;
        let (c, alpha) = (w0.cos(), w0.sin() / (2.0 * q));
        let a0 = 1.0 + alpha;
        Biquad { b: [(1.0 + c) / 2.0 / a0, -(1.0 + c) / a0, (1.0 + c) / 2.0 / a0], a: [-2.0 * c / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Per-frame signal features, fed in chunks.
#[derive(Default)]
pub struct Features {
    /// Level (dBFS) per 10 ms frame, and the level above 4 kHz.
    pub e: Vec<f32>,
    pub h: Vec<f32>,
    /// The sound at 8 kHz (pairs averaged), for the voicing check.
    lo: Vec<f32>,
    hp: [Biquad; 2],
    acc: (f64, f64, usize),
    pair: Option<f32>,
}

impl Features {
    pub fn new() -> Self {
        // 4th-order Butterworth high-pass at 4 kHz = two sections
        let hp = [Biquad::highpass(4000.0, 0.541_196, f64::from(SR)), Biquad::highpass(4000.0, 1.306_563, f64::from(SR))];
        Features { hp, ..Default::default() }
    }

    /// Feed mono samples at [`SR`].
    pub fn push(&mut self, x: &[f32]) {
        for &s in x {
            let s = if s.is_finite() { f64::from(s) } else { 0.0 };
            let h0 = self.hp[0].run(s);
            let hf = self.hp[1].run(h0);
            self.acc.0 += s * s;
            self.acc.1 += hf * hf;
            self.acc.2 += 1;
            match self.pair.take() {
                Some(p) => self.lo.push((p + s as f32) / 2.0),
                None => self.pair = Some(s as f32),
            }
            if self.acc.2 == FRAME {
                let db = |sq: f64| (20.0 * ((sq / FRAME as f64).sqrt() + 1e-5).log10()) as f32;
                self.e.push(db(self.acc.0));
                self.h.push(db(self.acc.1));
                self.acc = (0.0, 0.0, 0);
            }
        }
    }

    /// The sound at 8 kHz.
    pub(crate) fn lo(&self) -> &[f32] {
        &self.lo
    }

    /// Voicing of frame `i`: the pitch (Hz) when voiced (normalised autocorrelation >= 0.5 over a
    /// 40 ms window, 70-500 Hz), else 0.
    pub(crate) fn pitch(&self, i: usize) -> f64 {
        const N: usize = 320;
        const LAG0: usize = 16;
        const LAG1: usize = 114;
        let start = (i * 80).saturating_sub(120);
        let Some(w) = self.lo.get(start..start + N) else { return 0.0 };
        let m = N - LAG1;
        let (mut best, mut lag) = (0.0f64, 0usize);
        for l in LAG0..=LAG1 {
            let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
            for n in 0..m {
                let (a, b) = (f64::from(w[n]), f64::from(w[n + l]));
                xy += a * b;
                xx += a * a;
                yy += b * b;
            }
            let r = if xx > 1e-12 && yy > 1e-12 { xy / (xx * yy).sqrt() } else { 0.0 };
            if r > best {
                best = r;
                lag = l;
            }
        }
        if best >= 0.5 && lag > 0 { 8000.0 / lag as f64 } else { 0.0 }
    }
}

/// The analysis from the file's features and its transcript words.
pub fn analyze(f: &Features, words_in: &[InWord], source: &str) -> Analysis {
    let mut words: Vec<InWord> = words_in.iter().filter(|w| !w.text.trim().is_empty() && w.end >= w.start).cloned().collect();
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let nf = f.e.len().min(f.h.len());
    let (e, h) = (&f.e[..nf], &f.h[..nf]);
    let valid: Vec<f32> = e.iter().copied().filter(|x| *x > -95.0).collect();
    let floor = percentile(&valid, 10.0).unwrap_or(-60.0);
    let hvalid: Vec<f32> = h.iter().copied().filter(|x| *x > -95.0).collect();
    let hf_floor = percentile(&hvalid, 10.0).unwrap_or(-70.0);
    let speech = floor + 15.0;
    let tail_lvl = floor + 8.0;
    let ev = |i: usize| e.get(i).map_or(-120.0, |x| f64::from(*x));
    let fr = |t: f64| -> usize { if nf == 0 { 0 } else { ((t / HOP).max(0.0) as usize).min(nf - 1) } };
    let sounding = |i: usize| ev(i) >= tail_lvl;
    let mut pitch_memo: Vec<Option<f64>> = vec![None; nf];
    let mut pitch = |i: usize| -> f64 {
        match pitch_memo.get(i).copied().flatten() {
            Some(p) => p,
            None => {
                let p = f.pitch(i);
                if let Some(slot) = pitch_memo.get_mut(i) {
                    *slot = Some(p);
                }
                p
            }
        }
    };

    // ---------------- events in the gaps between words (laugh / missed filler / breath)
    let mut events: Vec<(String, f64, f64)> = Vec::new();
    let mut word_mask = vec![false; nf];
    for w in &words {
        let (a, b) = (fr(w.start - 0.05), fr(w.end + 0.05));
        for m in word_mask.iter_mut().take(b + 1).skip(a) {
            *m = true;
        }
    }
    let loud = (0..nf).map(|i| ev(i) >= speech && !word_mask[i]);
    for (i0, i1) in runs(loud) {
        let d = (i1 - i0) as f64 * HOP;
        if d < 0.15 {
            continue;
        }
        let (t0, t1) = (i0 as f64 * HOP, i1 as f64 * HOP);
        let f0: Vec<f64> = (i0..i1).map(&mut pitch).collect();
        let voiced: Vec<f64> = f0.iter().copied().filter(|p| *p > 0.0).collect();
        let mut laugh = false;
        if d >= 0.3 {
            let seg: Vec<f64> = (i0..i1).map(ev).collect();
            let mean = seg.iter().sum::<f64>() / seg.len() as f64;
            let env: Vec<f64> = seg.iter().map(|x| x - mean).collect();
            let ac = |lag: usize| env.iter().zip(env.iter().skip(lag)).map(|(a, b)| a * b).sum::<f64>();
            let a0 = ac(0) + 1e-9;
            let peak = (14..31).filter(|l| *l < env.len()).map(|l| ac(l) / a0).fold(0.0f64, f64::max);
            laugh = peak > 0.35 && (voiced.len() as f64) < 0.8 * f0.len() as f64;
        }
        let pitch_sd = {
            let st: Vec<f64> = voiced.iter().map(|p| semitones(*p)).collect();
            let m = st.iter().sum::<f64>() / st.len().max(1) as f64;
            (st.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / st.len().max(1) as f64).sqrt()
        };
        if laugh {
            events.push(("laugh".into(), r2(t0), r2(t1)));
        } else if d <= 1.0 && voiced.len() as f64 >= 0.6 * f0.len() as f64 && pitch_sd < 1.5 {
            events.push(("filler".into(), r2(t0), r2(t1)));
        }
    }
    // breaths: quiet unvoiced noise in a gap, the >4 kHz band well above its floor
    let cand: Vec<bool> = (0..nf)
        .map(|i| {
            let x = ev(i);
            x >= floor + 4.0 && x < speech && !word_mask[i] && h.get(i).is_some_and(|y| f64::from(*y) >= hf_floor + 6.0)
        })
        .collect();
    let mut cand = cand;
    for (i, c) in cand.iter_mut().enumerate() {
        if *c && pitch(i) > 0.0 {
            *c = false;
        }
    }
    for (i0, i1) in runs(cand) {
        let d = (i1 - i0) as f64 * HOP;
        if (0.12..=0.8).contains(&d) {
            events.push(("breath".into(), r2(i0 as f64 * HOP), r2(i1 as f64 * HOP)));
        }
    }
    // stutters from the transcript: a repeated word, a cut-off fragment
    for i in 1..words.len() {
        let (a, b) = (&words[i - 1], &words[i]);
        let (na, nb) = (norm(&a.text), norm(&b.text));
        if !na.is_empty() && na == nb && b.start - a.end < 0.6 {
            events.push(("stutter".into(), r2(a.start), r2(b.end)));
        }
        if b.text.ends_with('-') {
            events.push(("stutter".into(), r2(b.start), r2(b.end)));
        }
    }
    for w in &words {
        if FILLERS.contains(&norm(&w.text).as_str()) {
            events.push(("filler".into(), r2(w.start), r2(w.end)));
        }
    }
    events.sort_by(|a, b| a.1.total_cmp(&b.1));
    let breaths: Vec<(f64, f64)> = events.iter().filter(|e| e.0 == "breath").map(|e| (e.1, e.2)).collect();

    // ---------------- safe cut points per word
    let mut out_words: Vec<AWord> = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        let nxt = words.get(i + 1);
        let prv = i.checked_sub(1).and_then(|k| words.get(k));
        // tail: sounding frames after the word end, up to 0.3 s
        let mut lim = w.end + 0.3;
        if let Some(n) = nxt {
            lim = lim.min(n.start - 0.02);
        }
        let mut j = fr(w.end);
        while (j as f64) * HOP < lim && j + 1 < nf && sounding(j) {
            j += 1;
        }
        let so = (j as f64 * HOP + 0.03).max(w.end).min(lim.max(w.end));
        // onset: sounding frames before the word start, up to 0.25 s, plus a breath right before it
        let mut lim = w.start - 0.25;
        if let Some(p) = prv {
            lim = lim.max(p.end + 0.02);
        }
        let mut j = fr(w.start) as i64 - 1;
        while (j as f64) * HOP > lim && j > 0 && sounding(j as usize) {
            j -= 1;
        }
        let mut si = (j as f64 * HOP - 0.02).min(w.start).max(lim.min(w.start));
        for &(b0, b1) in &breaths {
            if b1 <= si + 0.02 && si - b1 <= 0.35 && prv.is_none_or(|p| b0 >= p.end + 0.02) {
                si = (b0 - 0.02).max(prv.map_or(0.0, |p| p.end + 0.02));
            }
        }
        let joined = nxt.is_some_and(|n| n.start - w.end < 0.08);
        out_words.push((r3(w.start), r3(w.end), w.text.clone(), w.speaker, r3(si.max(0.0)), r3(so), joined));
    }

    // ---------------- quiet runs (>= 20 ms where nothing sounds)
    let quiet: Vec<[f64; 2]> =
        runs((0..nf).map(|i| !sounding(i))).into_iter().filter(|(a, b)| b - a >= 2).map(|(a, b)| [r2(a as f64 * HOP), r2(b as f64 * HOP)]).collect();

    // ---------------- sound as loud as the voice where the transcript has no words
    let mut under: Vec<f32> = Vec::new();
    for w in &words {
        under.extend((fr(w.start)..fr(w.end)).filter_map(|i| e.get(i).copied()).filter(|x| *x > -95.0));
    }
    let voice = percentile(&under, 50.0).unwrap_or(speech);
    let loud_lvl = (voice - 12.0).max(speech);
    let untranscribed: Vec<[f64; 2]> = runs((0..nf).map(|i| ev(i) >= loud_lvl && !word_mask[i]))
        .into_iter()
        .filter(|(a, b)| b - a >= 3)
        .map(|(a, b)| [r2(a as f64 * HOP), r2(b as f64 * HOP)])
        .collect();

    // ---------------- natural pauses per speaker
    let mut gaps: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for i in 1..words.len() {
        let (a, b) = (&words[i - 1], &words[i]);
        let g = b.start - a.end;
        if a.speaker == b.speaker && (0.12..=3.0).contains(&g) {
            gaps.entry(b.speaker.to_string()).or_default().push(g);
        }
    }
    for w in &words {
        gaps.entry(w.speaker.to_string()).or_default();
    }
    let speakers = gaps
        .into_iter()
        .map(|(k, mut g)| {
            g.sort_by(f64::total_cmp);
            let med = g.get(g.len() / 2).copied().unwrap_or(0.35);
            let p90 = g.get((g.len() as f64 * 0.9) as usize).copied().unwrap_or(1.0);
            (k, SpeakerPause { pause_med: r3(med), pause_p90: r3(p90) })
        })
        .collect();
    let measured = crate::clean_cut::measure(f, e, &words);
    Analysis {
        version: VERSION,
        tier: "basic".into(),
        source: source.to_string(),
        duration: r2(nf as f64 * HOP),
        made_s: 0.0,
        key: String::new(),
        levels: Levels {
            floor_db: (floor * 10.0).round() / 10.0,
            speech_db: (speech * 10.0).round() / 10.0,
            voice_db: (voice * 10.0).round() / 10.0,
            pause_db: (measured.pause_db * 10.0).round() / 10.0,
        },
        speakers,
        words: out_words,
        events,
        quiet,
        untranscribed,
        pauses: measured.pauses,
        filler_cuts: measured.fillers,
    }
}

// ------------------------------------------------------------------ per item, cached

/// The file behind a media item.
fn media_path(s: &Session, media: ItemId) -> Option<String> {
    match &s.project.item(media)?.kind {
        ItemKind::Media(m) => match &m.media {
            MediaRef::File { path } => Some(path.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h ^= u64::from(*b);
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
}

/// The cache key: the file (path, size, modified time) and its transcript words.
fn cache_key(path: &str, words: &[InWord]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    fnv(&mut h, path.as_bytes());
    if let Ok(m) = std::fs::metadata(path) {
        fnv(&mut h, &m.len().to_le_bytes());
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        fnv(&mut h, &t.to_le_bytes());
    }
    for w in words {
        fnv(&mut h, &w.start.to_le_bytes());
        fnv(&mut h, &w.end.to_le_bytes());
        fnv(&mut h, w.text.as_bytes());
        fnv(&mut h, &w.speaker.to_le_bytes());
    }
    fnv(&mut h, &VERSION.to_le_bytes());
    format!("{h:016x}")
}

/// Where analysis files live: `<media cache>/Audio Analysis` (None in tests and on the web).
fn cache_dir(s: &Session) -> Option<PathBuf> {
    if cfg!(test) || cfg!(target_arch = "wasm32") {
        return None;
    }
    s.media_cache_dir().or_else(|| crate::autosave::default_data_dir().map(|d| d.join("Media Cache"))).map(|d| d.join("Audio Analysis"))
}

fn cache_file(dir: &std::path::Path, path: &str, key: &str) -> PathBuf {
    let name = std::path::Path::new(path).file_name().map_or_else(|| "media".into(), |n| n.to_string_lossy().into_owned());
    dir.join(format!("{name}.{key}.audio.json"))
}

/// The item's transcript words in media seconds.
fn transcript_words(s: &Session, media: ItemId) -> Vec<InWord> {
    s.project.transcripts.get(&media).map_or_else(Vec::new, |t| {
        t.words.iter().map(|w| InWord { start: w.start.seconds(), end: w.end.seconds(), text: w.text.clone(), speaker: w.speaker.unwrap_or(0) }).collect()
    })
}

/// Decode the item's sound (mono, [`SR`]) into features. None: no sound.
fn features(s: &Session, media: ItemId) -> Option<Features> {
    let src = s.source(media)?;
    if !src.info().has_audio() {
        return None;
    }
    let dur = crate::media_duration(&s.project, &s.media, media).map_or(MAX_SECONDS, |d| d.seconds()).clamp(0.0, MAX_SECONDS);
    let total = (dur * f64::from(SR)) as i64;
    let mut f = Features::new();
    let mut pos = 0i64;
    let block = i64::from(SR) * 20;
    while pos < total {
        let n = (total - pos).min(block) as usize;
        let Ok(buf) = src.audio(pos, n, SR) else { break };
        let chans: Vec<&[f32]> = buf.channels.iter().map(|c| c.as_slice()).collect();
        let len = chans.iter().map(|c| c.len()).min().unwrap_or(0);
        if len == 0 {
            break;
        }
        let k = chans.len().max(1) as f32;
        let mono: Vec<f32> = (0..len).map(|i| chans.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / k).collect();
        f.push(&mono);
        pos += len as i64;
    }
    Some(f)
}

/// The 10 ms levels (dBFS, the analysis's own measure: frames counted from the file's start) of an item's sound over
/// source `[t0, t1]` (at most 4 s), read now: (start of the first frame, levels). A cut with no quiet near it looks
/// here for the short dip between two words ([`crate::audio_snap`]). None: not a file with sound.
pub(crate) fn levels_window(s: &Session, item: ItemId, t0: f64, t1: f64) -> Option<(f64, Vec<f32>)> {
    if !(t0.is_finite() && t1.is_finite()) {
        return None;
    }
    let media = crate::transcript::media_item(s, item)?;
    let src = s.source(media)?;
    if !src.info().has_audio() {
        return None;
    }
    let f0 = (t0.max(0.0) / HOP).floor() as i64;
    let f1 = (t1.min(t0.max(0.0) + 4.0) / HOP).ceil() as i64;
    if f1 <= f0 {
        return None;
    }
    let n = usize::try_from((f1 - f0) * FRAME as i64).ok()?;
    let buf = src.audio(f0 * FRAME as i64, n, SR).ok()?;
    let chans: Vec<&[f32]> = buf.channels.iter().map(|c| c.as_slice()).collect();
    let len = chans.iter().map(|c| c.len()).min().unwrap_or(0);
    if len == 0 {
        return None;
    }
    let k = chans.len().max(1) as f32;
    let mono: Vec<f32> = (0..len).map(|i| chans.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / k).collect();
    let mut f = Features::new();
    f.push(&mono);
    Some((f0 as f64 * HOP, f.e))
}

/// The analysis of a media file item (subclips resolve to their media): read from the cache, else
/// made now (and cached). None: not a file, no transcript words or no sound.
pub fn for_item(s: &Session, item: ItemId) -> Option<Arc<Analysis>> {
    item_analysis(s, item, true)
}

/// The analysis of a media file item when it is already made (cached); never decodes.
pub fn cached_for_item(s: &Session, item: ItemId) -> Option<Arc<Analysis>> {
    item_analysis(s, item, false)
}

fn item_analysis(s: &Session, item: ItemId, make: bool) -> Option<Arc<Analysis>> {
    let media = crate::transcript::media_item(s, item)?;
    if let Some(a) = test_analysis(media) {
        return Some(a);
    }
    let words = transcript_words(s, media);
    if words.is_empty() {
        return None;
    }
    // files only: generators (bars and tone, demo footage) carry no speech
    let path = media_path(s, media)?;
    let key = cache_key(&path, &words);
    let dir = cache_dir(s);
    let file = dir.as_ref().map(|d| cache_file(d, &path, &key));
    if let Some(a) = file
        .as_ref()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice::<Analysis>(&b).ok())
        .filter(|a| a.key == key && a.version == VERSION)
    {
        return Some(Arc::new(a));
    }
    if !make {
        return None;
    }
    let t0 = std::time::Instant::now();
    let f = features(s, media)?;
    let name = std::path::Path::new(&path)
        .file_name()
        .map_or_else(|| s.project.item(media).map(|i| i.name.clone()).unwrap_or_default(), |n| n.to_string_lossy().into_owned());
    let mut a = analyze(&f, &words, &name);
    a.key = key;
    a.made_s = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    if let (Some(d), Some(file)) = (dir, file)
        && std::fs::create_dir_all(&d).is_ok()
        && let Ok(b) = serde_json::to_vec(&a)
    {
        let _ = assembly_format::atomic_write(&file, &b);
    }
    Some(Arc::new(a))
}

#[cfg(not(test))]
fn test_analysis(_: ItemId) -> Option<Arc<Analysis>> {
    None
}

#[cfg(test)]
fn test_analysis(media: ItemId) -> Option<Arc<Analysis>> {
    TEST_ANALYSIS.with(|m| m.borrow().get(&media).cloned())
}

#[cfg(test)]
thread_local! {
    /// Tests: a ready analysis per media item (no decoding).
    pub(crate) static TEST_ANALYSIS: std::cell::RefCell<std::collections::HashMap<ItemId, Arc<Analysis>>> = Default::default();
}
