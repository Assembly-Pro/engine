use serde_json::{Value, json};

use super::{parse_captions, parse_json};
use crate::Session;

const TPS: f64 = 254016000000.0;

/// The demo fixture, its first footage item, with words "hello world" (1.0-2.0 s), a 3 s pause,
/// "um" and "goodbye now" (5.0-6.5 s), imported from Deepgram-shaped seconds.
fn session() -> (Session, u64) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let w = |t: &str, a: f64, b: f64| json!({"word": t, "start": a, "end": b, "speaker": 0});
    let dg = json!({"words": [w("hello", 1.0, 1.5), w("world", 1.6, 2.0), w("um", 5.0, 5.2), w("goodbye", 5.5, 6.0), w("now", 6.1, 6.5)]});
    let r = s.execute("transcript.set", json!({"item": item, "transcript": dg})).unwrap();
    assert_eq!(r["words"], 5, "transcript.set reads the Deepgram shape in seconds: {r}");
    (s, item)
}

#[test]
fn reads_the_common_transcript_shapes() {
    let dg =
        json!({"results": {"channels": [{"alternatives": [{"words": [{"word": "hi", "punctuated_word": "Hi.", "start": 0.5, "end": 0.9, "speaker": 1}]}]}]}});
    let t = parse_json(&dg).unwrap();
    assert_eq!((t.words[0].text.as_str(), t.words[0].start.seconds(), t.speakers.len()), ("Hi.", 0.5, 2));
    let whisper = json!({"segments": [{"start": 0.0, "end": 1.0, "text": " a b", "words": [{"word": " a", "start": 0.0, "end": 0.4}, {"word": " b", "start": 0.5, "end": 1.0}]}, {"start": 2.0, "end": 3.0, "text": "c d"}]});
    let t = parse_json(&whisper).unwrap();
    assert_eq!(t.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["a", "b", "c", "d"], "segments without words are spread");
    assert!((t.words[3].end.seconds() - 3.0).abs() < 1e-6);
    let per_clip = json!({"text": "x", "sentences": [{"text": " So", "start": 0.8, "end": 1.4, "tokens": [{"text": " So", "start": 0.8, "end": 1.2, "confidence": 0.9}]}]});
    assert_eq!(parse_json(&per_clip).unwrap().words[0].text, "So");
    // local analysis (Parakeet) word pieces: a leading space starts a word
    let tok = |t: &str, a: f64, b: f64| json!({"text": t, "start": a, "end": b, "confidence": 0.9});
    let pieces = json!({"sentences": [{"text": " The chicken's ready.", "start": 1.4, "end": 2.6, "tokens": [tok(" The", 1.44, 1.68), tok(" ch", 1.68, 1.84), tok("ic", 1.84, 2.0), tok("ken", 2.0, 2.16), tok("'", 2.16, 2.32), tok("s", 2.32, 2.32), tok(" ready", 2.32, 2.5), tok(".", 2.5, 2.6)]}]});
    let t = parse_json(&pieces).unwrap();
    assert_eq!(t.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["The", "chicken's", "ready."], "pieces join into words");
    assert!((t.words[1].start.seconds() - 1.68).abs() < 1e-6 && (t.words[1].end.seconds() - 2.32).abs() < 1e-6, "a joined word spans its pieces");
    let number =
        json!({"sentences": [{"tokens": [tok(" water", 1.0, 1.2), tok(" for", 1.2, 1.4), tok(" ", 1.4, 1.4), tok("5", 1.4, 1.5), tok("0", 1.5, 1.6)]}]});
    assert_eq!(
        parse_json(&number).unwrap().words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["water", "for", "50"],
        "a blank token starts a new word"
    );
    let short = json!({"sentences": [{"tokens": [tok(" The", 1.0, 1.2), tok(" ch", 1.2, 1.3), tok("ic", 1.3, 1.4), tok("ken", 1.4, 1.5)]}, {"tokens": [tok(" En", 2.0, 2.1), tok("jo", 2.1, 2.2), tok("y", 2.2, 2.3), tok(".", 2.3, 2.4)]}]});
    assert_eq!(
        parse_json(&short).unwrap().words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["The", "chicken", "Enjoy."],
        "a one-word sentence of pieces joins too"
    );
    let whole = json!({"sentences": [{"tokens": [tok("yes", 1.0, 1.2), tok("no", 1.3, 1.5)]}]});
    assert_eq!(parse_json(&whole).unwrap().words.len(), 2, "tokens without leading spaces stay whole words");
    let native_ticks = json!({"words": [{"text": "t", "start": TPS as i64, "end": (2.0 * TPS) as i64}]});
    assert_eq!(parse_json(&native_ticks).unwrap().words[0].start.seconds(), 1.0);
    let native_secs = json!({"words": [{"text": "t", "start": 1, "end": 2}]});
    assert_eq!(parse_json(&native_secs).unwrap().words[0].end.seconds(), 2.0, "small integers are seconds");
    let utt = json!({"utterances": [{"start": 0.0, "end": 2.0, "speaker": 0, "transcript": "one two"}]});
    assert_eq!(parse_json(&utt).unwrap().words.len(), 2);
    assert!(parse_json(&json!({"nope": 1})).is_err());
    let srt = b"1\n00:00:01,000 --> 00:00:02,000\nHello there\n\n2\n00:00:03,000 --> 00:00:04,000\nGeneral Kenobi\n";
    let t = parse_captions(srt, Some("srt")).unwrap();
    assert_eq!(t.words.len(), 4);
    assert!(t.words[0].start.seconds() >= 1.0 - 1e-6 && t.words[3].end.seconds() <= 4.0 + 1e-6);
}

