//! Dictation: press, talk, press again, read what was heard (the review's voice button). Works without a key.
//!
//! | command | does |
//! |---|---|
//! | `voice.dictate.start {dir?}` | open the microphone and record (a WAV beside the project, kept: every dictation stays a playable clip) |
//! | `voice.dictate.stop` | stop and transcribe: `{text}` when it is done within about a second, else `{pending: true}` |
//! | `voice.dictate.status` | `{state: idle / recording / transcribing / done / error, text?, error?, seconds?}` |
//! | `voice.dictate.file {path}` | transcribe an audio file the same way (tests and agents: a `say -o` AIFF proves the recognizer) |
//!
//! Who transcribes: the user's Deepgram key when one is set (Settings ▸ AI ▸ Transcription (Deepgram) key, or
//! `DEEPGRAM_API_KEY`), else the computer's own recognizer the app registers ([`register_local`]; Apple Speech on
//! macOS, on-device where the Mac supports it). The recording is `<project folder>/Review Recordings/Dictation
//! <time>.wav` (mono 16 kHz, the review voice format) with its text beside it (`.txt`). The microphone is the
//! voice-over input, read by [`pump`] each frame, so it cannot run with a voice-over or a review voice take.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, str_p};
use crate::review_voice::{Deepgram, INPUT_RATE, Resampler, lock, wav_header};
use crate::{EngineError, Result, Session};

/// How long `stop` waits for the text before answering `{pending: true}`.
const FAST_WAIT_MS: u64 = 1000;
/// Longest dictation (then it stops by itself).
const MAX_SECONDS: u64 = 15 * 60;
/// The microphone sent only zeros this long: probably no permission.
const SILENT_MS: u64 = 3000;

/// Whether the app may use the microphone or the speech recognizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Granted,
    /// Not asked yet (the system prompt has been started).
    Undecided,
    Denied,
    /// Not on this computer (or this build cannot ask).
    Unavailable,
}

/// The computer's own speech recognizer, registered by the desktop app.
#[derive(Clone, Copy)]
pub struct LocalSpeech {
    /// Shown as the provider ("apple").
    pub name: &'static str,
    pub microphone: fn() -> Access,
    pub speech: fn() -> Access,
    /// The words in an audio file; blocks (runs on a worker thread).
    pub transcribe: fn(&Path) -> std::result::Result<String, String>,
}

static LOCAL: OnceLock<LocalSpeech> = OnceLock::new();

/// Install the built-in recognizer (once, at startup; later calls are ignored).
pub fn register_local(l: LocalSpeech) {
    let _ = LOCAL.set(l);
}

fn local() -> Option<&'static LocalSpeech> {
    LOCAL.get()
}

type Slot = Arc<Mutex<Option<std::result::Result<String, String>>>>;

struct Recording {
    wav: PathBuf,
    file: std::fs::File,
    in_rate: u32,
    channel: usize,
    consumed: u64,
    written: u64,
    resampler: Resampler,
    started: u64,
    heard: bool,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Recording(Box<Recording>),
    Transcribing(Slot),
    Done(String),
    Error(String),
}

/// Dictation state of a session.
#[derive(Default)]
pub struct Dictation {
    phase: Phase,
    /// The last recording (or file) and how long it is.
    path: Option<PathBuf>,
    seconds: f64,
    provider: &'static str,
}

impl Dictation {
    pub fn recording(&self) -> bool {
        matches!(self.phase, Phase::Recording(_))
    }
}

fn now_ms() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Called by the host every frame: reads the microphone into the recording and picks up a finished text.
/// Returns whether it wants to be called again soon.
pub fn pump(s: &mut Session) -> bool {
    collect(&mut s.dictation);
    let now = now_ms();
    let Phase::Recording(r) = &mut s.dictation.phase else { return matches!(s.dictation.phase, Phase::Transcribing(_)) };
    let ms = now.saturating_sub(r.started);
    capture(r, &mut s.voiceover, ms);
    s.dictation.seconds = ms as f64 / 1000.0;
    if ms >= MAX_SECONDS * 1000 {
        let _ = stop(s, &json!({}));
    }
    true
}

