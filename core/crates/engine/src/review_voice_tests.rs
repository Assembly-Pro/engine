use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use assembly_project::revision::{Mark, RevisionNote, Shape};
use assembly_time::Tick;
use serde_json::json;

use super::*;
use crate::voiceover::{Synthetic, SyntheticInput};

fn sec(s: f64) -> Tick {
    Tick::from_seconds_f64(s)
}

fn w(text: &str, start_ms: u64, end_ms: u64) -> Word {
    Word { text: text.into(), start_ms, end_ms }
}

fn utt(words: Vec<Word>) -> Utterance {
    let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    Utterance { text, start_ms: words.first().map_or(0, |w| w.start_ms), end_ms: words.last().map_or(0, |w| w.end_ms), words }
}

/// A journal driven like the host does: one observe per 1/60 s frame.
struct Driver {
    j: Journal,
    rec: u64,
    t: Tick,
    playing: bool,
}

impl Driver {
    fn new() -> Self {
        let mut j = Journal::new(7, 1_000_000);
        j.observe(0, 1_000_000, 7, Tick::ZERO, false);
        Self { j, rec: 0, t: Tick::ZERO, playing: false }
    }
    /// Run for `ms`, the playhead advancing while playing.
    fn run(&mut self, ms: u64) {
        let end = self.rec + ms;
        while self.rec < end {
            let step = 16.min(end - self.rec);
            self.rec += step;
            if self.playing {
                self.t += Tick::from_units(step as i64, 1000);
            }
            self.j.observe(self.rec, 1_000_000 + self.rec, 7, self.t, self.playing);
        }
    }
    fn seek(&mut self, t: Tick) {
        self.t = t;
        self.j.observe(self.rec, 1_000_000 + self.rec, 7, self.t, self.playing);
    }
    fn play(&mut self, on: bool) {
        self.playing = on;
        self.j.observe(self.rec, 1_000_000 + self.rec, 7, self.t, self.playing);
    }
}

fn near(a: Tick, b: Tick) -> bool {
    (a.0 - b.0).abs() <= sec(0.05).0
}

#[test]
fn journal_maps_play_pause_scrub_and_jump() {
    let mut d = Driver::new();
    d.run(2000); // paused at 0 for 2 s
    d.play(true);
    d.run(5000); // plays 0..5
    d.play(false);
    d.run(3000); // paused at 5 for 3 s
    for i in 1..=40 {
        d.seek(sec(5.0 + i as f64 * 0.5)); // scrub to 25 s
        d.run(25);
    }
    d.play(true);
    d.run(2000); // plays 25..27
    d.seek(sec(120.0)); // jump while playing
    d.run(1000);
    let j = &d.j;
    let at = |ms: u64| j.map(ms).unwrap();
    assert_eq!(at(1000).t, Tick::ZERO);
    assert!(!at(1000).playing);
    assert!(near(at(4500).t, sec(2.5)), "{:?}", at(4500));
    assert!(at(4500).playing);
    assert!(near(at(8000).t, sec(5.0)));
    assert!(!at(8000).playing);
    let after_scrub = 10_000 + 40 * 25;
    assert!(near(at(after_scrub + 1000).t, sec(26.0)), "{:?}", at(after_scrub + 1000));
    assert!(near(at(after_scrub + 2500).t, sec(120.5)), "{:?}", at(after_scrub + 2500));
    // Before the first sample: the first sample.
    assert_eq!(Journal::new(1, 0).map(10), None);
    // Sampling stays cheap: paused frames add nothing, playing adds about 10 per second.
    assert!(j.samples.len() < 150, "{}", j.samples.len());
    // Moves: the scrub counts 20 s, plain playback counts nothing, the jump counts.
    assert!(j.moved_ms(2000, 7000) < 100);
    assert!((j.moved_ms(8000, after_scrub) - 20_000).abs() < 100);
    assert!(j.moved_ms(after_scrub + 1000, after_scrub + 2500) > 90_000);
    assert_eq!(j.wall_at(4500), 1_004_500);
}

