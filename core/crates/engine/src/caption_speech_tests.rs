//! Speaker colours and censoring through the commands (spec 097 items 20, 21).

use serde_json::{Value, json};

use crate::Session;
use assembly_edit::caption_speech::SPEAKER_PALETTE;
use assembly_project::{Caption, Project, Transcript, Word};
use assembly_time::Tick;

/// A session whose first A1 clip has a transcript of `(text, start s, end s, speaker)` words.
fn with_words(words: &[(&str, f64, f64, u32)]) -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let sec = |x: f64| a.source_in + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), source: "fixed".into(), ..Default::default() };
    for (text, x, y, sp) in words {
        let mut w = Word::new(*text, sec(*x), sec(*y));
        w.speaker = Some(*sp);
        t.words.push(w);
    }
    s.execute("transcript.set", json!({"item": a.item.0, "transcript": t})).unwrap();
    s
}

/// Three speakers, no pauses between them: pages still break at every speaker change.
fn three_speakers() -> Session {
    with_words(&[
        ("Hi", 0.2, 0.4, 0),
        ("there", 0.4, 0.7, 0),
        ("hey", 0.7, 0.9, 1),
        ("you", 0.9, 1.1, 1),
        ("hello", 1.1, 1.4, 2),
        ("all", 1.4, 1.6, 2),
        ("bye", 1.6, 1.9, 0),
    ])
}

fn captions(s: &Session) -> Vec<Caption> {
    s.active_sequence().unwrap().caption_tracks[0].captions.clone()
}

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
fn pages_never_merge_two_speakers() {
    let mut s = three_speakers();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let c = captions(&s);
    let got: Vec<(&str, Option<&str>)> = c.iter().map(|c| (c.text.as_str(), c.speaker.as_deref())).collect();
    assert_eq!(got, [("Hi there", Some("Speaker 1")), ("hey you", Some("Speaker 2")), ("hello all", Some("Speaker 3")), ("bye", Some("Speaker 1"))]);
}

#[test]
fn two_speakers_get_colours_in_one_undo_step_and_off_removes_only_ours() {
    let mut s = with_words(&[("Hello", 0.2, 0.5, 0), ("world.", 0.6, 1.0, 0), ("Second", 2.6, 3.0, 1), ("speaker.", 3.0, 3.5, 1)]);
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let plain = (*s.project).clone();
    let r = round_trip(&mut s, "captions.colorSpeakers", json!({}));
    assert_eq!(r, json!({"captions": 1, "speakers": 1}));
    let c = captions(&s);
    assert_eq!((c[0].style.color, c[1].style.color), (None, Some(SPEAKER_PALETTE[0])), "first speaker keeps the track colour");
    // a colour the user sets is theirs: `off` leaves it
    let first = c[0].id.0;
    s.execute("captions.setCaptionStyle", json!({"caption": first, "color": "#ff0000"})).unwrap();
    let r = round_trip(&mut s, "captions.colorSpeakers", json!({"off": true}));
    assert_eq!(r, json!({"captions": 1}));
    let c = captions(&s);
    assert_eq!((c[0].style.color, c[1].style.color), (Some([255, 0, 0, 255]), None));
    // without the user's colour, off gives back exactly the uncoloured track
    s.execute("captions.setCaptionStyle", json!({"caption": first, "color": null})).unwrap();
    assert!(*s.project == plain);
    // nothing to do: no undo step
    let undo = s.history.undo.len();
    assert_eq!(s.execute("captions.colorSpeakers", json!({"off": true})).unwrap(), json!({"captions": 0}));
    assert_eq!(s.history.undo.len(), undo);
}