fn capture(r: &mut Recording, vo: &mut crate::voiceover::VoiceOver, ms: u64) {
    use std::io::Write;
    let due = ms.saturating_mul(r.in_rate as u64) / 1000;
    let want = due.saturating_sub(r.consumed).min(r.in_rate as u64 * 60) as usize;
    if want == 0 {
        return;
    }
    let got = vo.input().read(want);
    let Some(samples) = got.get(r.channel).or(got.first()) else { return };
    r.consumed = r.consumed.saturating_add(samples.len() as u64);
    if samples.iter().any(|x| x.is_finite() && *x != 0.0) {
        r.heard = true;
    }
    let mut out = Vec::with_capacity(samples.len() / 2 + 1);
    r.resampler.push(samples, &mut out);
    let bytes: Vec<u8> = out.iter().flat_map(|x| x.to_le_bytes()).collect();
    if r.file.write_all(&bytes).is_ok() {
        r.written = r.written.saturating_add(out.len() as u64);
    }
}

fn collect(d: &mut Dictation) {
    let Phase::Transcribing(slot) = &d.phase else { return };
    let Some(done) = lock(slot).take() else { return };
    if let (Ok(text), Some(p)) = (&done, d.path.as_ref())
        && p.extension().is_some_and(|e| e == "wav")
    {
        let _ = std::fs::write(p.with_extension("txt"), text);
    }
    d.phase = match done {
        Ok(t) => Phase::Done(t),
        Err(e) => Phase::Error(e),
    };
}

const START: &str = "voice.dictate.start";
const FILE: &str = "voice.dictate.file";

fn can_start(s: &Session) -> std::result::Result<(), String> {
    if s.dictation.recording() {
        return Err("dictation is already recording".into());
    }
    if matches!(s.dictation.phase, Phase::Transcribing(_)) {
        return Err("the last dictation is still being transcribed".into());
    }
    if s.voiceover.recording() {
        return Err("a voice-over is recording".into());
    }
    if s.review_voice.recording() {
        return Err("a review voice take is recording".into());
    }
    Ok(())
}

fn is_recording(s: &Session) -> std::result::Result<(), String> {
    if s.dictation.recording() { Ok(()) } else { Err("dictation is not recording".into()) }
}

const MIC_DENIED: &str = "Assembly Pro may not use the microphone. Allow it in System Settings > Privacy & Security > Microphone.";
const SPEECH_DENIED: &str = "Speech recognition is turned off for Assembly Pro. Allow it in System Settings > Privacy & Security > Speech Recognition, or add a Deepgram key in Settings > AI.";
const NO_RECOGNIZER: &str = "This computer has no built-in speech recognition Assembly Pro can use. Add a Deepgram key in Settings > AI to dictate.";

/// Whether a transcription can happen at all (asks for the speech permission when it was never asked).
fn check_recognizer(s: &Session) -> std::result::Result<(), String> {
    if crate::review_voice::key(s).is_some() {
        return Ok(());
    }
    match local().map(|l| (l.speech)()) {
        Some(Access::Granted) | Some(Access::Undecided) => Ok(()),
        Some(Access::Denied) => Err(SPEECH_DENIED.into()),
        Some(Access::Unavailable) | None => Err(NO_RECOGNIZER.into()),
    }
}