#[test]
fn speech_splits_on_long_pauses_and_playhead_jumps() {
    let mut d = Driver::new();
    d.play(true);
    d.run(10_000); // 0..10 s
    d.seek(sec(60.0)); // jump mid-sentence at 10 s
    d.run(10_000);
    let t = Transcript {
        provider: "fake".into(),
        utterances: vec![
            utt(vec![w("Make", 1000, 1200), w("this", 1300, 1500), w("bigger.", 1600, 2000)]),
            // a 2 s silence inside one utterance splits it
            utt(vec![w("Cut", 3000, 3200), w("here.", 3300, 3600), w("And", 5600, 5800), w("this", 5900, 6100)]),
            // the jump at 10 s splits this one
            utt(vec![w("The", 9000, 9200), w("logo", 9300, 9600), w("is", 10_200, 10_300), w("late.", 10_400, 10_800)]),
        ],
    };
    let notes = propose("take", &t, &d.j);
    let texts: Vec<&str> = notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts, ["Make this bigger.", "Cut here.", "And this", "The logo", "is late."]);
    assert!(near(notes[0].at, sec(1.0)));
    assert!(near(notes[1].at, sec(3.0)));
    assert!(near(notes[3].at, sec(9.0)));
    assert!(near(notes[4].at, sec(60.2)), "{:?}", notes[4].at);
    // Played straight through: a duration; spanning the jump: none.
    assert!(notes[0].duration.is_some_and(|d| near(d, sec(1.0))));
    assert_eq!(notes[4].words.len(), 2);
    assert_eq!(notes[0].sequence, 7);
    assert_eq!(notes[0].said_at_ms, 1_001_000);
}

fn drawn(id: u64, created: Option<u64>, mark: bool) -> RevisionNote {
    RevisionNote {
        id,
        created_at_ms: created,
        mark: mark.then(|| Mark { shape: Shape::Circle, points: vec![[0.1, 0.1], [0.2, 0.2]] }),
        text: if id == 2 { "Logo".into() } else { String::new() },
        ..Default::default()
    }
}

#[test]
fn speech_joins_the_mark_drawn_around_the_same_moment() {
    let mut d = Driver::new();
    d.run(30_000);
    let t = Transcript {
        provider: "fake".into(),
        utterances: vec![utt(vec![w("Too", 5000, 5200), w("small.", 5300, 6000)]), utt(vec![w("Fine", 20_000, 20_500)])],
    };
    let mut notes = propose("take", &t, &d.j);
    // said 5.0-6.0 s into the take = wall 1_005_000..1_006_000
    let marks = [
        drawn(1, Some(1_008_500), true),  // 2.5 s after: in the window
        drawn(2, Some(1_005_500), true),  // during: closest
        drawn(3, Some(1_005_400), false), // no mark drawn: never
        drawn(4, None, true),             // no stamp: never
        drawn(5, Some(1_030_000), true),  // too far from both
    ];
    attach_marks(&mut notes, &d.j, &marks);
    assert_eq!(notes[0].mark_id, Some(2));
    assert_eq!(notes[1].mark_id, None);
    let only_late = [drawn(1, Some(1_008_500), true)];
    attach_marks(&mut notes, &d.j, &only_late);
    assert_eq!(notes[0].mark_id, Some(1));
    let edge = [drawn(1, Some(1_009_001), true)];
    attach_marks(&mut notes, &d.j, &edge);
    assert_eq!(notes[0].mark_id, None, "just past 3 s");
    attach_marks(&mut notes, &d.j, &marks);
    let m = merges(&notes, |q, id| (q == 7).then(|| marks.iter().find(|n| n.id == id)).flatten());
    assert_eq!(m, vec![json!({"mark_id": 2, "sequence": 7, "notes": [0], "text": "Logo Too small."})]);
}

