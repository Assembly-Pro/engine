//! Review voice: rolling voice commentary while reviewing an edit. The reviewer talks over the picture (audio only)
//! and drives playback himself; on Done reviewing, what he said becomes separate proposed notes, each pinned to the
//! moment of the edit he was looking at when he said it, and joined to a mark he drew around then.
//!
//! | command | does |
//! |---|---|
//! | `review.voice.start {sequence?, dir?}` | open the microphone and start a take (a WAV beside the project, never a clip) |
//! | `review.voice.pause` / `review.voice.resume` | stop / continue capturing; the take's clock stops too |
//! | `review.voice.stop` | finish the take: the WAV and its playhead journal are written |
//! | `review.voice.status` | recording, paused, seconds, level, error, whether a transcription key is set, the takes |
//! | `review.voice.notes {sequence?, takes?, paths?, retry?}` | transcribe (once, cached beside the WAV) and propose notes (the app runs it) |
//! | `review.voice.pending {sequence?}` | a review's takes whose notes never landed (quit while transcribing, no key then), once a key is set |
//!
//! A take whose notes landed, or whose review was cancelled, is settled: a `<take>.applied` / `<take>.discarded`
//! marker beside the WAV, so it never makes notes again (the WAV stays).
//!
//! Three pieces make the mapping:
//! - **The take**: mono 16-bit PCM WAV at 16 kHz (speech is all it holds), written while recording into
//!   `<project folder>/Review Recordings/` (unsaved project: `Review Recordings` in the data directory, else the
//!   temporary directory). The microphone is the voice-over input ([`crate::voiceover::AudioInput`]); the desktop app
//!   installs cpal there, headless sessions use the synthetic input.
//! - **The playhead journal** (`<take>.journal.json`): samples of (milliseconds into the take, wall clock, sequence,
//!   sequence time, playing) taken by [`pump`], which the host calls every frame with its playing state: whenever
//!   the playhead jumps, playing starts or stops, the sequence changes, and every 100 ms while it moves.
//!   [`Journal::map`] turns "said 3:12 into the take" into "edit time 0:28".
//! - **The transcript** (`<take>.transcript.json`), from a [`Transcriber`]: Deepgram's prerecorded API (nova-3,
//!   utterances, smart format, word timings) with the user's own key, Settings ▸ AI ▸ Transcription (Deepgram) key
//!   (`DEEPGRAM_API_KEY` overrides it). Without a key the take is kept and `notes` says it needs one. Keys are never
//!   logged or returned.
//!
//! Notes: each utterance is split on long pauses and where the playhead moved away (a jump or a scrub of more than
//! a few seconds) mid-utterance; a piece lands at the edit time the playhead showed when it started. A drawn note
//! (a revision note with a mark) made within 3 s of a piece is its `mark_id`, and `merges` proposes the text joined
//! to that note. The shell decides what to apply; nothing here changes the project.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use assembly_project::ItemId;
use assembly_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// The take's sample rate.
pub const TAKE_RATE: u32 = 16_000;
/// The rate the microphone is asked for (it may give another).
pub(crate) const INPUT_RATE: u32 = 48_000;
/// A moving playhead is sampled this often.
const SAMPLE_EVERY_MS: u64 = 100;
/// A playing playhead this far from where it should be has jumped (sampled at once).
const JUMP_MS: i64 = 500;
/// A silence between words this long starts a new note.
pub const PAUSE_SPLIT_MS: u64 = 1500;
/// The playhead moving away this far (jumps and scrubs added up) within an utterance starts a new note.
pub const MOVE_SPLIT_MS: i64 = 3000;
/// A drawn note made this close to a piece of speech belongs to it.
pub const MARK_WINDOW_MS: u64 = 3000;
/// The microphone is silent (no sample above zero) this long: probably no permission.
const SILENT_MS: u64 = 3000;
/// Journal samples kept per take (10 per second for more than 5 hours).
const MAX_SAMPLES: usize = 200_000;
/// The journal is saved this often while recording, so a crash keeps most of it.
const FLUSH_EVERY_MS: u64 = 10_000;
/// Largest take sent for transcription (about 9 hours at 16 kHz).
const MAX_UPLOAD: u64 = 1 << 30;
pub(crate) const WAV_HEADER: u64 = 44;

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ms_ticks(ms: i64) -> Tick {
    Tick::from_units(ms, 1000)
}

fn ticks_ms(t: Tick) -> i64 {
    t.to_units_floor(1000)
}

// ------------------------------------------------------------------------------------- journal

/// Where the playhead was at one moment of the take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalSample {
    /// Milliseconds into the take (the recording's own clock; pauses don't count).
    pub rec_ms: u64,
    /// Wall clock (Unix milliseconds).
    pub wall_ms: u64,
    /// The sequence (item id) the playhead was on.
    pub seq: u64,
    /// The playhead (sequence time).
    pub t: Tick,
    pub playing: bool,
}

/// The playhead over a take, saved as `<take>.journal.json` beside the WAV.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Journal {
    pub version: u32,
    /// The sequence the take was started on.
    pub sequence: u64,
    /// Wall clock when the take started (Unix milliseconds).
    pub started_at_ms: u64,
    /// Length of the take in milliseconds.
    pub duration_ms: u64,
    /// The review round the take was recorded in (None: outside a review, or an older take).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    pub samples: Vec<JournalSample>,
}

/// The playhead at a moment of the take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapped {
    pub seq: u64,
    pub t: Tick,
    pub playing: bool,
}

impl Journal {
    pub fn new(sequence: u64, started_at_ms: u64) -> Self {
        Self { version: 1, sequence, started_at_ms, duration_ms: 0, round: None, samples: Vec::new() }
    }

