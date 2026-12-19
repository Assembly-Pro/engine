//! `transcript.speakers`, `transcript.pauses`, the `transcript.import` summary and the windowed reads
//! (`sequence.editList` / `captions.list` with `from`/`to`): short answers instead of agent scripts.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::Session;
use crate::audio_analysis::{Analysis, TEST_ANALYSIS};
use assembly_project::{ItemId, Transcript, Word};
use assembly_time::Tick;

/// The demo project with a transcript on the first A1 clip's media: "Hello um world." (Speaker 1),
/// a 1.2 s pause, "Second speaker here." (Speaker 2), a 0.5 s pause, "Back." (Speaker 1).
/// Returns the session, the media item, its source in (seconds) and the import reply.
fn session() -> (Session, ItemId, f64, Value) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let clip = &s.active_sequence().unwrap().audio_tracks[0].items[0];
    let (item, sin) = (clip.item, clip.source_in);
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), source: "fixed".into(), ..Default::default() };
    for (text, a, b, sp) in [
        ("Hello", 0.2, 0.5, 0),
        ("um", 0.6, 0.9, 0),
        ("world.", 1.0, 1.4, 0),
        ("Second", 2.6, 3.0, 1),
        ("speaker", 3.0, 3.5, 1),
        ("here.", 3.5, 4.0, 1),
        ("Back.", 4.5, 4.8, 0),
    ] {
        let mut w = Word::new(text, sec(a), sec(b));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    let r = s.execute("transcript.import", json!({"item": item.0, "transcript": t})).unwrap();
    (s, item, sin.seconds(), r)
}

fn close(a: &Value, b: f64) -> bool {
    a.as_f64().is_some_and(|x| (x - b).abs() < 0.011)
}

#[test]
fn import_reply_names_speakers_and_span() {
    let (_, _, sin, r) = session();
    assert_eq!(r["speakers"].as_array().map(Vec::len), Some(2), "{r}");
    assert_eq!(r["speakers"][0][0], "Speaker 1", "{r}");
    assert!(close(&r["span"][0], sin + 0.2) && close(&r["span"][1], sin + 4.8), "{r}");
}

#[test]
fn speakers_counts_words_talk_and_turns() {
    let (mut s, item, sin, _) = session();
    let r = s.execute("transcript.speakers", json!({"item": item.0, "turns": true})).unwrap();
    assert_eq!(r["time"], "media seconds");
    let sp = r["speakers"].as_array().unwrap();
    assert_eq!(sp.len(), 2, "{r}");
    assert_eq!((sp[0]["name"].as_str(), sp[0]["words"].as_u64(), sp[0]["turns"].as_u64()), (Some("Speaker 1"), Some(4), Some(2)), "{r}");
    assert_eq!((sp[1]["words"].as_u64(), sp[1]["turns"].as_u64()), (Some(3), Some(1)), "{r}");
    assert_eq!(r["switches"], 2, "{r}");
    // turns: [start, end, speaker index]
    let t = r["turns"].as_array().unwrap();
    assert_eq!(t.len(), 3, "{r}");
    assert!(close(&t[1][0], sin + 2.6) && close(&t[1][1], sin + 4.0) && t[1][2] == 1, "{r}");
    // a window keeps only the words in it
    let w = s.execute("transcript.speakers", json!({"item": item.0, "start": sin + 2.5, "end": sin + 4.1})).unwrap();
    assert_eq!(w["speakers"].as_array().map(Vec::len), Some(1), "{w}");
    assert!(w.get("turns").is_none(), "turns only when asked: {w}");
    // no item: the open sequence (timeline seconds)
    let q = s.execute("transcript.speakers", json!({})).unwrap();
    assert_eq!(q["time"], "timeline seconds", "{q}");
    assert!(q.get("item").is_none());
}

#[test]
fn pauses_lists_long_gaps_with_their_words_and_fill() {
    let (mut s, item, sin, _) = session();
    let r = s.execute("transcript.pauses", json!({"item": item.0})).unwrap();
    assert_eq!(r["count"], 1, "only the 1.2 s gap is 1 s or longer: {r}");
    let p = &r["pauses"][0];
    assert!(close(&p[0], sin + 1.4) && close(&p[1], sin + 2.6) && close(&p[2], 1.2), "{r}");
    assert_eq!(p[3], "Hello um world. | Second speaker here.", "{r}");
    assert!(p.get(4).is_none(), "no analysis: no fill kind: {r}");

    let r = s.execute("transcript.pauses", json!({"item": item.0, "minSeconds": 0.4, "limit": 1})).unwrap();
    assert_eq!((r["count"].as_u64(), r["more"].as_u64()), (Some(2), Some(1)), "{r}");

    // with the audio analysis: the gap is quiet
    let a = Analysis { quiet: vec![[sin + 1.45, sin + 2.55]], ..Default::default() };
    TEST_ANALYSIS.with(|m| m.borrow_mut().insert(item, Arc::new(a)));
    let r = s.execute("transcript.pauses", json!({"item": item.0})).unwrap();
    assert_eq!(r["pauses"][0][4], "quiet", "{r}");
    let a = Analysis { events: vec![("laugh".into(), sin + 1.5, sin + 2.4)], ..Default::default() };
    TEST_ANALYSIS.with(|m| m.borrow_mut().insert(item, Arc::new(a)));
    let r = s.execute("transcript.pauses", json!({"item": item.0})).unwrap();
    assert_eq!(r["pauses"][0][4], "laugh", "{r}");
    TEST_ANALYSIS.with(|m| m.borrow_mut().remove(&item));

    assert!(s.execute("transcript.pauses", json!({"minSeconds": 0})).is_err());
    assert!(s.execute("transcript.pauses", json!({"item": 999_999})).is_err());
}