#[test]
fn deepgram_answers_are_read_and_damaged_ones_are_safe() {
    let v = json!({"results": {"utterances": [
        {"start": 1.5, "end": 2.25, "transcript": "Hello there.", "words": [
            {"word": "hello", "punctuated_word": "Hello", "start": 1.5, "end": 1.8},
            {"word": "there", "punctuated_word": "there.", "start": 1.9, "end": 2.25}]},
        {"start": "x", "end": -4, "transcript": "", "words": [{"word": "odd", "start": 1e300, "end": null}]}
    ]}});
    let t = parse_deepgram(&v).unwrap();
    assert_eq!(t.utterances.len(), 2);
    assert_eq!(t.utterances[1].words[0], w("Hello", 1500, 1800));
    assert_eq!(t.utterances[1].words[1].text, "there.");
    assert_eq!(t.utterances[0].start_ms, 0, "hostile numbers clamp");
    // No utterances: the channel's words as one.
    let ch = json!({"results": {"channels": [{"alternatives": [{"transcript": "a b", "words": [{"word": "a", "start": 0.1, "end": 0.2}, {"word": "b", "start": 0.3, "end": 0.4}]}]}]}});
    assert_eq!(parse_deepgram(&ch).unwrap().utterances[0].end_ms, 400);
    assert!(parse_deepgram(&json!({"nope": 1})).is_err());
    assert_eq!(scrub("bad key dg-secret-1234 here", "dg-secret-1234"), "bad key <redacted> here");
}

#[test]
fn resampler_and_header_make_a_16k_take() {
    let mut r = Resampler::new(48_000);
    let mut out = Vec::new();
    r.push(&vec![0.5; 4800], &mut out);
    r.push(&[f32::NAN, 1.0, 1.0], &mut out);
    assert_eq!(out.len(), 1601);
    assert_eq!(out[0], (0.5f64 * 32767.0).round() as i16);
    let h = wav_header(16_000);
    assert_eq!(&h[0..4], b"RIFF");
    assert_eq!(u32::from_le_bytes([h[40], h[41], h[42], h[43]]), 32_000);
    assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), TAKE_RATE);
}

// ------------------------------------------------------------------------------------- end to end

/// Canned word timings; counts calls and remembers the key it got.
struct Fake {
    calls: AtomicUsize,
    bytes: AtomicUsize,
    fail: bool,
}

impl Transcriber for Fake {
    fn transcribe(&self, wav: &[u8], key: &str) -> std::result::Result<Transcript, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.bytes.store(wav.len(), Ordering::SeqCst);
        if self.fail {
            return Err(format!("refused key {key}"));
        }
        Ok(Transcript {
            provider: "fake".into(),
            utterances: vec![utt(vec![w("Make", 500, 700), w("it", 800, 900), w("red.", 1000, 1300)]), utt(vec![w("Spelling.", 3500, 4000)])],
        })
    }
}

struct Rig {
    s: Session,
    clock: Arc<AtomicU64>,
    fake: Arc<Fake>,
    dir: std::path::PathBuf,
}