    /// Record the playhead if it says something new: the first sample, playing started or stopped, another
    /// sequence, a jump, a scrub (any move while paused), or every [`SAMPLE_EVERY_MS`] while playing. Returns
    /// whether a sample was kept.
    pub fn observe(&mut self, rec_ms: u64, wall_ms: u64, seq: u64, t: Tick, playing: bool) -> bool {
        let new = JournalSample { rec_ms, wall_ms, seq, t, playing };
        let keep = match self.samples.last() {
            None => true,
            Some(last) if rec_ms < last.rec_ms => false,
            Some(last) if last.seq != seq || last.playing != playing => true,
            Some(last) if !playing => last.t != t,
            Some(last) => {
                let elapsed = rec_ms.saturating_sub(last.rec_ms);
                let expected = ticks_ms(last.t).saturating_add(elapsed as i64);
                elapsed >= SAMPLE_EVERY_MS || (ticks_ms(t) - expected).abs() > JUMP_MS
            }
        };
        if !keep || self.samples.len() >= MAX_SAMPLES {
            return false;
        }
        // Two samples at the same moment: the newer one wins.
        if self.samples.last().is_some_and(|l| l.rec_ms == rec_ms) {
            self.samples.pop();
        }
        self.samples.push(new);
        true
    }

    /// The last sample at or before `rec_ms` and the one after it.
    fn around(&self, rec_ms: u64) -> (Option<&JournalSample>, Option<&JournalSample>) {
        let i = self.samples.partition_point(|s| s.rec_ms <= rec_ms);
        (i.checked_sub(1).and_then(|j| self.samples.get(j)), self.samples.get(i))
    }

    /// The playhead `rec_ms` into the take. While playing it runs on from the last sample (between two samples
    /// of one continuous play it is interpolated, so any playback speed maps right); paused it stays put. Before
    /// the first sample: the first sample.
    pub fn map(&self, rec_ms: u64) -> Option<Mapped> {
        let (a, b) = self.around(rec_ms);
        let Some(a) = a else { return self.samples.first().map(|f| Mapped { seq: f.seq, t: f.t, playing: f.playing }) };
        if !a.playing {
            return Some(Mapped { seq: a.seq, t: a.t, playing: false });
        }
        let since = rec_ms.saturating_sub(a.rec_ms) as i64;
        let t = match b {
            Some(b) if continuous(a, b) => {
                let span = b.rec_ms.saturating_sub(a.rec_ms).max(1) as i128;
                let moved = (b.t.0 - a.t.0) as i128;
                Tick(a.t.0.saturating_add((moved * since as i128 / span) as i64))
            }
            _ => a.t + ms_ticks(since),
        };
        Some(Mapped { seq: a.seq, t, playing: true })
    }

    /// Wall clock (Unix ms) `rec_ms` into the take.
    pub fn wall_at(&self, rec_ms: u64) -> u64 {
        match self.around(rec_ms).0 {
            Some(a) => a.wall_ms.saturating_add(rec_ms.saturating_sub(a.rec_ms)),
            None => self.started_at_ms.saturating_add(rec_ms),
        }
    }

    /// How far the playhead moved away from plain playback between two moments of the take, in ms: every jump
    /// and scrub added up (another sequence counts as infinitely far).
    pub fn moved_ms(&self, from: u64, to: u64) -> i64 {
        let mut total: i64 = 0;
        let start = self.samples.partition_point(|s| s.rec_ms <= from);
        let mut prev = start.checked_sub(1).and_then(|i| self.samples.get(i));
        for b in self.samples.iter().skip(start).take_while(|s| s.rec_ms <= to) {
            if let Some(a) = prev {
                if a.seq != b.seq {
                    return i64::MAX;
                }
                let expected = if a.playing { b.rec_ms.saturating_sub(a.rec_ms) as i64 } else { 0 };
                total = total.saturating_add((ticks_ms(b.t) - ticks_ms(a.t) - expected).abs());
            }
            prev = Some(b);
        }
        total
    }
}

/// `b` follows `a` by plain playback (same sequence, still playing, no jump).
fn continuous(a: &JournalSample, b: &JournalSample) -> bool {
    let elapsed = b.rec_ms.saturating_sub(a.rec_ms) as i64;
    let moved = ticks_ms(b.t) - ticks_ms(a.t);
    a.seq == b.seq && b.playing && moved >= 0 && (moved - elapsed).abs() <= JUMP_MS.max(elapsed)
}

// ------------------------------------------------------------------------------------- transcript

/// One recognised word, times in the take.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Word {
    /// As shown (punctuated, smart-formatted).
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One stretch of speech as the transcriber split it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Utterance {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub words: Vec<Word>,
}

/// A take's transcript, saved as `<take>.transcript.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Transcript {
    pub provider: String,
    pub utterances: Vec<Utterance>,
}

/// Speech to text. The engine uses [`Deepgram`] on the desktop; tests install a fake with canned word timings.
pub trait Transcriber: Send + Sync {
    /// Transcribe a WAV file's bytes with the user's `key`. An error never contains the key.
    fn transcribe(&self, wav: &[u8], key: &str) -> std::result::Result<Transcript, String>;
}

/// Seconds (hostile JSON number) to milliseconds.
fn secs_ms(v: &Value) -> u64 {
    let s = v.as_f64().filter(|s| s.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0e7);
    (s * 1000.0).round() as u64
}

fn words_of(v: &Value) -> Vec<Word> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let text = w["punctuated_word"].as_str().or(w["word"].as_str())?.trim();
            (!text.is_empty()).then(|| Word { text: text.chars().take(200).collect(), start_ms: secs_ms(&w["start"]), end_ms: secs_ms(&w["end"]) })
        })
        .collect()
}

