//! Text editing panel commands (text_edit.rs): deleted words read from the timeline, restore, move,
//! copy / cut / paste, correct, replace, set speaker.

use serde_json::{Value, json};

use crate::Session;
use assembly_project::{ItemId, Transcript, Word};
use assembly_time::Tick;

/// The demo project with a transcript on the first A1 clip's media: "Hello um world." (Speaker 1),
/// a 1.2 s pause, "Second speaker here." (Speaker 2).
fn session() -> (Session, ItemId) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let it = &s.active_sequence().unwrap().audio_tracks[0].items[0];
    let (item, sin) = (it.item, it.source_in);
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, a, b, sp) in
        [("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0), ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1)]
    {
        let mut w = Word::new(text, sec(a), sec(b));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
    (s, item)
}

fn words(s: &mut Session) -> Vec<String> {
    let d = s.execute("transcript.document", json!({})).unwrap();
    d["words"].as_array().unwrap().iter().map(|w| w[0].as_str().unwrap().to_string()).collect()
}

fn doc(s: &mut Session) -> Value {
    s.execute("transcript.document", json!({})).unwrap()
}

#[test]
fn the_document_lists_words_speakers_fillers_and_pauses() {
    let (mut s, _) = session();
    let d = doc(&mut s);
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    assert_eq!(d["speakers"], json!(["Speaker 1", "Speaker 2"]));
    assert_eq!(d["paragraphs"], json!([[0, 2], [3, 5]]));
    assert_eq!(d["fillers"], json!([[1, 1]]), "{d}");
    assert_eq!(d["pauses"][0]["after"], 2, "{d}");
    assert_eq!(d["deleted"], json!([]));
    s.execute("markers.addChapter", json!({"time": d["words"][3][1].as_f64().map(|x| (x * 254_016_000_000.0) as i64 - 1000), "name": "Part two"})).unwrap();
    let d = doc(&mut s);
    let scene = d["scenes"].as_array().unwrap().iter().find(|m| m["name"] == "Part two").unwrap();
    assert_eq!((scene["before"].as_u64(), scene["chapter"].as_bool()), (Some(3), Some(true)), "{d}");
}

#[test]
fn deleted_words_show_at_their_cut_and_restore_brings_them_back() {
    let (mut s, item) = session();
    let before = s.active_sequence().unwrap().duration();
    s.execute("transcript.extract", json!({"from": 1})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "world.", "Second", "speaker", "here."]);
    let d = doc(&mut s);
    let cut = &d["deleted"][0];
    assert_eq!(cut["words"], json!(["um"]), "{d}");
    assert_eq!(cut["before"], 1, "shown before world.");
    assert_eq!(cut["item"], item.0);
    let at = cut["at"].as_i64().unwrap();

    s.execute("transcript.restore", json!({"at": at})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    assert_eq!(s.active_sequence().unwrap().duration(), before, "every track is back in sync");
    assert_eq!(doc(&mut s)["deleted"], json!([]));
    s.active_sequence().unwrap().check().unwrap();
    // the cut clips are one clip again
    let a1 = &s.active_sequence().unwrap().audio_tracks[0];
    assert!(!a1.items.windows(2).any(|w| w[0].end() == w[1].start && w[0].item == w[1].item && assembly_edit::through::is_through_edit(&w[0], &w[1])));
    // one Undo
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "world.", "Second", "speaker", "here."]);
    assert!(s.execute("transcript.restore", json!({"at": at + 1})).is_err(), "no cut there");
}

#[test]
fn restore_some_of_the_deleted_words() {
    let (mut s, _) = session();
    s.execute("transcript.extract", json!({"from": 0, "to": 2})).unwrap();
    assert_eq!(words(&mut s), ["Second", "speaker", "here."]);
    // the cut at the clip's head is not an edit point between two clips: lift a later range instead
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("transcript.extract", json!({"from": 1, "to": 4})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "here."]);
    let d = doc(&mut s);
    let cut = &d["deleted"][0];
    assert_eq!(cut["words"], json!(["um", "world.", "Second", "speaker"]), "{d}");
    let first = cut["first"].as_u64().unwrap();
    // bring back "world." only
    s.execute("transcript.restore", json!({"at": cut["at"], "from": first + 1, "to": first + 1})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "world.", "here."]);
    let d = doc(&mut s);
    assert_eq!(d["deleted"].as_array().unwrap().len(), 2, "um before, Second speaker after: {d}");
    s.active_sequence().unwrap().check().unwrap();
}

