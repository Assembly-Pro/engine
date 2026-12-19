//! Word-level captions through the commands, and the undo/redo round trip of every caption command
//! (spec 097 items 2, 3, 24).

use serde_json::{Value, json};

use crate::Session;
use assembly_project::{ClipId, Project, Transcript, Word};
use assembly_time::Tick;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

/// A transcript on the first A1 clip: "Hello um world." (Speaker 1), a pause, "Second speaker here." (Speaker 2).
fn with_transcript() -> Session {
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let sec = |x: f64| a.source_in + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, x, y, sp) in
        [("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0), ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1)]
    {
        let mut w = Word::new(text, sec(x), sec(y));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    t.source = "fixed".into();
    s.execute("transcript.set", json!({"item": a.item.0, "transcript": t})).unwrap();
    s
}

fn first_caption(s: &Session) -> assembly_project::Caption {
    s.active_sequence().unwrap().caption_tracks[0].captions[0].clone()
}

/// Run a command, then undo (the project is exactly as before) and redo (exactly as after).
fn round_trip(s: &mut Session, id: &str, p: Value) -> Value {
    let before: Project = (*s.project).clone();
    let r = s.execute(id, p.clone()).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
    let after: Project = (*s.project).clone();
    assert_ne!(before, after, "{id} changes the project");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(*s.project == before, "{id}: undo restores the project exactly");
    s.execute("edit.redo", json!({})).unwrap();
    assert!(*s.project == after, "{id}: redo restores the edit exactly");
    r
}

#[test]
fn highlighted_captions_are_one_caption_per_page_with_word_timing() {
    let mut s = with_transcript();
    let r = s.execute("transcript.createCaptions", json!({"preset": "karaoke"})).unwrap();
    assert_eq!((r["captions"].as_u64(), r["highlight"].as_bool()), (Some(2), Some(true)), "{r}");
    let t = s.active_sequence().unwrap().caption_tracks[0].clone();
    assert_eq!(t.style.highlight, Some([255, 212, 0, 255]));
    let c = &t.captions[0];
    assert_eq!(c.text, "Hello um world.", "no per-word markup");
    assert_eq!(c.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Hello", "um", "world."]);
    assert!(!c.untimed);
    // the spoken word changes the picture; scrubbing draws the same frame again
    let (rate, start) = (s.sequence_rate(), c.start);
    let at = |k: usize| start + c.words[k].start + rate.frame_duration();
    let draw = |t: Tick| assembly_captions::burn::track_overlay(&t_ref(&s), t, 640, 360).unwrap();
    fn t_ref(s: &Session) -> assembly_project::CaptionTrack {
        s.active_sequence().unwrap().caption_tracks[0].clone()
    }
    let (a, b) = (draw(at(0)), draw(at(2)));
    assert_ne!(a.px, b.px, "a different word is lit");
    assert_eq!(draw(at(0)).px, a.px, "pure function of time");
    // exports: one cue per page
    let path = std::env::temp_dir().join(format!("fc-words-{}.srt", std::process::id()));
    let r = s.execute("captions.export", json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(r["captions"], 2);
    let _ = std::fs::remove_file(path);
    // highlight off: no active-word colour, even with a preset that has one
    s.execute("transcript.createCaptions", json!({"preset": "social", "highlight": false})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.highlight, None);
    // highlight without a colour: the spoken word in the text colour (bold)
    s.execute("transcript.createCaptions", json!({"highlight": true})).unwrap();
    let st = &s.active_sequence().unwrap().caption_tracks[0].style;
    assert_eq!(st.highlight, Some(st.color));
}

#[test]
fn word_commands_are_short_and_list_words_on_request() {
    let mut s = with_transcript();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let id = first_caption(&s).id.0;
    let r = s.execute("captions.setWord", json!({"caption": id, "word": 1, "text": "uh"})).unwrap();
    assert_eq!(r, json!({"text": "Hello uh world."}));
    let r = s.execute("captions.setKeyWords", json!({"caption": id, "words": [2]})).unwrap();
    assert_eq!(r, json!({"captions": 1, "keys": 1}));
    let second = s.active_sequence().unwrap().caption_tracks[0].captions[1].id.0;
    let r = s.execute("captions.setKeyWords", json!({"keys": {(id.to_string()): [0], (second.to_string()): [1, 2]}})).unwrap();
    assert_eq!(r, json!({"captions": 2, "keys": 3}));
    // the transcript is not touched by a caption word fix
    let tr = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(tr["words"][1]["text"], "um");
    // default list output has no words; `words: true` adds them compactly
    let plain = s.execute("captions.list", json!({})).unwrap();
    assert!(plain["tracks"][0]["captions"][0].get("words").is_none());
    let l = s.execute("captions.list", json!({"words": true})).unwrap();
    let w = &l["tracks"][0]["captions"][0]["words"];
    assert_eq!(w[0][0], "Hello");
    assert_eq!(w[0].as_array().unwrap().len(), 4, "key word flag: {w}");
    assert_eq!(w[1].as_array().unwrap().len(), 3);
    // hostile parameters fail without changing anything
    let snap = s.project.clone();
    for bad in [
        json!({"caption": id, "word": 99, "text": "x"}),
        json!({"caption": id, "word": -1, "text": "x"}),
        json!({"caption": id, "word": 0}),
        json!({"caption": id, "word": 0, "text": 5}),
        json!({"caption": 424242, "word": 0, "key": true}),
    ] {
        assert!(s.execute("captions.setWord", bad.clone()).is_err(), "{bad}");
    }
    for bad in [json!({"keys": {"x": [0]}}), json!({"keys": {(id.to_string()): [99]}}), json!({"caption": id, "words": [-1]}), json!({"keys": [1]}), json!({})]
    {
        assert!(s.execute("captions.setKeyWords", bad.clone()).is_err(), "{bad}");
    }
    assert!(std::sync::Arc::ptr_eq(&snap, &s.project), "failed word commands change nothing");
}

#[test]
fn every_caption_command_undoes_and_redoes_exactly() {
    let mut s = with_transcript();
    // track and style commands
    let r = round_trip(&mut s, "captions.newTrack", json!({"name": "Subs"}));
    let tid = r["track"].as_u64().unwrap();
    round_trip(&mut s, "captions.setTrack", json!({"track": tid, "name": "Renamed", "language": "fr"}));
    round_trip(&mut s, "captions.setStyle", json!({"track": tid, "color": "#ffd400", "highlightColor": "#ff0000"}));
    round_trip(&mut s, "captions.hideAll", json!({}));
    round_trip(&mut s, "captions.showAll", json!({}));
    s.execute("captions.newTrack", json!({})).unwrap();
    round_trip(&mut s, "captions.showActiveOnly", json!({"track": "C1"}));
    round_trip(&mut s, "captions.deleteTrack", json!({"track": "C1"}));
    // caption edits
    let r = round_trip(&mut s, "captions.add", json!({"track": tid, "text": "one two three four", "seconds": 1.0, "durationSeconds": 2.0}));
    let id = r["caption"].as_u64().unwrap();
    round_trip(&mut s, "captions.insert", json!({"caption": id, "where": "after", "text": "after", "durationSeconds": 1.0}));
    round_trip(&mut s, "captions.setText", json!({"caption": id, "text": "one too three four", "speaker": "Ann"}));
    round_trip(&mut s, "captions.replace", json!({"find": "too", "with": "two", "caption": id}));
    round_trip(&mut s, "captions.setCaptionStyle", json!({"caption": id, "color": "#00ff00", "italic": true}));
    round_trip(&mut s, "captions.setWord", json!({"caption": id, "word": 3, "text": "for", "key": true}));
    round_trip(&mut s, "captions.setKeyWords", json!({"caption": id, "words": [0, 2]}));
    let rate = s.sequence_rate();
    let start = s.active_sequence().unwrap().find_caption(ClipId(id)).unwrap().1.start;
    let r = round_trip(&mut s, "captions.split", json!({"caption": id, "time": (start + rate.tick_of(24)).0}));
    let right = r["captions"][0].as_u64().unwrap();
    round_trip(&mut s, "captions.merge", json!({"captions": [id, right]}));
    round_trip(&mut s, "captions.trim", json!({"caption": id, "edge": "in", "deltaFrames": 6}));
    round_trip(&mut s, "captions.setTimes", json!({"caption": id, "startSeconds": 0.5, "endSeconds": 2.5}));
    round_trip(&mut s, "captions.move", json!({"captions": [id], "deltaFrames": -3}));
    round_trip(&mut s, "captions.delete", json!({"captions": [id], "ripple": true}));
    // caption files and transcript captions
    let path = std::env::temp_dir().join(format!("fc-words-undo-{}.srt", std::process::id()));
    std::fs::write(&path, "1\n00:00:00,500 --> 00:00:02,000\nHello there\n").unwrap();
    round_trip(&mut s, "captions.import", json!({"path": path.to_string_lossy()}));
    let _ = std::fs::remove_file(&path);
    round_trip(&mut s, "transcript.createCaptions", json!({"preset": "karaoke"}));
    // read-only and navigation commands add no undo step and leave the project alone
    let before = s.project.clone();
    let undo = s.history.undo.len();
    let any = first_caption(&s).id.0;
    for (id, p) in [
        ("captions.list", json!({"words": true})),
        ("captions.select", json!({"captions": [any]})),
        ("captions.goTo", json!({"caption": any})),
        ("captions.next", json!({})),
        ("captions.previous", json!({})),
    ] {
        let _ = s.execute(id, p);
    }
    assert!(*s.project == *before);
    assert_eq!(s.history.undo.len(), undo);
}

#[test]
fn make_captions_undoes_and_redoes_exactly() {
    let mut s = with_transcript();
    round_trip(&mut s, "captions.make", json!({"look": "Clean"}));
    assert!(first_caption(&s).words.len() > 1, "made captions carry their words");
}