#[test]
fn answers_need_a_transcript() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let e = s.execute("transcript.speakers", json!({})).unwrap_err().to_string();
    assert!(e.contains("transcript.import"), "{e}");
}

#[test]
fn edit_list_window_and_track_filter() {
    let (mut s, _, _, _) = session();
    let all = s.execute("sequence.editList", json!({})).unwrap();
    let dur = all["duration"].as_f64().unwrap();
    let w = s.execute("sequence.editList", json!({"from": dur - 0.5, "to": dur})).unwrap();
    assert_eq!(w["partial"], true, "{w}");
    for rows in w["tracks"].as_object().unwrap().values() {
        for r in rows.as_array().unwrap() {
            assert!(r[1].as_f64().unwrap() > dur - 0.5, "only rows overlapping the window: {w}");
        }
    }
    // a window cannot be written back: it would remove every clip outside it
    let e = s.execute("sequence.applyEditList", json!({"list": w})).unwrap_err().to_string();
    assert!(e.contains("window"), "{e}");
    let v1 = s.execute("sequence.editList", json!({"track": "V1"})).unwrap();
    assert_eq!(v1["tracks"].as_object().unwrap().keys().collect::<Vec<_>>(), ["V1"], "{v1}");
    assert!(v1.get("partial").is_none(), "a whole track can be applied: {v1}");
    s.execute("sequence.applyEditList", json!({"list": v1})).unwrap();
    assert_eq!(s.execute("sequence.editList", json!({})).unwrap()["tracks"], all["tracks"], "applying a whole track read changes nothing");
}

#[test]
fn captions_list_window_and_text() {
    let (mut s, _, _, _) = session();
    s.execute("transcript.createCaptions", json!({"maxChars": 12})).unwrap();
    let all = s.execute("captions.list", json!({"compact": true})).unwrap();
    let caps = all["tracks"][0]["captions"].as_array().unwrap().clone();
    assert!(caps.len() >= 2, "{all}");
    let found = s.execute("captions.list", json!({"text": "SECOND  speaker"})).unwrap();
    let rows = found["tracks"][0]["captions"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{found}");
    assert!(rows[0][3].as_str().unwrap().contains("Second"), "{found}");
    assert!(found["tracks"][0].get("style").is_none(), "{found}");
    let first_end = caps[0][2].as_f64().unwrap();
    let w = s.execute("captions.list", json!({"to": first_end - 0.01})).unwrap();
    assert_eq!(w["tracks"][0]["captions"].as_array().map(Vec::len), Some(1), "{w}");
}

/// The answers are named on the job pages, at the step where agents used to read raw files (the separate `ask` page
/// was folded into them). Since the verbs (2026-12-03) they are `find` questions; `find` runs these commands.
#[test]
fn job_pages_name_the_answer_commands() {
    let mut s = Session::default();
    let page = |s: &mut Session, t: &str| s.execute("guide.editing", json!({"topic": t})).unwrap()["guide"].as_str().unwrap_or("").to_string();
    let pages: String = ["cut", "interview", "clips", "shorts", "narration", "revise", "looks"].iter().map(|t| page(&mut s, t)).collect();
    let known: Vec<String> =
        s.execute("command.list", json!({})).unwrap().as_array().unwrap().iter().filter_map(|c| c["id"].as_str().map(String::from)).collect();
    // `captions.list` stays a command (below) but no page sends agents to it since V4: caption words are fixed with
    // `captions fix=` (looks page), not found and retyped one by one.
    for ask in ["find \"", "find at=", "find from=", "find who", "find pauses", "find outline"] {
        assert!(pages.contains(ask), "a job page names `{ask}`");
    }
    for id in ["transcript.read", "transcript.search", "transcript.speakers", "transcript.pauses", "transcript.outline", "captions.list", "find"] {
        assert!(known.iter().any(|k| k == id), "{id} is a command");
    }
    assert!(pages.contains("assembly probe"), "file sizes: probe");
    assert!(s.execute("guide.editing", json!({"topic": "ask"})).is_err(), "no separate page");
}