#[test]
fn imports_files_and_folders_by_path() {
    let (mut s, item) = session();
    let dir = std::env::temp_dir().join(format!("fc-tx-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("take.json");
    std::fs::write(&f, json!({"words": [{"word": "a", "start": 0.1, "end": 0.2}]}).to_string()).unwrap();
    let r = s.execute("transcript.import", json!({"item": item, "path": f.to_string_lossy()})).unwrap();
    assert_eq!(r["words"], 1);
    let srt = dir.join("take.srt");
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,000\nHello there\n").unwrap();
    let r = s.execute("transcript.set", json!({"item": item, "path": srt.to_string_lossy()})).unwrap();
    assert_eq!(r["words"], 2, "transcript.set takes a path too: {r}");
    // a folder matches files to media by name; nothing matches here, and that is an error naming the files
    let e = s.execute("transcript.import", json!({"folder": dir.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("take.json"), "{e}");
    assert!(s.execute("transcript.import", json!({"item": item})).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn from_transcript_builds_a_tight_cut_in_one_call() {
    let (mut s, item) = session();
    let undo = s.history.undo.len();
    let r = s
        .execute("sequence.fromTranscript", json!({"item": item, "keep": ["hello world", {"from": "goodbye", "to": "now"}], "pad": 0, "name": "Cut"}))
        .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo");
    assert_eq!(r["clips"], 2, "{r}");
    let d = r["duration"].as_f64().unwrap();
    assert!((d - 2.0).abs() < 0.1, "1.0 s + 1.0 s of words, frame-snapped: {r}");
    assert_eq!(r["ranges"][1][3], "goodbye now");
    let words = crate::transcript::sequence_words(&s);
    assert_eq!(words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["hello", "world", "goodbye", "now"]);
    // the whole item with pauses and fillers out
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.5, 7.0]], "removePauses": 1.0, "removeFillers": true})).unwrap();
    let words = crate::transcript::sequence_words(&s);
    assert!(!words.iter().any(|w| w.text == "um"), "filler gone: {r}");
    assert!(r["removedSeconds"].as_f64().unwrap() > 2.5, "the 3 s pause is gone: {r}");
    // an edge inside a word moves out to the word
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[1.2, 1.8]]})).unwrap();
    assert_eq!(r["ranges"][0][1].as_f64(), Some(1.0));
    assert_eq!(r["ranges"][0][2].as_f64(), Some(2.0));
    for bad in [json!({"item": item, "keep": ["not said"]}), json!({"item": item, "keep": [[3, 1]]}), json!({"item": item, "bogus": 1})] {
        assert!(s.execute("sequence.fromTranscript", bad.clone()).is_err(), "{bad}");
    }
    // no `item` with one source that has a transcript: that source
    assert!(s.execute("sequence.fromTranscript", json!({"keep": [[1.0, 2.0]]})).is_ok());
}