/// Read a Deepgram prerecorded response (`results.utterances`, else the first channel's words as one utterance).
pub fn parse_deepgram(v: &Value) -> std::result::Result<Transcript, String> {
    let results = v.get("results").ok_or("Deepgram's answer has no results")?;
    let mut utterances: Vec<Utterance> = results["utterances"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|u| Utterance {
            text: u["transcript"].as_str().unwrap_or_default().trim().to_string(),
            start_ms: secs_ms(&u["start"]),
            end_ms: secs_ms(&u["end"]),
            words: words_of(&u["words"]),
        })
        .filter(|u| !u.text.is_empty() || !u.words.is_empty())
        .collect();
    if utterances.is_empty() {
        let alt = &results["channels"][0]["alternatives"][0];
        let words = words_of(&alt["words"]);
        if let (Some(f), Some(l)) = (words.first(), words.last()) {
            let (start_ms, end_ms) = (f.start_ms, l.end_ms);
            utterances.push(Utterance { text: alt["transcript"].as_str().unwrap_or_default().trim().to_string(), start_ms, end_ms, words });
        }
    }
    utterances.sort_by_key(|u| u.start_ms);
    Ok(Transcript { provider: "deepgram".into(), utterances })
}

/// Replace every occurrence of the key in a message (an error must never carry it).
pub(crate) fn scrub(msg: &str, key: &str) -> String {
    if key.len() < 4 { msg.to_string() } else { msg.replace(key, "<redacted>") }
}

/// Deepgram's prerecorded API: nova-3, utterances, smart format, word timestamps.
pub struct Deepgram;

pub const DEEPGRAM_URL: &str = "https://api.deepgram.com/v1/listen?model=nova-3&smart_format=true&utterances=true&punctuate=true";