fn rig(name: &str, fail: bool) -> Rig {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30, "video": 1, "audio": 1})).unwrap();
    let base = crate::temp_dir().join(format!("review-voice-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    // Takes are read back from disk only from a `Review Recordings` folder.
    let dir = base.join("Review Recordings");
    let clock = Arc::new(AtomicU64::new(1_700_000_000_000));
    let c = clock.clone();
    s.review_voice.clock = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    let fake = Arc::new(Fake { calls: AtomicUsize::new(0), bytes: AtomicUsize::new(0), fail });
    s.review_voice.transcriber = Some(fake.clone());
    s.voiceover.input = Some(Box::new(SyntheticInput::new(Synthetic::Buffer(vec![vec![0.25; 48_000 * 10]]))));
    Rig { s, clock, fake, dir }
}

impl Rig {
    fn clean(&self) {
        if let Some(base) = self.dir.parent() {
            let _ = std::fs::remove_dir_all(base);
        }
    }
    fn tick(&mut self, ms: u64, playing: bool) {
        for _ in 0..ms / 20 {
            self.clock.fetch_add(20, Ordering::SeqCst);
            if playing {
                let t = self.s.playhead() + Tick::from_units(20, 1000);
                self.s.set_playhead_sample(t);
            }
            pump(&mut self.s, playing);
        }
    }
}

#[test]
fn a_review_take_becomes_notes_pinned_to_the_edit_and_marks() {
    let mut r = rig("e2e", false);
    let seq = r.s.state.active_sequence.unwrap().0;
    let st = r.s.execute("review.voice.start", json!({"dir": r.dir.to_string_lossy()})).unwrap();
    assert_eq!(st["recording"], true);
    assert!(r.s.execute("review.voice.start", json!({})).is_err(), "one take at a time");
    assert!(r.s.execute("audio.voiceover.start", json!({})).is_err(), "the microphone is busy");
    r.s.set_playhead(sec(1.0));
    r.tick(400, false);
    r.tick(1600, true); // plays from 1 s while "Make it red." is said
    // a mark drawn while speaking is stamped
    r.s.execute("revision.add", json!({"mark": {"shape": "circle", "points": [[0.1, 0.1], [0.3, 0.3]]}, "text": "Title"})).unwrap();
    let note_id = r.s.active_sequence().unwrap().notes.last().map(|n| n.id).unwrap();
    assert!(r.s.active_sequence().unwrap().notes.last().unwrap().created_at_ms.is_some());
    r.s.execute("review.voice.pause", json!({})).unwrap();
    r.tick(5000, false); // paused 5 s: not part of the take
    r.s.execute("review.voice.resume", json!({})).unwrap();
    r.s.set_playhead(sec(40.0));
    r.tick(3000, false);
    let status = r.s.execute("review.voice.status", json!({})).unwrap();
    assert_eq!(status["recording"], true);
    assert!((status["seconds"].as_f64().unwrap() - 5.0).abs() < 0.05, "{status}");
    assert!(status["level"].as_f64().unwrap() > 0.2);
    assert_eq!(status["needsKey"], true);
    let stop = r.s.execute("review.voice.stop", json!({})).unwrap();
    let wav = std::path::PathBuf::from(stop["path"].as_str().unwrap());
    let bytes = std::fs::read(&wav).unwrap();
    assert_eq!((bytes.len() as u64 - WAV_HEADER) / 2, 5 * TAKE_RATE as u64, "the take is as long as it ran");
    assert!(std::path::Path::new(stop["journal"].as_str().unwrap()).is_file());
    // Not a clip: nothing was imported.
    assert!(r.s.project.items.values().all(|i| !i.name.contains("Review voice")));
    // Notes drawn after the take stop are not stamped.
    r.s.execute("revision.add", json!({"text": "later"})).unwrap();
    assert_eq!(r.s.active_sequence().unwrap().notes.last().unwrap().created_at_ms, None);

    // No key: the take is kept and nothing is sent.
    let n = r.s.execute("review.voice.notes", json!({"wait": true})).unwrap();
    assert_eq!(n["status"], "needsKey");
    assert_eq!(r.fake.calls.load(Ordering::SeqCst), 0);

    r.s.prefs.ai.deepgram_api_key = "dg-test-key-123456".into();
    let n = r.s.execute("review.voice.notes", json!({"sequence": seq, "wait": true})).unwrap();
    assert_eq!(n["status"], "ready", "{n}");
    assert_eq!(r.fake.bytes.load(Ordering::SeqCst), bytes.len());
    let notes = n["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["text"], "Make it red.");
    // said 0.5 s in, playing from 1 s at 0.4 s: edit time 1.1 s
    assert!((Tick(notes[0]["at"].as_i64().unwrap()).seconds() - 1.1).abs() < 0.05, "{}", notes[0]);
    assert_eq!(notes[0]["mark_id"], note_id);
    assert_eq!(notes[1]["text"], "Spelling.");
    assert!((Tick(notes[1]["at"].as_i64().unwrap()).seconds() - 40.0).abs() < 0.05, "{}", notes[1]);
    assert!(notes[1].get("mark_id").is_none());
    assert_eq!(n["merges"][0]["text"], "Title Make it red.");
    // Cached: asking again does not transcribe again, even in a new session from the files.
    r.s.execute("review.voice.notes", json!({"wait": true})).unwrap();
    assert_eq!(r.fake.calls.load(Ordering::SeqCst), 1);
    let mut fresh = rig("e2e-fresh", false);
    fresh.s.prefs.ai.deepgram_api_key = "dg-test-key-123456".into();
    let again = fresh.s.execute("review.voice.notes", json!({"paths": [wav.to_string_lossy()], "wait": true})).unwrap();
    assert_eq!(again["status"], "ready");
    assert_eq!(again["notes"].as_array().unwrap().len(), 2);
    assert_eq!(fresh.fake.calls.load(Ordering::SeqCst), 0);
    // The key shows up nowhere.
    let all = format!("{n}{again}{}{:?}", r.s.execute("review.voice.status", json!({})).unwrap(), r.s.prefs);
    assert!(!all.contains("dg-test-key-123456"));
    r.clean();
}

#[test]
fn a_failed_transcription_keeps_the_take_and_never_shows_the_key() {
    let mut r = rig("fail", false);
    r.fake = Arc::new(Fake { calls: AtomicUsize::new(0), bytes: AtomicUsize::new(0), fail: true });
    r.s.review_voice.transcriber = Some(r.fake.clone());
    r.s.execute("review.voice.start", json!({"dir": r.dir.to_string_lossy()})).unwrap();
    r.tick(1000, false);
    r.s.execute("review.voice.stop", json!({})).unwrap();
    r.s.prefs.ai.deepgram_api_key = "dg-secret-abcdef".into();
    // In the background: transcribing, then the error.
    let first = r.s.execute("review.voice.notes", json!({})).unwrap();
    assert!(matches!(first["status"].as_str(), Some("transcribing" | "error")), "{first}");
    let mut n = first;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if n["status"] != "transcribing" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        n = r.s.execute("review.voice.notes", json!({})).unwrap();
    }
    assert_eq!(n["status"], "error", "{n}");
    let text = format!("{n}{}", r.s.execute("review.voice.status", json!({})).unwrap());
    assert!(text.contains("<redacted>") && !text.contains("dg-secret-abcdef"), "{text}");
    assert!(r.s.review_voice.takes[0].wav.is_file(), "the take is kept to try again");
    // Not tried again on its own; `retry` tries again.
    assert_eq!(r.s.execute("review.voice.notes", json!({})).unwrap()["status"], "error");
    assert_eq!(r.fake.calls.load(Ordering::SeqCst), 1);
    r.s.execute("review.voice.notes", json!({"retry": true, "wait": true})).unwrap();
    assert_eq!(r.fake.calls.load(Ordering::SeqCst), 2);
    r.clean();
}

#[test]
fn no_microphone_is_reported_in_status() {
    struct NoMic;
    impl crate::voiceover::AudioInput for NoMic {
        fn devices(&self) -> Vec<String> {
            Vec::new()
        }
        fn channels(&self, _: &str) -> u16 {
            0
        }
        fn start(&mut self, _: &str, _: u32) -> std::result::Result<crate::voiceover::InputFormat, String> {
            Err("no input device".into())
        }
        fn read(&mut self, _: usize) -> Vec<Vec<f32>> {
            Vec::new()
        }
        fn discard(&mut self) {}
        fn stop(&mut self) {}
    }
    let mut r = rig("nomic", false);
    r.s.voiceover.input = Some(Box::new(NoMic));
    assert!(r.s.execute("review.voice.start", json!({"dir": r.dir.to_string_lossy()})).is_err());
    let st = r.s.execute("review.voice.status", json!({})).unwrap();
    assert_eq!((st["recording"].clone(), st["error"]["code"].clone()), (json!(false), json!("noMic")));
    // A microphone that sends only zeros (macOS without permission) is flagged after 3 s.
    let mut r = rig("silent", false);
    r.s.voiceover.input = Some(Box::new(SyntheticInput::new(Synthetic::Buffer(vec![vec![0.0; 10]]))));
    r.s.execute("review.voice.start", json!({"dir": r.dir.to_string_lossy()})).unwrap();
    r.tick(3200, false);
    let st = r.s.execute("review.voice.status", json!({})).unwrap();
    assert_eq!(st["error"]["code"], "silent");
    r.s.execute("review.voice.stop", json!({})).unwrap();
    r.clean();
}

#[test]
fn slower_microphones_are_held_to_real_speed() {
    // An 8 kHz headset (Bluetooth in call mode): every input sample lasts two take samples.
    let mut r = Resampler::new(8_000);
    let mut out = Vec::new();
    r.push(&vec![0.5; 800], &mut out);
    assert_eq!(out.len(), 1600, "0.1 s in, 0.1 s out");
    assert!(out.iter().all(|x| *x == (0.5f64 * 32767.0).round() as i16));
    // 44.1 kHz: still real time, chunk after chunk.
    let mut r = Resampler::new(44_100);
    let mut out = Vec::new();
    for _ in 0..10 {
        r.push(&vec![0.1; 4410], &mut out);
    }
    assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
    // 11.025 kHz.
    let mut r = Resampler::new(11_025);
    let mut out = Vec::new();
    r.push(&vec![0.1; 11_025], &mut out);
    assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
}

#[test]
fn takes_are_read_back_only_from_a_review_recordings_folder() {
    let mut r = rig("folder", false);
    let elsewhere = r.dir.parent().unwrap().join("Elsewhere");
    r.s.execute("review.voice.start", json!({"dir": elsewhere.to_string_lossy()})).unwrap();
    r.tick(500, false);
    let stop = r.s.execute("review.voice.stop", json!({})).unwrap();
    let wav = stop["path"].as_str().unwrap().to_string();
    // The session's own take is fine by path; the same file from another session is not.
    assert!(r.s.execute("review.voice.notes", json!({"paths": [wav.clone()]})).is_ok());
    let mut fresh = rig("folder-fresh", false);
    assert!(fresh.s.execute("review.voice.notes", json!({"paths": [wav]})).is_err());
    assert!(fresh.s.execute("review.voice.notes", json!({"paths": ["/etc/hosts"]})).is_err());
    fresh.clean();
    r.clean();
}

/// What the app does after Done while the transcript runs (review_panel.rs poll_transcript): ask with the review's
/// takes until ready, then add the notes and settle the takes.
fn land(r: &mut Rig, takes: &[String], round: u32) -> usize {
    let seq = r.s.state.active_sequence.unwrap();
    for _ in 0..1500 {
        let found = r.s.execute("review.voice.notes", json!({"paths": takes})).unwrap();
        match found["status"].as_str() {
            Some("transcribing") => std::thread::sleep(std::time::Duration::from_millis(2)),
            Some("ready") => {
                let (added, _) = crate::review::apply_voice(&mut r.s, seq, round, &found);
                settle(&mut r.s, takes, true);
                return added.len();
            }
            other => panic!("{other:?} {found}"),
        }
    }
    panic!("the transcript never came back");
}

fn voice_notes(s: &Session) -> usize {
    s.active_sequence().unwrap().notes.iter().filter(|n| n.source == assembly_project::NoteSource::Voice).count()
}

#[test]
fn a_take_makes_notes_once_and_a_cancelled_take_never_does() {
    let mut r = rig("once", false);
    r.s.prefs.ai.deepgram_api_key = "dg-test-key-123456".into();
    let dir = r.dir.to_string_lossy().into_owned();
    // Round 1: talk, Done, the notes land.
    r.s.execute("review.start", json!({})).unwrap();
    r.s.execute("review.voice.start", json!({"dir": dir})).unwrap();
    r.tick(2000, false);
    let done = r.s.execute("review.done", json!({})).unwrap();
    let takes = r.s.review.takes.clone();
    assert_eq!(takes.len(), 1);
    let added = match done["voiceStatus"].as_str() {
        Some("ready") => done["voiceNotes"].as_array().unwrap().len(),
        Some("transcribing") => land(&mut r, &takes, 1),
        other => panic!("{other:?}"),
    };
    assert_eq!((added, voice_notes(&r.s)), (2, 2));
    // One undo step for all of them.
    let undo = r.s.history.undo.len();
    assert_eq!(r.s.history.undo.last().map(|u| u.0.as_str()), Some("Add Voice Notes"));
    assert!(r.s.review_voice.takes.is_empty(), "the take is settled");
    assert!(std::path::Path::new(&takes[0]).with_extension("applied").is_file());

    // Review the same version again and Done without talking: the first take's words do not come back.
    r.s.execute("review.start", json!({})).unwrap();
    let again = r.s.execute("review.done", json!({})).unwrap();
    assert_eq!(again["voiceStatus"], "empty");
    assert_eq!(r.s.execute("review.voice.notes", json!({})).unwrap()["status"], "empty", "nothing left to make notes from");
    assert_eq!(voice_notes(&r.s), 2);

    // Talk, then Cancel: no notes, now or at the next Done.
    r.s.execute("review.start", json!({})).unwrap();
    r.s.execute("review.voice.start", json!({"dir": dir})).unwrap();
    r.tick(2000, false);
    let cancelled = r.s.review.takes.clone();
    r.s.execute("review.cancel", json!({})).unwrap();
    assert!(std::path::Path::new(&cancelled[0]).is_file(), "the WAV is kept");
    assert!(std::path::Path::new(&cancelled[0]).with_extension("discarded").is_file());
    r.s.execute("review.start", json!({})).unwrap();
    assert_eq!(r.s.execute("review.done", json!({})).unwrap()["voiceStatus"], "empty");
    assert_eq!(voice_notes(&r.s), 2);
    assert_eq!(r.s.history.undo.len(), undo);
    assert_eq!(r.fake.calls.load(Ordering::SeqCst), 1, "only the first take was ever sent");
    r.clean();
}

#[test]
fn takes_left_without_notes_are_found_again_once_a_key_is_set() {
    let mut r = rig("pending", false);
    let base = r.dir.parent().unwrap().to_path_buf();
    // A saved project: takes go to `<project folder>/Review Recordings`.
    r.s.path = Some(base.join("p.assembly").to_string_lossy().into_owned());
    let seq = r.s.state.active_sequence.unwrap().0;
    // A take outside any review is not a review's.
    r.s.execute("review.voice.start", json!({})).unwrap();
    r.tick(500, false);
    r.s.execute("review.voice.stop", json!({})).unwrap();
    // Round 1 with no key: Done keeps the take, no notes.
    r.s.execute("review.start", json!({})).unwrap();
    r.s.execute("review.voice.start", json!({})).unwrap();
    r.tick(2000, false);
    assert_eq!(r.s.execute("review.done", json!({})).unwrap()["voiceStatus"], "needsKey");
    assert_eq!(voice_notes(&r.s), 0);
    assert_eq!(r.s.execute("review.voice.pending", json!({})).unwrap()["takes"], json!([]), "nothing to do without a key");

    // Quit and come back (a new session on the same project), then add a key.
    let mut back = rig("pending-back", false);
    back.s.path = r.s.path.clone();
    back.s.project = r.s.project.clone();
    back.s.state.active_sequence = r.s.state.active_sequence;
    back.s.prefs.ai.deepgram_api_key = "dg-test-key-123456".into();
    let pending = back.s.execute("review.voice.pending", json!({})).unwrap();
    let list = pending["takes"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{pending}");
    assert_eq!((list[0]["sequence"].as_u64(), list[0]["round"].as_u64()), (Some(seq), Some(1)));
    let paths = vec![list[0]["path"].as_str().unwrap().to_string()];
    assert_eq!(land(&mut back, &paths, 1), 2);
    assert_eq!(back.s.execute("review.voice.pending", json!({})).unwrap()["takes"], json!([]), "made once");
    back.clean();
    r.clean();
    let _ = std::fs::remove_dir_all(&base);
}