#[test]
fn move_text_before_another_word() {
    let (mut s, _) = session();
    let before = s.active_sequence().unwrap().duration();
    // "Second speaker here." before "Hello"
    s.execute("transcript.move", json!({"from": 3, "to": 5, "before": 0})).unwrap();
    assert_eq!(words(&mut s), ["Second", "speaker", "here.", "Hello", "um", "world."]);
    assert_eq!(s.active_sequence().unwrap().duration(), before, "a move keeps the length");
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    // "Hello" to the end
    s.execute("transcript.move", json!({"from": 0, "before": 6})).unwrap();
    assert_eq!(words(&mut s), ["um", "world.", "Second", "speaker", "here.", "Hello"]);
    assert!(s.execute("transcript.move", json!({"from": 0, "to": 3, "before": 2})).is_err(), "inside itself");
    let r = s.execute("transcript.move", json!({"from": 0, "before": 0})).unwrap();
    assert_eq!(r["moved"], false);
}

#[test]
fn copy_cut_and_paste_text() {
    let (mut s, _) = session();
    let before = s.active_sequence().unwrap().duration();
    let clip = s.execute("transcript.copy", json!({"from": 0})).unwrap()["clip"].clone();
    assert_eq!(clip["text"], "Hello");
    assert!(!clip["pieces"].as_array().unwrap().is_empty());
    s.execute("transcript.paste", json!({"before": 6, "clip": clip})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here.", "Hello"]);
    assert!(s.active_sequence().unwrap().duration() > before);
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();

    let clip = s.execute("transcript.cut", json!({"from": 3, "to": 5})).unwrap()["clip"].clone();
    assert_eq!(words(&mut s), ["Hello", "um", "world."]);
    s.execute("transcript.paste", json!({"before": 0, "clip": clip})).unwrap();
    assert_eq!(words(&mut s), ["Second", "speaker", "here.", "Hello", "um", "world."]);
    s.active_sequence().unwrap().check().unwrap();
    assert!(s.execute("transcript.paste", json!({"before": 0, "clip": {"duration": 0}})).is_err());
}

#[test]
fn correct_replace_and_set_speaker_change_text_only() {
    let (mut s, item) = session();
    let before = s.active_sequence().unwrap().duration();
    s.execute("transcript.correct", json!({"from": 0, "text": "Hullo"})).unwrap();
    assert_eq!(words(&mut s)[0], "Hullo");
    // more words than before: spread over the old words' time
    s.execute("transcript.correct", json!({"from": 3, "to": 4, "text": "The second person"})).unwrap();
    assert_eq!(words(&mut s), ["Hullo", "um", "world.", "The", "second", "person", "here."]);
    let t = &s.project.transcripts[&item];
    t.check().unwrap();
    assert_eq!(t.words[3].speaker, Some(1));
    assert_eq!(s.active_sequence().unwrap().duration(), before, "the media is untouched");

    let r = s.execute("transcript.replace", json!({"find": "world.", "with": "planet."})).unwrap();
    assert_eq!(r["replaced"], 1, "{r}");
    assert_eq!(words(&mut s)[2], "planet.");
    let r = s.execute("transcript.replace", json!({"find": "nothing", "with": "x"})).unwrap();
    assert_eq!(r["replaced"], 0);

    let before_words = words(&mut s).len();
    s.execute("transcript.hide", json!({"from": 1})).unwrap();
    assert_eq!(words(&mut s).len(), before_words - 1, "um leaves the text");
    assert_eq!(s.active_sequence().unwrap().duration(), before, "and its media stays");
    s.execute("edit.undo", json!({})).unwrap();

    s.execute("transcript.setSpeaker", json!({"from": 0, "to": 2, "name": "Ann"})).unwrap();
    let d = doc(&mut s);
    assert_eq!(d["speakers"][0], "Ann", "{d}");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(doc(&mut s)["speakers"][0], "Speaker 1");
    assert!(s.execute("transcript.correct", json!({"from": 0, "text": "  "})).is_err());
}