impl Transcriber for Deepgram {
    #[cfg(not(target_arch = "wasm32"))]
    fn transcribe(&self, wav: &[u8], key: &str) -> std::result::Result<Transcript, String> {
        use std::time::Duration;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .unversioned_rustls_crypto_provider(Arc::new(rustls_rustcrypto::provider()))
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .user_agent(crate::asset_library::USER_AGENT)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(1800)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut r = agent
            .post(DEEPGRAM_URL)
            .header("Authorization", &format!("Token {key}"))
            .header("Content-Type", "audio/wav")
            .send(wav)
            .map_err(|e| scrub(&format!("Deepgram could not be reached: {e}"), key))?;
        let status = r.status().as_u16();
        let body = r.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| scrub(&format!("Deepgram's answer could not be read: {e}"), key))?;
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        match status {
            200..=299 => parse_deepgram(&v),
            401 | 403 => Err("Deepgram refused the transcription key".into()),
            402 => Err("the Deepgram account has no credit left".into()),
            _ => {
                let why = v["err_msg"].as_str().or(v["message"].as_str()).unwrap_or("no reason given");
                Err(scrub(&format!("Deepgram answered {status}: {}", why.chars().take(200).collect::<String>()), key))
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    fn transcribe(&self, _wav: &[u8], _key: &str) -> std::result::Result<Transcript, String> {
        Err("transcription needs the desktop app".into())
    }
}

// ------------------------------------------------------------------------------------- notes

/// A piece of speech proposed as a note.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProposedNote {
    /// Sequence time the playhead showed when the piece started.
    pub at: Tick,
    /// How far the playhead played while it was said (only when it was playing without a jump).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<Tick>,
    pub text: String,
    pub words: Vec<NoteWord>,
    /// The drawn note made around the same moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark_id: Option<u64>,
    /// The sequence the playhead was on.
    pub sequence: u64,
    pub take: String,
    pub rec_start_ms: u64,
    pub rec_end_ms: u64,
    /// Wall clock (Unix ms) when the piece started.
    pub said_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NoteWord {
    pub text: String,
    pub rec_ms: u64,
    /// Sequence time the playhead showed at the word.
    pub at: Tick,
}

/// Split one take's transcript into note-sized pieces and pin each to the edit.
pub fn propose(take: &str, transcript: &Transcript, journal: &Journal) -> Vec<ProposedNote> {
    let mut out = Vec::new();
    for u in &transcript.utterances {
        let words = if u.words.is_empty() { vec![Word { text: u.text.clone(), start_ms: u.start_ms, end_ms: u.end_ms }] } else { u.words.clone() };
        let mut group: Vec<Word> = Vec::new();
        for w in words {
            if let (Some(first), Some(last)) = (group.first(), group.last())
                && (w.start_ms.saturating_sub(last.end_ms) > PAUSE_SPLIT_MS || journal.moved_ms(first.start_ms, w.start_ms) > MOVE_SPLIT_MS)
            {
                out.extend(piece(take, std::mem::take(&mut group), journal));
            }
            group.push(w);
        }
        out.extend(piece(take, group, journal));
    }
    out
}

fn piece(take: &str, words: Vec<Word>, journal: &Journal) -> Option<ProposedNote> {
    let (first, last) = (words.first()?, words.last()?);
    let (start, end) = (first.start_ms, last.end_ms.max(first.start_ms));
    let m = journal.map(start).unwrap_or(Mapped { seq: journal.sequence, t: Tick::ZERO, playing: false });
    let duration =
        if m.playing && journal.moved_ms(start, end) <= JUMP_MS { journal.map(end).filter(|e| e.seq == m.seq && e.t > m.t).map(|e| e.t - m.t) } else { None };
    let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    let words = words.iter().map(|w| NoteWord { text: w.text.clone(), rec_ms: w.start_ms, at: journal.map(w.start_ms).map_or(m.t, |x| x.t) }).collect();
    Some(ProposedNote {
        at: m.t,
        duration,
        text,
        words,
        mark_id: None,
        sequence: m.seq,
        take: take.to_string(),
        rec_start_ms: start,
        rec_end_ms: end,
        said_at_ms: journal.wall_at(start),
    })
}

/// Give each piece the drawn note (a note with a mark, stamped `created_at_ms`) made closest to when it was said,
/// within [`MARK_WINDOW_MS`].
pub fn attach_marks(notes: &mut [ProposedNote], journal: &Journal, drawn: &[assembly_project::RevisionNote]) {
    for n in notes.iter_mut() {
        let (w0, w1) = (journal.wall_at(n.rec_start_ms), journal.wall_at(n.rec_end_ms));
        n.mark_id = drawn
            .iter()
            .filter(|d| d.mark.is_some())
            .filter_map(|d| {
                let c = d.created_at_ms?;
                let dist = if c < w0 { w0 - c } else { c.saturating_sub(w1) };
                (dist <= MARK_WINDOW_MS).then_some((dist, d.id))
            })
            .min()
            .map(|(_, id)| id);
    }
}

/// For each drawn note that pieces landed on: the note's text with what was said joined to it. `drawn` finds a
/// note by (sequence, id).
pub fn merges<'a>(notes: &[ProposedNote], drawn: impl Fn(u64, u64) -> Option<&'a assembly_project::RevisionNote>) -> Vec<Value> {
    let mut keys: Vec<(u64, u64)> = notes.iter().filter_map(|n| n.mark_id.map(|m| (n.sequence, m))).collect();
    keys.sort_unstable();
    keys.dedup();
    keys.into_iter()
        .map(|(seq, id)| {
            let pieces: Vec<usize> = notes.iter().enumerate().filter(|(_, n)| n.sequence == seq && n.mark_id == Some(id)).map(|(i, _)| i).collect();
            let said: Vec<&str> = pieces.iter().filter_map(|i| notes.get(*i)).map(|n| n.text.as_str()).collect();
            let existing = drawn(seq, id).map(|d| d.text.trim()).unwrap_or_default();
            let mut text = said.join(" ");
            if !existing.is_empty() {
                text = format!("{existing} {text}");
            }
            json!({"mark_id": id, "sequence": seq, "notes": pieces, "text": text})
        })
        .collect()
}

// ------------------------------------------------------------------------------------- wav

pub(crate) fn wav_header(samples: u64) -> [u8; WAV_HEADER as usize] {
    let data = (samples.saturating_mul(2)).min(u32::MAX as u64 - 36) as u32;
    let mut h = [0u8; WAV_HEADER as usize];
    let mut put = |at: usize, b: &[u8]| {
        if let Some(d) = h.get_mut(at..at + b.len()) {
            d.copy_from_slice(b);
        }
    };
    put(0, b"RIFF");
    put(4, &(36 + data).to_le_bytes());
    put(8, b"WAVEfmt ");
    put(16, &16u32.to_le_bytes());
    put(20, &1u16.to_le_bytes());
    put(22, &1u16.to_le_bytes());
    put(24, &TAKE_RATE.to_le_bytes());
    put(28, &(TAKE_RATE * 2).to_le_bytes());
    put(32, &2u16.to_le_bytes());
    put(34, &16u16.to_le_bytes());
    put(36, b"data");
    put(40, &data.to_le_bytes());
    h
}

/// Any input rate to [`TAKE_RATE`], chunk by chunk: box-filter decimation from faster inputs, each sample held for
/// as long as it lasts from slower ones (an 8 kHz headset), so the take always runs at real speed.
#[derive(Clone, Debug)]
pub(crate) struct Resampler {
    /// Input samples per output sample (below 1 for inputs slower than the take).
    step: f64,
    pos: f64,
    sum: f64,
    n: u32,
    /// The last output (held while a slow input has no new sample).
    last: f64,
}

impl Resampler {
    pub(crate) fn new(in_rate: u32) -> Self {
        Self { step: (in_rate.max(1) as f64 / TAKE_RATE as f64).max(1e-3), pos: 0.0, sum: 0.0, n: 0, last: 0.0 }
    }
    pub(crate) fn push(&mut self, input: &[f32], out: &mut Vec<i16>) {
        for x in input {
            let x = if x.is_finite() { *x } else { 0.0 };
            self.sum += x as f64;
            self.n += 1;
            self.pos += 1.0;
            while self.pos >= self.step {
                self.pos -= self.step;
                if self.n > 0 {
                    self.last = (self.sum / self.n as f64).clamp(-1.0, 1.0);
                }
                out.push((self.last * 32767.0).round() as i16);
                self.sum = 0.0;
                self.n = 0;
            }
        }
    }
}

// ------------------------------------------------------------------------------------- state

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;
type JobSlot = Arc<Mutex<Option<std::result::Result<Transcript, String>>>>;

fn system_clock() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The take being recorded.
struct Active {
    take: String,
    wav: PathBuf,
    file: std::fs::File,
    in_rate: u32,
    channel: usize,
    /// Input frames read so far.
    consumed: u64,
    /// Samples written to the WAV.
    written: u64,
    resampler: Resampler,
    started: u64,
    paused_at: Option<u64>,
    paused_total: u64,
    journal: Journal,
    level: f32,
    /// Take time of the last sample above zero (None: none yet).
    heard_at: Option<u64>,
    flushed_at: u64,
    playing: bool,
}

impl Active {
    fn rec_ms(&self, now: u64) -> u64 {
        let paused = self.paused_total.saturating_add(self.paused_at.map_or(0, |p| now.saturating_sub(p)));
        now.saturating_sub(self.started).saturating_sub(paused)
    }
}

/// A finished take.
pub struct Take {
    pub id: String,
    pub sequence: u64,
    pub wav: PathBuf,
    pub journal: Journal,
    transcript: Option<Transcript>,
    job: Option<JobSlot>,
    error: Option<String>,
}

impl Take {
    fn transcript_path(&self) -> PathBuf {
        self.wav.with_extension("transcript.json")
    }
    fn json(&self) -> Value {
        json!({
            "take": self.id,
            "sequence": self.sequence,
            "path": self.wav.to_string_lossy(),
            "seconds": self.journal.duration_ms as f64 / 1000.0,
            "transcribed": self.transcript.is_some(),
            "transcribing": self.job.is_some(),
            "error": self.error,
        })
    }
}

/// Review voice state of a session (no key is ever kept here: it is read from the preferences when used).
#[derive(Default)]
pub struct ReviewVoice {
    /// Speech to text (None = [`Deepgram`]).
    pub transcriber: Option<Arc<dyn Transcriber>>,
    /// Wall clock in Unix ms (None = the system clock; tests install their own).
    pub clock: Option<Clock>,
    active: Option<Active>,
    pub takes: Vec<Take>,
    /// The last microphone problem: (code, message).
    error: Option<(&'static str, String)>,
}

impl ReviewVoice {
    pub fn now(&self) -> u64 {
        self.clock.as_ref().map_or_else(system_clock, |c| c())
    }
    pub fn recording(&self) -> bool {
        self.active.is_some()
    }
    /// The wall clock while a take is recording (stamped on drawn notes so speech can find them).
    pub fn stamp(&self) -> Option<u64> {
        self.recording().then(|| self.now())
    }
}

pub(crate) fn input_error(msg: &str) -> &'static str {
    let m = msg.to_lowercase();
    if m.contains("no input device") || m.contains("no device") {
        "noMic"
    } else if m.contains("permission") || m.contains("denied") || m.contains("not permitted") || m.contains("not authorized") {
        "permission"
    } else {
        "input"
    }
}

/// The user's transcription key: `DEEPGRAM_API_KEY`, else Settings ▸ AI ▸ Transcription (Deepgram) key.
pub(crate) fn key(s: &Session) -> Option<String> {
    let env = std::env::var("DEEPGRAM_API_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    env.or_else(|| Some(s.prefs.ai.deepgram_api_key.trim().to_string()).filter(|k| !k.is_empty()))
}

/// Where takes are written.
pub(crate) fn take_dir(s: &Session, p: &Value) -> PathBuf {
    if let Some(d) = str_p(p, "dir") {
        return PathBuf::from(d);
    }
    if let Some(d) = s.path.as_deref().and_then(|x| Path::new(x).parent()).filter(|d| !d.as_os_str().is_empty()) {
        return d.join("Review Recordings");
    }
    let base = s.prefs_path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| crate::temp_dir().join("Assembly Pro"));
    base.join("Review Recordings")
}

fn write_journal(path: &Path, j: &Journal) -> std::result::Result<(), String> {
    let text = serde_json::to_vec(j).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn journal_path(wav: &Path) -> PathBuf {
    wav.with_extension("journal.json")
}

// ------------------------------------------------------------------------------------- pump

/// Called by the host every frame with whether playback is running: reads the microphone into the take, keeps the
/// playhead journal, and collects finished transcriptions. Returns whether it wants to be called again soon
/// (recording, or a transcription running).
pub fn pump(s: &mut Session, playing: bool) -> bool {
    collect_jobs(s);
    let now = s.review_voice.now();
    let (seq, t) = (s.state.active_sequence.map(|q| q.0), s.playhead());
    let Some(a) = s.review_voice.active.as_mut() else { return s.review_voice.takes.iter().any(|t| t.job.is_some()) };
    a.playing = playing;
    if a.paused_at.is_some() {
        return true;
    }
    let rec_ms = a.rec_ms(now);
    capture(a, &mut s.voiceover, rec_ms);
    a.journal.observe(rec_ms, now, seq.unwrap_or(a.journal.sequence), t, playing);
    if now.saturating_sub(a.flushed_at) >= FLUSH_EVERY_MS {
        a.flushed_at = now;
        a.journal.duration_ms = rec_ms;
        let _ = write_journal(&journal_path(&a.wav), &a.journal);
    }
    true
}

/// Read what the microphone has up to `rec_ms` into the WAV.
fn capture(a: &mut Active, vo: &mut crate::voiceover::VoiceOver, rec_ms: u64) {
    use std::io::Write;
    let due = rec_ms.saturating_mul(a.in_rate as u64) / 1000;
    let want = due.saturating_sub(a.consumed).min(a.in_rate as u64 * 60) as usize;
    if want == 0 {
        return;
    }
    let got = vo.input().read(want);
    let ch = got.get(a.channel).or(got.first());
    let Some(samples) = ch else { return };
    a.consumed = a.consumed.saturating_add(samples.len() as u64);
    let peak = samples.iter().filter(|x| x.is_finite()).fold(0.0f32, |m, x| m.max(x.abs()));
    if !samples.is_empty() {
        a.level = peak.min(1.0);
    }
    if peak > 0.0 {
        a.heard_at = Some(rec_ms);
    }
    let mut out = Vec::with_capacity((samples.len() as u64 * TAKE_RATE as u64 / a.in_rate.max(1) as u64) as usize + 1);
    a.resampler.push(samples, &mut out);
    let bytes: Vec<u8> = out.iter().flat_map(|x| x.to_le_bytes()).collect();
    if a.file.write_all(&bytes).is_ok() {
        a.written = a.written.saturating_add(out.len() as u64);
    }
}

fn collect_jobs(s: &mut Session) {
    for take in &mut s.review_voice.takes {
        let Some(slot) = take.job.as_ref() else { continue };
        let Some(done) = lock(slot).take() else { continue };
        take.job = None;
        match done {
            Ok(t) => {
                if let Ok(text) = serde_json::to_vec(&t) {
                    let _ = std::fs::write(take.transcript_path(), text);
                }
                take.transcript = Some(t);
                take.error = None;
            }
            Err(e) => take.error = Some(e),
        }
    }
}

// ------------------------------------------------------------------------------------- commands

const START: &str = "review.voice.start";
const NOTES: &str = "review.voice.notes";
const PENDING: &str = "review.voice.pending";

fn is_recording(s: &Session) -> std::result::Result<(), String> {
    if s.review_voice.recording() { Ok(()) } else { Err("no review voice take is recording".into()) }
}

fn can_start(s: &Session) -> std::result::Result<(), String> {
    if s.review_voice.recording() {
        return Err("a review voice take is already recording".into());
    }
    if s.voiceover.recording() {
        return Err("a voice-over is recording".into());
    }
    if s.dictation.recording() {
        return Err("dictation is recording".into());
    }
    Ok(())
}

fn start(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = u64_p(p, "sequence").or(s.state.active_sequence.map(|q| q.0)).ok_or(EngineError::NoSequence)?;
    if s.project.sequence(ItemId(seq)).is_none() {
        return Err(bad(START, format!("there is no sequence {seq}")));
    }
    let now = s.review_voice.now();
    let dir = take_dir(s, p);
    std::fs::create_dir_all(&dir).map_err(|e| bad(START, format!("{}: {e}", dir.display())))?;
    let mut take = format!("Review voice {seq} {now}");
    let mut k = 1;
    while dir.join(format!("{take}.wav")).exists() {
        k += 1;
        take = format!("Review voice {seq} {now}-{k}");
    }
    let wav = dir.join(format!("{take}.wav"));
    let vo = s.prefs.voice_over.clone();
    let device = if vo.source.is_empty() { s.prefs.audio_hardware.default_input.clone() } else { vo.source.clone() };
    let format = match s.voiceover.input().start(&device, INPUT_RATE) {
        Ok(f) => f,
        Err(e) => {
            let code = input_error(&e);
            let msg = match code {
                "noMic" => "No microphone was found.".to_string(),
                "permission" => "Assembly Pro may not use the microphone. Allow it in System Settings > Privacy & Security > Microphone.".to_string(),
                _ => format!("The microphone could not start: {e}"),
            };
            s.review_voice.error = Some((code, msg.clone()));
            return Err(EngineError::Other(msg));
        }
    };
    let mut file = match std::fs::File::create(&wav) {
        Ok(f) => f,
        Err(e) => {
            s.voiceover.input().stop();
            return Err(bad(START, format!("{}: {e}", wav.display())));
        }
    };
    use std::io::Write;
    if let Err(e) = file.write_all(&wav_header(0)) {
        s.voiceover.input().stop();
        return Err(bad(START, format!("{}: {e}", wav.display())));
    }
    let channel = (vo.input_channel as usize).min(format.channels.saturating_sub(1) as usize);
    let mut journal = Journal::new(seq, now);
    journal.round = s.review.active_round();
    journal.observe(0, now, s.state.active_sequence.map_or(seq, |q| q.0), s.playhead(), false);
    s.review_voice.error = None;
    s.review_voice.active = Some(Active {
        take: take.clone(),
        wav: wav.clone(),
        file,
        in_rate: format.sample_rate.max(1),
        channel,
        consumed: 0,
        written: 0,
        resampler: Resampler::new(format.sample_rate),
        started: now,
        paused_at: None,
        paused_total: 0,
        journal,
        level: 0.0,
        heard_at: None,
        flushed_at: now,
        playing: false,
    });
    // The review under way makes its notes from this take on Done (review.rs), and only from its own takes.
    if s.review.active {
        s.review.takes.push(wav.to_string_lossy().into_owned());
    }
    Ok(json!({"recording": true, "take": take, "path": wav.to_string_lossy(), "sequence": seq, "inputRate": format.sample_rate}))
}

fn pause(s: &mut Session, _: &Value) -> Result<Value> {
    let playing = s.review_voice.active.as_ref().is_some_and(|a| a.playing);
    pump(s, playing);
    let now = s.review_voice.now();
    let a = s.review_voice.active.as_mut().ok_or_else(|| bad("review.voice.pause", "no take is recording"))?;
    if a.paused_at.is_none() {
        a.paused_at = Some(now);
        a.journal.duration_ms = a.rec_ms(now);
        let _ = write_journal(&journal_path(&a.wav), &a.journal);
    }
    let secs = a.rec_ms(now) as f64 / 1000.0;
    Ok(json!({"recording": true, "paused": true, "seconds": secs}))
}

fn resume(s: &mut Session, _: &Value) -> Result<Value> {
    let now = s.review_voice.now();
    let a = s.review_voice.active.as_mut().ok_or_else(|| bad("review.voice.resume", "no take is recording"))?;
    if let Some(p) = a.paused_at.take() {
        a.paused_total = a.paused_total.saturating_add(now.saturating_sub(p));
        // What the microphone heard while paused is not part of the take.
        s.voiceover.input().discard();
        a.consumed = a.rec_ms(now).saturating_mul(a.in_rate as u64) / 1000;
    }
    let secs = a.rec_ms(now) as f64 / 1000.0;
    Ok(json!({"recording": true, "paused": false, "seconds": secs}))
}

fn stop(s: &mut Session, _: &Value) -> Result<Value> {
    use std::io::{Seek, SeekFrom, Write};
    let playing = s.review_voice.active.as_ref().is_some_and(|a| a.playing);
    pump(s, playing);
    let now = s.review_voice.now();
    let mut a = s.review_voice.active.take().ok_or_else(|| bad("review.voice.stop", "no take is recording"))?;
    s.voiceover.input().stop();
    let rec_ms = a.rec_ms(now);
    // The take is as long as it ran: what the microphone did not deliver is silence.
    let due = rec_ms.saturating_mul(TAKE_RATE as u64) / 1000;
    let missing = due.saturating_sub(a.written).min(TAKE_RATE as u64 * 60 * 60 * 12);
    let mut write = || -> std::io::Result<()> {
        let zeros = vec![0u8; 64 * 1024];
        let mut left = missing.saturating_mul(2);
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            a.file.write_all(zeros.get(..n).unwrap_or_default())?;
            left -= n as u64;
        }
        a.written = a.written.saturating_add(missing);
        a.file.seek(SeekFrom::Start(0))?;
        a.file.write_all(&wav_header(a.written))?;
        a.file.flush()
    };
    let wrote = write();
    a.journal.duration_ms = rec_ms;
    let journal_file = journal_path(&a.wav);
    let saved = write_journal(&journal_file, &a.journal);
    let take = Take { id: a.take.clone(), sequence: a.journal.sequence, wav: a.wav.clone(), journal: a.journal, transcript: None, job: None, error: None };
    let out = json!({
        "recording": false,
        "take": take.id,
        "path": take.wav.to_string_lossy(),
        "journal": journal_file.to_string_lossy(),
        "seconds": rec_ms as f64 / 1000.0,
        "error": wrote.err().map(|e| e.to_string()).or(saved.err()),
    });
    s.review_voice.takes.push(take);
    Ok(out)
}

fn status(s: &mut Session, _: &Value) -> Result<Value> {
    collect_jobs(s);
    let now = s.review_voice.now();
    let rv = &s.review_voice;
    let mut error = rv.error.as_ref().map(|(c, m)| json!({"code": c, "message": m}));
    if let Some(a) = rv.active.as_ref() {
        let rec = a.rec_ms(now);
        if a.paused_at.is_none() && a.heard_at.is_none() && rec >= SILENT_MS {
            error = Some(
                json!({"code": "silent", "message": "The microphone is sending only silence. Check that Assembly Pro may use it (System Settings > Privacy & Security > Microphone)."}),
            );
        }
    }
    let needs_key = key(s).is_none();
    Ok(json!({
        "recording": rv.recording(),
        "paused": rv.active.as_ref().is_some_and(|a| a.paused_at.is_some()),
        "take": rv.active.as_ref().map(|a| a.take.clone()),
        "seconds": rv.active.as_ref().map_or(0.0, |a| a.rec_ms(now) as f64 / 1000.0),
        "level": rv.active.as_ref().map_or(0.0, |a| a.level),
        "error": error,
        "needsKey": needs_key,
        "keyMessage": if needs_key { Value::from("needs a transcription key") } else { Value::Null },
        "takes": rv.takes.iter().map(Take::json).collect::<Vec<_>>(),
    }))
}

/// The folder every take is written to (`dir` aside): only takes in one are read back from disk.
const TAKES_FOLDER: &str = "Review Recordings";

/// A take from disk (`<take>.wav` with its journal in a `Review Recordings` folder), for takes recorded in an
/// earlier session.
fn load_take(path: &str) -> std::result::Result<Take, String> {
    let wav = PathBuf::from(path);
    let in_folder = wav.parent().and_then(Path::file_name).is_some_and(|f| f == TAKES_FOLDER);
    if wav.extension().and_then(|e| e.to_str()) != Some("wav") || !in_folder || !wav.is_file() {
        return Err(format!("{path} is not a review voice take"));
    }
    let text = std::fs::read(journal_path(&wav)).map_err(|e| format!("{path}: its journal is missing ({e})"))?;
    let journal: Journal = serde_json::from_slice(&text).map_err(|e| format!("{path}: a damaged journal ({e})"))?;
    let id = wav.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Take { id, sequence: journal.sequence, wav, journal, transcript: None, job: None, error: None })
}