fn start(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(Access::Denied) = local().map(|l| (l.microphone)()) {
        s.dictation.phase = Phase::Error(MIC_DENIED.into());
        return Err(EngineError::Other(MIC_DENIED.into()));
    }
    if let Err(e) = check_recognizer(s) {
        s.dictation.phase = Phase::Error(e.clone());
        return Err(EngineError::Other(e));
    }
    let dir = crate::review_voice::take_dir(s, p);
    std::fs::create_dir_all(&dir).map_err(|e| bad(START, format!("{}: {e}", dir.display())))?;
    let now = now_ms();
    let mut name = format!("Dictation {now}");
    let mut k = 1;
    while dir.join(format!("{name}.wav")).exists() {
        k += 1;
        name = format!("Dictation {now}-{k}");
    }
    let wav = dir.join(format!("{name}.wav"));
    let vo = s.prefs.voice_over.clone();
    let device = if vo.source.is_empty() { s.prefs.audio_hardware.default_input.clone() } else { vo.source.clone() };
    let format = match s.voiceover.input().start(&device, INPUT_RATE) {
        Ok(f) => f,
        Err(e) => {
            let msg = match crate::review_voice::input_error(&e) {
                "noMic" => "No microphone was found.".to_string(),
                "permission" => MIC_DENIED.to_string(),
                _ => format!("The microphone could not start: {e}"),
            };
            s.dictation.phase = Phase::Error(msg.clone());
            return Err(EngineError::Other(msg));
        }
    };
    use std::io::Write;
    let file = std::fs::File::create(&wav).and_then(|mut f| f.write_all(&wav_header(0)).map(|_| f));
    let file = match file {
        Ok(f) => f,
        Err(e) => {
            s.voiceover.input().stop();
            return Err(bad(START, format!("{}: {e}", wav.display())));
        }
    };
    let channel = (vo.input_channel as usize).min(format.channels.saturating_sub(1) as usize);
    s.dictation.path = Some(wav.clone());
    s.dictation.seconds = 0.0;
    s.dictation.phase = Phase::Recording(Box::new(Recording {
        wav: wav.clone(),
        file,
        in_rate: format.sample_rate.max(1),
        channel,
        consumed: 0,
        written: 0,
        resampler: Resampler::new(format.sample_rate),
        started: now,
        heard: false,
    }));
    Ok(json!({"ok": true, "path": wav.to_string_lossy()}))
}

/// Transcribe `path` on a worker thread; wait up to [`FAST_WAIT_MS`] for the text.
fn transcribe(s: &mut Session, path: PathBuf, wav_take: bool) -> Value {
    let slot: Slot = Arc::default();
    let key = crate::review_voice::key(s);
    let job: Box<dyn FnOnce() -> std::result::Result<String, String> + Send> = match (key, local()) {
        (Some(k), _) => {
            s.dictation.provider = "deepgram";
            let tr = s.review_voice.transcriber.clone().unwrap_or_else(|| Arc::new(Deepgram));
            let p = path.clone();
            Box::new(move || {
                let bytes = if wav_take { crate::review_voice::upload_bytes(&p)? } else { std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))? };
                let t = tr.transcribe(&bytes, &k).map_err(|e| crate::review_voice::scrub(&e, &k))?;
                Ok(t.utterances.iter().map(|u| u.text.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))
            })
        }
        (None, Some(l)) => {
            s.dictation.provider = l.name;
            let (f, p) = (l.transcribe, path.clone());
            Box::new(move || f(&p))
        }
        (None, None) => {
            s.dictation.provider = "";
            s.dictation.phase = Phase::Error(NO_RECOGNIZER.into());
            return json!({"error": NO_RECOGNIZER, "path": path.to_string_lossy()});
        }
    };
    let out = slot.clone();
    let spawned = std::thread::Builder::new().name("dictation".into()).spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).unwrap_or_else(|_| Err("the transcription stopped unexpectedly".into()));
        *lock(&out) = Some(r);
    });
    if let Err(e) = spawned {
        *lock(&slot) = Some(Err(format!("the transcription could not start: {e}")));
    }
    s.dictation.path = Some(path.clone());
    s.dictation.phase = Phase::Transcribing(slot.clone());
    let mut waited = 0;
    while waited < FAST_WAIT_MS && lock(&slot).is_none() {
        std::thread::sleep(std::time::Duration::from_millis(20));
        waited += 20;
    }
    collect(&mut s.dictation);
    let (p, provider) = (path.to_string_lossy().into_owned(), s.dictation.provider);
    match &s.dictation.phase {
        Phase::Done(t) => json!({"text": t, "path": p, "provider": provider, "seconds": s.dictation.seconds}),
        Phase::Error(e) => json!({"error": e, "path": p, "provider": provider}),
        _ => json!({"pending": true, "path": p, "provider": provider, "seconds": s.dictation.seconds}),
    }
}