#[test]
fn three_speakers_with_a_palette_and_at_create_time() {
    let mut s = three_speakers();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let r = s.execute("captions.colorSpeakers", json!({"track": "C1", "palette": ["#ffffff", "#00ff00", "#0000ff"]})).unwrap();
    assert_eq!(r, json!({"captions": 4, "speakers": 3}));
    let cols: Vec<_> = captions(&s).iter().map(|c| c.style.color).collect();
    assert_eq!(cols, [Some([255, 255, 255, 255]), Some([0, 255, 0, 255]), Some([0, 0, 255, 255]), Some([255, 255, 255, 255])]);
    // the option on createCaptions: same colours as the command, one undo step for both
    let undo = s.history.undo.len();
    let r = s.execute("transcript.createCaptions", json!({"speakerColors": true})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(r["captions"], 4);
    let cols: Vec<_> = captions(&s).iter().map(|c| c.style.color).collect();
    assert_eq!(cols, [None, Some(SPEAKER_PALETTE[0]), Some(SPEAKER_PALETTE[1]), None]);
    // hostile params change nothing
    let snap = s.project.clone();
    for bad in [json!({"palette": ["nope"]}), json!({"palette": []}), json!({"palette": "#fff000"}), json!({"track": 999})] {
        assert!(s.execute("captions.colorSpeakers", bad.clone()).is_err(), "{bad}");
    }
    assert!(std::sync::Arc::ptr_eq(&snap, &s.project));
}

#[test]
fn censor_masks_caption_words_only_and_off_restores_exactly() {
    let mut s = with_words(&[
        ("What", 0.2, 0.4, 0),
        ("the", 0.4, 0.5, 0),
        ("fuck,", 0.5, 0.8, 0),
        ("Scunthorpe", 0.8, 1.4, 0),
        ("class.", 1.4, 1.8, 0),
        ("Shit!", 3.0, 3.4, 1),
        ("Hello", 3.4, 3.7, 1),
        ("darn", 3.7, 4.0, 1),
    ]);
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let plain = (*s.project).clone();
    let r = round_trip(&mut s, "captions.censor", json!({}));
    assert_eq!(r, json!({"captions": 2, "words": 2}));
    let t: Vec<String> = captions(&s).iter().map(|c| c.text.clone()).collect();
    assert_eq!(t, ["What the f***, Scunthorpe class.", "S***! Hello darn"]);
    let c = captions(&s);
    assert_eq!((c[0].words[2].text.as_str(), c[0].words[2].uncensored.as_deref()), ("f***,", Some("fuck,")));
    // the transcript keeps the spoken words
    let tr = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(tr["words"][2]["text"], "fuck,");
    // custom words extend the list; a new mode re-masks
    let r = round_trip(&mut s, "captions.censor", json!({"words": ["darn"], "mode": "stars"}));
    assert_eq!(r, json!({"captions": 2, "words": 3}));
    let t: Vec<String> = captions(&s).iter().map(|c| c.text.clone()).collect();
    assert_eq!(t, ["What the ****, Scunthorpe class.", "****! Hello ****"]);
    let r = round_trip(&mut s, "captions.censor", json!({"off": true}));
    assert_eq!(r, json!({"captions": 2, "words": 3}));
    assert!(*s.project == plain, "off puts every word back exactly");
    // nothing to change: no undo step; bad params fail without changes
    let undo = s.history.undo.len();
    assert_eq!(s.execute("captions.censor", json!({"off": true})).unwrap(), json!({"captions": 0, "words": 0}));
    assert_eq!(s.history.undo.len(), undo);
    let snap = s.project.clone();
    for bad in [json!({"mode": "beep"}), json!({"words": ["two words"]}), json!({"words": "darn"}), json!({"words": [1]}), json!({"track": "C9"})] {
        assert!(s.execute("captions.censor", bad.clone()).is_err(), "{bad}");
    }
    assert!(std::sync::Arc::ptr_eq(&snap, &s.project));
}

#[test]
fn typed_captions_are_censored_too() {
    let mut s = with_words(&[("ok", 0.2, 0.4, 0)]);
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let id = captions(&s)[0].id.0;
    s.execute("captions.setText", json!({"caption": id, "text": "Holy shit"})).unwrap();
    let r = s.execute("captions.censor", json!({"mode": "symbol"})).unwrap();
    assert_eq!(r, json!({"captions": 1, "words": 1}));
    assert_eq!(captions(&s)[0].text, "Holy $#!%");
}

/// Integration (captions build): censoring rebuilds the text from words, so it must line up with a
/// merged number ("$5,000" is one word) and leave the per-word timing animated presets draw from.
#[test]
fn censor_keeps_merged_numbers_and_animated_presets_drawing() {
    let mut s = with_words(&[
        ("I", 0.2, 0.3, 0),
        ("paid", 0.3, 0.6, 0),
        ("five", 0.6, 0.9, 0),
        ("thousand", 0.9, 1.3, 0),
        ("dollars", 1.3, 1.7, 0),
        ("for", 1.7, 1.9, 0),
        ("this", 1.9, 2.1, 0),
        ("shit.", 2.1, 2.5, 0),
    ]);
    s.execute("transcript.createCaptions", json!({"preset": "bold-business", "speakerColors": true})).unwrap();
    let before = captions(&s);
    let all: Vec<String> = before.iter().flat_map(|c| c.words.iter().map(|w| w.text.clone())).collect();
    assert!(all.iter().any(|w| w == "$5,000"), "number merged into one word: {all:?}");
    let r = s.execute("captions.censor", json!({})).unwrap();
    assert_eq!(r["words"], 1);
    let after = captions(&s);
    let track = &s.active_sequence().unwrap().caption_tracks[0];
    assert!(!track.style.animation.is_none(), "bold-business moves");
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(a.words.len(), b.words.len());
        assert_eq!(a.text, a.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "), "text rebuilt from words");
        for (wb, wa) in b.words.iter().zip(&a.words) {
            assert_eq!((wb.start, wb.end, wb.key), (wa.start, wa.end, wa.key), "timing and key flags kept");
        }
        // every word draws at its own entrance with the animated look
        for w in &a.words {
            let t = Tick(w.start.0 + Tick::from_seconds_f64(0.2).0);
            assert!(assembly_captions::burn::render_caption_at(a, &track.style, Some(t), 1080, 1920).is_some());
        }
    }
    let text: String = after.iter().map(|c| c.text.clone()).collect::<Vec<_>>().join(" ");
    assert!(text.contains("$5,000") && text.contains("s***."), "{text}");
}