/// The WAV's bytes for upload, with the header sizes fixed from the file length (a take cut short by a crash).
pub(crate) fn upload_bytes(wav: &Path) -> std::result::Result<Vec<u8>, String> {
    let len = std::fs::metadata(wav).map_err(|e| format!("{}: {e}", wav.display()))?.len();
    if len > MAX_UPLOAD {
        return Err("the take is too long to transcribe".into());
    }
    let mut b = std::fs::read(wav).map_err(|e| format!("{}: {e}", wav.display()))?;
    let samples = (b.len() as u64).saturating_sub(WAV_HEADER) / 2;
    if let Some(h) = b.get_mut(..WAV_HEADER as usize) {
        h.copy_from_slice(&wav_header(samples));
    }
    Ok(b)
}

fn run_job(transcriber: Arc<dyn Transcriber>, wav: PathBuf, key: String) -> std::result::Result<Transcript, String> {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let bytes = upload_bytes(&wav)?;
        transcriber.transcribe(&bytes, &key).map_err(|e| scrub(&e, &key))
    }));
    r.unwrap_or_else(|_| Err("the transcription stopped unexpectedly".into()))
}

fn notes(s: &mut Session, p: &Value) -> Result<Value> {
    collect_jobs(s);
    // Tests transcribe on the calling thread; the app never does (it would freeze while the request runs).
    let wait = cfg!(test) && bool_p(p, "wait").unwrap_or(false);
    // A take whose transcription failed is tried again only when asked (each try is a paid request).
    let retry = bool_p(p, "retry").unwrap_or(false);
    let seq = u64_p(p, "sequence").or(s.state.active_sequence.map(|q| q.0));
    // Takes given by path (an earlier session's) join the session's list.
    for path in p["paths"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !s.review_voice.takes.iter().any(|t| t.wav == Path::new(path)) {
            let t = load_take(path).map_err(|e| bad(NOTES, e))?;
            s.review_voice.takes.push(t);
        }
    }
    let wanted: Option<Vec<String>> = p["takes"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let paths: Vec<PathBuf> = p["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
    let pick: Vec<usize> = s
        .review_voice
        .takes
        .iter()
        .enumerate()
        .filter(|(_, t)| match (&wanted, paths.is_empty()) {
            (Some(w), _) => w.contains(&t.id),
            (None, false) => paths.contains(&t.wav),
            (None, true) => seq.is_none_or(|q| t.sequence == q),
        })
        .map(|(i, _)| i)
        .collect();
    if pick.is_empty() {
        return Ok(json!({"status": "empty", "notes": [], "merges": []}));
    }
    // Cached transcripts first.
    for &i in &pick {
        if let Some(t) = s.review_voice.takes.get_mut(i)
            && t.transcript.is_none()
            && t.job.is_none()
            && let Ok(text) = std::fs::read(t.transcript_path())
            && let Ok(tr) = serde_json::from_slice::<Transcript>(&text)
        {
            t.transcript = Some(tr);
        }
    }
    let key = key(s);
    let transcriber = s.review_voice.transcriber.clone().unwrap_or_else(|| Arc::new(Deepgram));
    let mut needs_key = false;
    for &i in &pick {
        let Some(t) = s.review_voice.takes.get_mut(i) else { continue };
        if t.transcript.is_some() || t.job.is_some() || (t.error.is_some() && !retry) {
            continue;
        }
        let Some(k) = key.clone() else {
            needs_key = true;
            continue;
        };
        let slot: JobSlot = Arc::default();
        let (tr, wav) = (transcriber.clone(), t.wav.clone());
        t.error = None;
        if wait || cfg!(target_arch = "wasm32") {
            *lock(&slot) = Some(run_job(tr, wav, k));
        } else {
            let out = slot.clone();
            let spawned = std::thread::Builder::new().name("review voice transcription".into()).spawn(move || {
                let r = run_job(tr, wav, k);
                *lock(&out) = Some(r);
            });
            if let Err(e) = spawned {
                *lock(&slot) = Some(Err(format!("the transcription could not start: {e}")));
            }
        }
        t.job = Some(slot);
    }
    collect_jobs(s);
    let takes: Vec<&Take> = pick.iter().filter_map(|i| s.review_voice.takes.get(*i)).collect();
    let errors: Vec<Value> = takes.iter().filter_map(|t| t.error.as_ref().map(|e| json!({"take": t.id, "error": e}))).collect();
    let status = if needs_key {
        "needsKey"
    } else if takes.iter().any(|t| t.job.is_some()) {
        "transcribing"
    } else if !errors.is_empty() {
        "error"
    } else {
        "ready"
    };
    if status != "ready" {
        let msg = if needs_key { Value::from("needs a transcription key") } else { Value::Null };
        return Ok(
            json!({"status": status, "message": msg, "errors": errors, "notes": [], "merges": [], "takes": takes.iter().map(|t| t.json()).collect::<Vec<_>>()}),
        );
    }
    let mut all: Vec<ProposedNote> = Vec::new();
    let drawn_on = |q: u64| s.project.sequence(ItemId(q)).map(|x| x.notes.as_slice()).unwrap_or_default();
    for t in &takes {
        let Some(tr) = t.transcript.as_ref() else { continue };
        let mut pieces = propose(&t.id, tr, &t.journal);
        for n in pieces.iter_mut() {
            let drawn = drawn_on(n.sequence);
            attach_marks(std::slice::from_mut(n), &t.journal, drawn);
        }
        all.extend(pieces);
    }
    let merged = merges(&all, |q, id| drawn_on(q).iter().find(|d| d.id == id));
    Ok(json!({"status": "ready", "notes": all, "merges": merged}))
}

fn marker(wav: &Path, applied: bool) -> PathBuf {
    wav.with_extension(if applied { "applied" } else { "discarded" })
}

fn settled(wav: &Path) -> bool {
    marker(wav, true).exists() || marker(wav, false).exists()
}

/// The takes at `paths` are done with: their notes landed (`applied`) or their review was cancelled. They leave the
/// session's list and a marker beside each WAV keeps them from making notes again ([`pending`]); the WAVs stay.
pub fn settle(s: &mut Session, paths: &[String], applied: bool) {
    for path in paths {
        let wav = PathBuf::from(path);
        s.review_voice.takes.retain(|t| t.wav != wav);
        if wav.is_file() {
            let _ = std::fs::write(marker(&wav, applied), b"");
        }
    }
}

/// `review.voice.pending {sequence?}`: the takes of a review (in this project's `Review Recordings`) whose notes
/// never landed: the app quit while they were transcribing, or there was no key then. Listed only while a key is
/// set (then the app makes their notes), and never a take that is recording, transcribing or failed this session.
fn pending(s: &mut Session, p: &Value) -> Result<Value> {
    collect_jobs(s);
    let seq = u64_p(p, "sequence").or(s.state.active_sequence.map(|q| q.0));
    if key(s).is_none() {
        return Ok(json!({"takes": []}));
    }
    let dir = take_dir(s, &json!({}));
    let busy: Vec<&Path> = s
        .review_voice
        .takes
        .iter()
        .filter(|t| t.job.is_some() || t.error.is_some())
        .map(|t| t.wav.as_path())
        .chain(s.review_voice.active.as_ref().map(|a| a.wav.as_path()))
        .collect();
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten().take(10_000) {
        let wav = e.path();
        if wav.extension().and_then(|x| x.to_str()) != Some("wav") || settled(&wav) || busy.contains(&wav.as_path()) {
            continue;
        }
        let Ok(bytes) = std::fs::read(journal_path(&wav)) else { continue };
        let Ok(j) = serde_json::from_slice::<Journal>(&bytes) else { continue };
        if let Some(round) = j.round
            && seq.is_none_or(|q| q == j.sequence)
        {
            out.push(json!({"path": wav.to_string_lossy(), "sequence": j.sequence, "round": round, "startedAt": j.started_at_ms}));
        }
    }
    out.sort_by_key(|t| t["startedAt"].as_u64());
    Ok(json!({"takes": out}))
}

fn spec(
    id: &'static str,
    label: &'static str,
    params: &'static str,
    enabled: fn(&Session) -> std::result::Result<(), String>,
    run: fn(&mut Session, &Value) -> Result<Value>,
) -> CommandSpec {
    // Not journaled: they drive the microphone and the network, which a replay must not repeat.
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal: false }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(START, "Start Review Voice", r#"{"sequence":id?,"dir":str?}"#, can_start, start),
        spec("review.voice.pause", "Pause Review Voice", "{}", is_recording, pause),
        spec("review.voice.resume", "Resume Review Voice", "{}", is_recording, resume),
        spec("review.voice.stop", "Stop Review Voice", "{}", is_recording, stop),
        spec("review.voice.status", "Review Voice Status", "{}", always, status),
        spec(NOTES, "Review Voice Notes", r#"{"sequence":id?,"takes":[str]?,"paths":[str]?,"retry":bool?}"#, always, notes),
        spec(PENDING, "Review Voice Takes Waiting", r#"{"sequence":id?}"#, always, pending),
    ]
}

#[cfg(test)]
#[path = "review_voice_tests.rs"]
mod tests;