fn stop(s: &mut Session, _: &Value) -> Result<Value> {
    use std::io::{Seek, SeekFrom, Write};
    let now = now_ms();
    if let Phase::Recording(r) = &mut s.dictation.phase {
        let ms = now.saturating_sub(r.started);
        capture(r, &mut s.voiceover, ms);
    }
    let Phase::Recording(mut r) = std::mem::take(&mut s.dictation.phase) else {
        return Err(bad("voice.dictate.stop", "dictation is not recording"));
    };
    s.voiceover.input().stop();
    s.dictation.seconds = now.saturating_sub(r.started) as f64 / 1000.0;
    let fixed = r.file.seek(SeekFrom::Start(0)).and_then(|_| r.file.write_all(&wav_header(r.written))).and_then(|_| r.file.flush());
    if let Err(e) = fixed {
        let msg = format!("{}: {e}", r.wav.display());
        s.dictation.phase = Phase::Error(msg.clone());
        return Ok(json!({"error": msg}));
    }
    if r.written == 0 || (!r.heard && s.dictation.seconds * 1000.0 >= SILENT_MS as f64) {
        let msg = if r.written == 0 {
            "Nothing was recorded."
        } else {
            "The microphone sent only silence. Check that Assembly Pro may use it (System Settings > Privacy & Security > Microphone)."
        };
        s.dictation.phase = Phase::Error(msg.into());
        return Ok(json!({"error": msg, "path": r.wav.to_string_lossy()}));
    }
    Ok(transcribe(s, r.wav.clone(), true))
}

fn file(s: &mut Session, p: &Value) -> Result<Value> {
    let path = str_p(p, "path").ok_or_else(|| bad(FILE, "path is required"))?;
    let path = PathBuf::from(path);
    if !path.is_file() {
        return Err(bad(FILE, format!("{} is not a file", path.display())));
    }
    check_recognizer(s).map_err(EngineError::Other)?;
    s.dictation.seconds = 0.0;
    Ok(transcribe(s, path, false))
}

fn status(s: &mut Session, _: &Value) -> Result<Value> {
    collect(&mut s.dictation);
    let d = &s.dictation;
    let (state, text, error) = match &d.phase {
        Phase::Idle => ("idle", None, None),
        Phase::Recording(_) => ("recording", None, None),
        Phase::Transcribing(_) => ("transcribing", None, None),
        Phase::Done(t) => ("done", Some(t.clone()), None),
        Phase::Error(e) => ("error", None, Some(e.clone())),
    };
    let mut error = error;
    if let Phase::Recording(r) = &d.phase
        && !r.heard
        && d.seconds * 1000.0 >= SILENT_MS as f64
    {
        error = Some("The microphone is sending only silence. Check that Assembly Pro may use it (System Settings > Privacy & Security > Microphone).".into());
    }
    Ok(json!({
        "state": state,
        "text": text,
        "error": error,
        "seconds": d.seconds,
        "path": d.path.as_ref().map(|p| p.to_string_lossy()),
        "provider": if d.provider.is_empty() { Value::Null } else { Value::from(d.provider) },
    }))
}

fn spec(
    id: &'static str,
    label: &'static str,
    params: &'static str,
    enabled: fn(&Session) -> std::result::Result<(), String>,
    run: fn(&mut Session, &Value) -> Result<Value>,
) -> CommandSpec {
    // Not journaled: they drive the microphone and the recognizer, which a replay must not repeat.
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal: false }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(START, "Start Dictation", r#"{"dir":str?}"#, can_start, start),
        spec("voice.dictate.stop", "Stop Dictation", "{}", is_recording, stop),
        spec("voice.dictate.status", "Dictation Status", "{}", always, status),
        spec(FILE, "Transcribe Audio File", r#"{"path":str}"#, can_start, file),
    ]
}