fn rows<'a>(l: &'a Value, t: &str) -> &'a Vec<Value> {
    l["tracks"][t].as_array().unwrap()
}

#[test]
fn edit_list_round_trips_and_revises_in_one_write() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": ["hello world", "goodbye now"], "pad": 0})).unwrap();
    let list = s.execute("sequence.editList", json!({})).unwrap();
    let v1 = rows(&list, "V1");
    assert_eq!(v1.len(), 2, "{list}");
    assert_eq!(v1[0][5], "A1", "the linked audio is folded into the video row: {list}");
    assert!(list["tracks"].get("A1").is_none(), "{list}");
    assert!(list.to_string().len() < 600, "compact: {}", list.to_string().len());
    // applying the list unchanged changes nothing
    let before = s.active_sequence().unwrap().clone();
    let r = s.execute("sequence.applyEditList", json!({"list": list.clone()})).unwrap();
    assert_eq!((r["kept"].as_u64(), r["added"].as_u64()), (Some(2), Some(0)), "{r}");
    let after = s.active_sequence().unwrap();
    assert_eq!(before.video_tracks[0].items, after.video_tracks[0].items);
    assert_eq!(before.audio_tracks[0].items, after.audio_tracks[0].items);
    // revision: drop the first clip, move the second to 0, and add the first again at the end as a new clip
    let second = v1[1].clone();
    let len = second[1].as_f64().unwrap() - second[0].as_f64().unwrap();
    let new_list = json!({"tracks": {"V1": [
        [0.0, len, second[2], second[3], second[4], "A1"],
        [len, len + 0.5, item, 1.0, null, "A1"],
    ]}});
    let undo = s.history.undo.len();
    let r = s.execute("sequence.applyEditList", json!({"list": new_list})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo: {r}");
    assert_eq!((r["kept"].as_u64(), r["added"].as_u64()), (Some(1), Some(1)), "{r}");
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 2);
    assert_eq!(q.audio_tracks[0].items.len(), 2, "linked audio follows: {:?}", q.audio_tracks[0].items.iter().map(|c| c.start).collect::<Vec<_>>());
    assert_eq!(q.video_tracks[0].items[0].id.0, second[4].as_u64().unwrap(), "the clip is reused (its effects stay)");
    let words = crate::transcript::sequence_words(&s);
    assert_eq!(words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["goodbye", "now", "hello"]);
    for bad in [json!({"list": {"tracks": {"V9": []}}}), json!({"list": {"tracks": {"V1": [[2, 1, item, 0]]}}}), json!({})] {
        assert!(s.execute("sequence.applyEditList", bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn markers_keep_their_moment_when_an_edit_list_moves_the_picture() {
    let (mut s, _) = session();
    s.execute("markers.add", json!({"seconds": 4.0, "name": "late point"})).unwrap();
    s.execute("markers.add", json!({"seconds": 1.5, "name": "cut point"})).unwrap();
    let before = s.execute("sequence.editList", json!({})).unwrap();
    let rows = before["tracks"]["V1"].as_array().unwrap().clone();
    let row = rows[0].as_array().unwrap().clone();
    let (start, end, src) = (row[0].as_f64().unwrap(), row[1].as_f64().unwrap(), row[3].as_f64().unwrap());
    assert!(start <= 0.01 && end > 4.5, "one clip under both markers: {before}");
    // cut 1.0-3.0 out of the first clip, everything after closes up, as an edit list
    let mut a = row.clone();
    a[1] = json!(1.0);
    let mut b = row.clone();
    b[0] = json!(1.0);
    b[1] = json!(end - 2.0);
    b[3] = json!(src + 3.0);
    b[4] = Value::Null;
    let mut v1 = vec![Value::Array(a), Value::Array(b)];
    for r in &rows[1..] {
        let mut r = r.as_array().unwrap().clone();
        r[0] = json!(r[0].as_f64().unwrap() - 2.0);
        r[1] = json!(r[1].as_f64().unwrap() - 2.0);
        v1.push(Value::Array(r));
    }
    let r = s.execute("sequence.applyEditList", json!({"list": {"tracks": {"V1": v1}}, "snap": false})).unwrap();
    let at = |s: &Session, n: &str| s.active_sequence().unwrap().markers.iter().find(|m| m.name == n).unwrap().start.seconds();
    assert!((at(&s, "late point") - 2.0).abs() < 0.05, "the marker moved with its moment (4 s -> 2 s): {} {r}", at(&s, "late point"));
    assert!((at(&s, "cut point") - 1.0).abs() < 0.05, "a marker on cut material goes to the cut: {} {r}", at(&s, "cut point"));
    assert!(r["markersMoved"].as_u64().unwrap() >= 2, "{r}");
}

#[test]
fn a_slightly_off_quote_lands_on_its_longest_matching_run() {
    // The transcript has "I think oil's mispriced right now" but the agent wrote an extra "Yeah." in front (C5 shorts).
    let said = "i think oil's mispriced right now";
    let exact = |q: &str| said.contains(&q.to_lowercase()).then_some(0..q.split_whitespace().count());
    assert_eq!(super::near("Yeah. I think oil's mispriced right now", exact), Some(0..6));
    assert_eq!(super::near("I think oil's mispriced right today", exact), Some(0..5));
    assert_eq!(super::near("nothing like this at all here", exact), None);
    assert_eq!(super::near("too short", exact), None);
}

#[test]
fn an_approximate_end_quote_never_lands_on_a_phrase_minutes_later() {
    // Review H2: the "to" quote is a little off; its longest matching run ("and that is why it") is said 6 minutes later.
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let mut words = Vec::new();
    let mut say = |text: &str, at: f64| {
        for (k, w) in text.split_whitespace().enumerate() {
            words.push(json!({"word": w, "start": at + k as f64 * 0.4, "end": at + k as f64 * 0.4 + 0.3, "speaker": 0}));
        }
    };
    say("so the export ban hurt the refiners", 1.0);
    say("and that is how prices rose", 10.0);
    say("and that is why it collapsed", 400.0);
    s.execute("transcript.set", json!({"item": item, "transcript": {"words": words}})).unwrap();
    let keep = |from: &str, to: &str| super::keep_ranges(&s, &json!({"item": item, "keep": [{"from": from, "to": to}]}));
    assert!(keep("so the export ban hurt", "and that is why it failed yeah").is_err(), "no 6-minute cut from a fuzzy end");
    // near the start it still lands, and the result says the match was approximate
    let r = keep("so the export ban hurt", "and that is how prices went up").unwrap();
    assert!(r[0].2 < 15.0, "{r:?}");
    let r = s
        .execute("sequence.fromTranscript", json!({"item": item, "keep": [{"from": "so the export ban hurt", "to": "and that is how prices went up"}]}))
        .unwrap();
    assert_eq!(r["approximate"], json!(["and that is how prices went up"]), "{r}");
}

/// whisper.cpp `whisper-cli -ojf`: `transcription[]` with `offsets` in ms and word-piece `tokens`; timing marks skipped.
#[test]
fn reads_whisper_cpp_full_json() {
    let tok = |t: &str, a: f64, b: f64| json!({"text": t, "offsets": {"from": a, "to": b}, "p": 0.9});
    let v = json!({"result": {"language": "en"}, "transcription": [
        {"offsets": {"from": 0, "to": 0}, "text": "", "tokens": [tok("[_BEG_]", 0.0, 0.0)]},
        {"offsets": {"from": 0, "to": 900}, "text": " Hello wor ld", "tokens": [tok(" Hello", 0.0, 400.0), tok(" wor", 450.0, 700.0), tok("ld", 700.0, 900.0), tok("[_TT_45]", 900.0, 900.0)]},
        {"offsets": {"from": 1000, "to": 2000}, "text": " no tokens here"}
    ]});
    let t = parse_json(&v).unwrap();
    assert_eq!(t.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Hello", "world", "no", "tokens", "here"]);
    assert!((t.words[1].start.seconds() - 0.45).abs() < 1e-6 && (t.words[1].end.seconds() - 0.9).abs() < 1e-6, "ms -> seconds, pieces joined");
    assert_eq!(t.source, "whisper.cpp");
}
