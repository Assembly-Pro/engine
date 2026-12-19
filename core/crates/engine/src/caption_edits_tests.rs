//! One-call caption edits (emphasise, position, preset) on plain tracks and on a timeline of nested shorts,
//! and captions following cuts.
use serde_json::{Value, json};

use crate::Session;
use assembly_project::{CaptionTrack, ItemId, Project};

const T: f64 = 254016000000.0;

/// The fixture's first footage item with a two-speaker transcript from 0.5 to 8 s (as the shorts tests).
fn session() -> (Session, u64) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let text = [
        ("welcome", 0),
        ("to", 0),
        ("the", 0),
        ("show.", 0),
        ("thanks", 1),
        ("for", 1),
        ("having", 1),
        ("me.", 1),
        ("so", 0),
        ("tell", 0),
        ("us", 0),
        ("about", 0),
        ("the", 0),
        ("big", 0),
        ("idea.", 0),
        ("it", 1),
        ("started", 1),
        ("small.", 1),
    ];
    let words: Vec<Value> = text
        .iter()
        .enumerate()
        .map(|(i, (t, sp))| {
            let a = 0.5 + i as f64 * 0.4 + if i >= 8 { 0.6 } else { 0.0 };
            json!({"text": t, "start": (a * T) as i64, "end": ((a + 0.3) * T) as i64, "speaker": sp})
        })
        .collect();
    let tr = json!({"language": "en", "speakers": [{"name": "Host"}, {"name": "Guest"}], "words": words});
    s.execute("transcript.set", json!({"item": item, "transcript": tr})).unwrap();
    (s, item)
}

fn track(s: &Session, seq: u64, name: Option<&str>) -> CaptionTrack {
    let q = s.project.sequence(ItemId(seq)).unwrap();
    match name {
        Some(n) => q.caption_tracks.iter().find(|t| t.name == n).unwrap().clone(),
        None => q.caption_tracks[0].clone(),
    }
}

fn keys(t: &CaptionTrack) -> Vec<String> {
    t.captions.iter().flat_map(|c| c.words.iter()).filter(|w| w.key).map(|w| w.text.to_lowercase()).collect()
}

/// Run a command, then undo (exactly as before) and redo (exactly as after).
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

/// A short of the whole transcript with plain captions (no key words), opened.
fn short(s: &mut Session, item: u64, preset: &str) -> u64 {
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 0.4, "end": 8.0, "captions": preset, "sentenceStart": false})).unwrap();
    r["sequence"].as_u64().unwrap()
}

#[test]
fn emphasise_by_phrase_and_by_word_index_in_one_call_each() {
    let (mut s, item) = session();
    let seq = short(&mut s, item, "karaoke");
    let r = round_trip(&mut s, "captions.emphasize", json!({"phrase": "big idea", "only": true}));
    let t = track(&s, seq, None);
    assert_eq!(keys(&t), ["big", "idea."], "{r}");
    // the look had no key-word style: the look's own accent colour is used, never a new one
    assert_eq!(t.style.key.color, t.style.highlight, "{r}");
    // by transcript word index (transcript.read): word 4 "thanks", range [15, 17] "it started small."
    let r = s.execute("captions.emphasize", json!({"words": [4, [15, 17]]})).unwrap();
    assert_eq!(keys(&track(&s, seq, None)), ["thanks", "big", "idea.", "it", "started", "small."], "{r}");
    assert_eq!(r["keys"].as_u64(), Some(6), "{r}");
    // off: those words only
    s.execute("captions.emphasize", json!({"phrase": ["big", "it"], "off": true})).unwrap();
    assert_eq!(keys(&track(&s, seq, None)), ["thanks", "idea.", "started", "small."]);
    // a caller's look
    s.execute("captions.emphasize", json!({"phrase": "show", "look": {"color": "#ff3b30", "scale": 1.2}})).unwrap();
    let t = track(&s, seq, None);
    assert_eq!((t.style.key.color, t.style.key.scale), (Some([255, 59, 48, 255]), Some(1.2)));
    // errors name the problem
    let e = s.execute("captions.emphasize", json!({"phrase": "not said here"})).unwrap_err().to_string();
    assert!(e.contains("not in the captions"), "{e}");
    let e = s.execute("captions.emphasize", json!({"words": [99]})).unwrap_err().to_string();
    assert!(e.contains("past the transcript"), "{e}");
    assert!(s.execute("captions.emphasize", json!({})).is_err());
}

#[test]
fn position_puts_the_block_at_a_named_spot_inside_the_safe_zone() {
    let (mut s, item) = session();
    let seq = short(&mut s, item, "karaoke");
    let r = round_trip(&mut s, "captions.position", json!({"at": "bottom", "platform": "tiktok"}));
    let t = track(&s, seq, None);
    let y = t.style.y.unwrap();
    // TikTok keeps the bottom 35 % clear: "bottom" is just above it
    assert!((0.5..0.65).contains(&y), "{r}");
    assert_eq!(t.style.platform.map(|p| p.id()), Some("tiktok"));
    assert_eq!(r["outside"].as_u64(), Some(0), "{r}");
    let top = s.execute("captions.position", json!({"at": "top"})).unwrap();
    assert!(top["y"].as_f64().unwrap() > 0.15 && top["y"].as_f64().unwrap() < 0.3, "the track's platform stays: {top}");
    // a number past the safe zone is pulled inside it
    let r = s.execute("captions.position", json!({"at": 0.95})).unwrap();
    assert!(r["clamped"].as_bool() == Some(true) && r["y"].as_f64().unwrap() < 0.65, "{r}");
    assert!(s.execute("captions.position", json!({"at": "sideways"})).is_err());
}

#[test]
fn edits_on_a_review_timeline_go_to_the_nested_shorts_and_the_copy_follows() {
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}, {"from": 3.8, "to": 8.0}], "layout": {"reviewTimeline": {"gap": 1}}}))
        .unwrap();
    let review = r["review"]["sequence"].as_u64().unwrap();
    let shorts: Vec<u64> = r["shorts"].as_array().unwrap().iter().map(|x| x["sequence"].as_u64().unwrap()).collect();
    let copy = super::NEST_CAPTIONS;
    // the review timeline's copy of the shorts' captions (shorts.make makes it; made here so this test stands alone)
    if !s.project.sequence(ItemId(review)).unwrap().caption_tracks.iter().any(|t| t.name == copy) {
        assert!(super::make_nest_copy(std::sync::Arc::make_mut(&mut s.project), ItemId(review)) > 0);
    }
    s.execute("sequence.open", json!({"item": review})).unwrap();
    let undo = s.history.undo.len();
    // emphasise a phrase of the second short, addressed on the review's copy
    let r = s.execute("captions.emphasize", json!({"track": "C1", "phrase": "big idea"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo: {r}");
    assert_eq!(r["shorts"].as_u64(), Some(2), "{r}");
    let has = |k: Vec<String>| k.contains(&"big".to_string()) && k.contains(&"idea.".to_string());
    assert!(has(keys(&track(&s, shorts[1], None))), "the short itself: {r} {:?}", keys(&track(&s, shorts[1], None)));
    assert!(has(keys(&track(&s, review, Some(copy)))), "and the copy");
    // a preset on the copy: every short gets it, the copy is made again in that look
    let r = s.execute("captions.applyPreset", json!({"track": "C1", "preset": "karaoke"})).unwrap();
    for sh in &shorts {
        assert!(track(&s, *sh, None).style.preset.starts_with("karaoke"), "{r}");
    }
    assert_eq!(track(&s, review, Some(copy)).style, track(&s, shorts[0], None).style);
    assert_eq!(s.active_sequence().unwrap().caption_tracks.iter().filter(|t| t.name == copy).count(), 1);
    // position too
    s.execute("captions.position", json!({"at": "upper"})).unwrap();
    let y = track(&s, shorts[1], None).style.y;
    assert!(y.is_some() && track(&s, review, Some(copy)).style.y == y);
    // an edit on a short's own track updates the review's copy
    s.execute("sequence.open", json!({"item": shorts[0]})).unwrap();
    s.execute("captions.emphasize", json!({"phrase": "welcome"})).unwrap();
    assert!(keys(&track(&s, review, Some(copy))).contains(&"welcome".to_string()));
}

#[test]
fn a_preset_that_styles_key_words_picks_them_when_the_track_has_none() {
    let (mut s, item) = session();
    let seq = short(&mut s, item, "karaoke");
    assert!(keys(&track(&s, seq, None)).is_empty());
    let r = s.execute("captions.applyPreset", json!({"preset": "vertical"})).unwrap();
    assert!(r["keys"].as_u64().unwrap() > 0 && !keys(&track(&s, seq, None)).is_empty(), "{r}");
}

/// Every caption word sits on a sequence transcript word with its text (the captions follow the cut).
fn captions_on_their_words(s: &Session) {
    let words = crate::transcript::sequence_words(s);
    let q = s.active_sequence().unwrap();
    for c in q.caption_tracks.iter().flat_map(|t| t.captions.iter()) {
        for w in &c.words {
            let (a, b) = (c.start + w.start, c.start + w.end);
            let mid = assembly_time::Tick(a.0 + (b.0 - a.0) / 2);
            assert!(
                words.iter().any(|x| x.text == w.text && mid >= x.start && mid <= x.end),
                "caption word {:?} at {:.2}s has no word under it",
                w.text,
                mid.seconds()
            );
        }
    }
}

#[test]
fn captions_follow_ripple_deletes_cut_lists_and_edit_lists() {
    let (mut s, item) = session();
    short(&mut s, item, "vertical");
    captions_on_their_words(&s);
    let before = s.active_sequence().unwrap().caption_tracks[0].captions.iter().flat_map(|c| c.words.iter()).count();
    // ripple delete (snaps by default) of "so tell us" (3.9-5.0 s on the short), cut in the gaps between words
    s.execute("sequence.rippleDelete", json!({"from": 3.85, "to": 5.05})).unwrap();
    captions_on_their_words(&s);
    let after = s.active_sequence().unwrap().caption_tracks[0].captions.iter().flat_map(|c| c.words.iter()).count();
    assert!(after < before, "{after} vs {before}");
    // a cut list by word index
    s.execute("sequence.cutList", json!({"remove": [{"from": 0, "to": 1}]})).unwrap();
    captions_on_their_words(&s);
    // the edit list written back with its last clip trimmed
    let mut l = s.execute("sequence.editList", json!({})).unwrap();
    let v1 = l["tracks"]["V1"].as_array_mut().unwrap();
    let last = v1.last_mut().unwrap().as_array_mut().unwrap();
    last[1] = json!(last[1].as_f64().unwrap() - 0.8);
    let r = s.execute("sequence.applyEditList", json!({"list": l})).unwrap();
    captions_on_their_words(&s);
    let end = s.active_sequence().unwrap().duration();
    assert!(s.active_sequence().unwrap().caption_tracks[0].captions.iter().all(|c| c.start + c.duration <= end), "{r}");
}

#[test]
fn shorts_take_a_preset_a_highlight_and_any_look_field_in_the_same_call() {
    let (mut s, item) = session();
    let r = s
        .execute("sequence.makeShort", json!({"item": item, "start": 0.4, "end": 8.0, "captions": "karaoke", "style": {"size": 70, "active": {"color": "#00ff00", "scale": 1.1}, "y": 0.3}}))
        .unwrap();
    let t = track(&s, r["sequence"].as_u64().unwrap(), None);
    assert_eq!((t.style.size, t.style.active.color, t.style.active.scale, t.style.y), (70.0, Some([0, 255, 0, 255]), Some(1.1), Some(0.3)), "{r}");
    assert!(
        s.execute("sequence.makeShort", json!({"item": item, "start": 0.4, "end": 8.0, "style": {"nope": 1}})).is_err(),
        "an unknown look field is an error"
    );
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}], "captions": "karaoke", "highlight": "#ff0000"})).unwrap();
    let t = track(&s, r["shorts"][0]["sequence"].as_u64().unwrap(), None);
    assert!(t.style.preset.starts_with("karaoke") && t.style.highlight == Some([255, 0, 0, 255]), "{r}");
}

/// A caption line on a review timeline (bench 12-10 f2 "bigger captions on all three"): `captions` makes each short's
/// captions (no second track on the review), `captions.setStyle` styles each short, and the
/// review's copy shows every caption where (and as big as) its short shows it.
#[test]
fn caption_lines_on_a_review_timeline_go_to_each_short_and_the_copy_keeps_each_place() {
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}, {"from": 3.8, "to": 8.0}], "layout": {"reviewTimeline": {"gap": 1}}}))
        .unwrap();
    let review = r["review"]["sequence"].as_u64().unwrap();
    let shorts: Vec<u64> = r["shorts"].as_array().unwrap().iter().map(|x| x["sequence"].as_u64().unwrap()).collect();
    let copy = super::NEST_CAPTIONS;
    if !s.project.sequence(ItemId(review)).unwrap().caption_tracks.iter().any(|t| t.name == copy) {
        assert!(super::make_nest_copy(std::sync::Arc::make_mut(&mut s.project), ItemId(review)) > 0);
    }
    // each caption of the copy sits where its short shows it, as big
    let same_place = |s: &Session| {
        let c = track(s, review, Some(copy));
        for sh in &shorts {
            let t = track(s, *sh, None);
            let nest = s.project.sequence(ItemId(review)).unwrap().video_tracks[0].items.iter().find(|n| n.item.0 == *sh).unwrap().clone();
            for a in &t.captions {
                let at = nest.start + a.start - nest.source_in;
                let b = c.captions.iter().find(|b| b.text == a.text && b.start == at).unwrap_or_else(|| panic!("{} on the copy", a.text));
                assert_eq!(
                    (a.style.y.or(t.style.y), a.style.size.unwrap_or(t.style.size)),
                    (b.style.y.or(c.style.y), b.style.size.unwrap_or(c.style.size)),
                    "{}",
                    a.text
                );
            }
        }
    };
    s.execute("sequence.open", json!({"item": shorts[1]})).unwrap();
    s.execute("captions.position", json!({"at": "top"})).unwrap();
    s.execute("captions.setStyle", json!({"track": "C1", "size": 70})).unwrap();
    same_place(&s);
    s.execute("sequence.open", json!({"item": review})).unwrap();
    let undo = s.history.undo.len();
    // (placed as asked: no face finder here, it is shared with caption_place_tests, which fake it)
    let r = s.execute("captions", json!({"style": {"size": 77}, "position": null})).unwrap();
    assert_eq!(r["shorts"].as_array().map(Vec::len), Some(2), "{r}");
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo: {r}");
    for sh in &shorts {
        assert_eq!(track(&s, *sh, None).style.size, 77.0, "{r}");
    }
    let q = s.project.sequence(ItemId(review)).unwrap();
    assert_eq!(q.caption_tracks.len(), 1, "no second caption track on the review: {r}");
    assert_eq!(s.state.active_sequence, Some(ItemId(review)));
    same_place(&s);
    // a track style on the copy: each short's track (it was the copy's alone, lost on the next short edit)
    s.execute("captions.setStyle", json!({"track": "C1", "size": 81})).unwrap();
    for sh in &shorts {
        assert_eq!(track(&s, *sh, None).style.size, 81.0);
    }
    same_place(&s);
}

#[test]
fn a_size_or_height_set_by_hand_says_where_the_captions_sit_and_lands_on_each_short() {
    // check bench 12-13: `style.set size="+30%" position="up"` replied only `more: ["captions"]`, so the agent probed
    let (mut s, item) = session();
    s.caption_lines = true;
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}, {"from": 3.8, "to": 8.0}], "layout": {"reviewTimeline": {"gap": 1}}}))
        .unwrap();
    let review = r["review"]["sequence"].as_u64().unwrap();
    let shorts: Vec<u64> = r["shorts"].as_array().unwrap().iter().map(|x| x["sequence"].as_u64().unwrap()).collect();
    let copy = super::NEST_CAPTIONS;
    if !s.project.sequence(ItemId(review)).unwrap().caption_tracks.iter().any(|t| t.name == copy) {
        assert!(super::make_nest_copy(std::sync::Arc::make_mut(&mut s.project), ItemId(review)) > 0);
    }
    let sizes: Vec<f32> = shorts.iter().map(|sh| track(&s, *sh, None).style.size).collect();
    // style.set on the review timeline goes to each short, once (bench 12-14: only the copy moved, so two of three
    // shorts kept their old height), and says where each sits, one line per short
    s.execute("sequence.open", json!({"item": review})).unwrap();
    let r = s.execute("style.set", json!({"target": "captions", "size": "+30%", "position": "up"})).unwrap();
    let rep: Vec<&str> = r["report"].as_array().unwrap().iter().filter_map(|l| l.as_str()).collect();
    assert_eq!(rep.len(), 2, "{r}");
    assert!(rep[1].contains("px at") && rep[1].contains("pages on a face") && rep[1].contains("outside the safe zone"), "{r}");
    for (sh, size) in shorts.iter().zip(&sizes) {
        assert!((track(&s, *sh, None).style.size - size * 1.3).abs() < 0.01, "each short once");
    }
    let copy_y = track(&s, review, Some(copy)).style.y;
    assert_eq!(copy_y, track(&s, shorts[0], None).style.y, "the copy follows");
    // captions.setStyle there goes to each short (the copy follows): one line per short
    let r = s.execute("captions.setStyle", json!({"size": 70})).unwrap();
    assert_eq!(r["report"].as_array().unwrap().len(), 2, "{r}");
    assert!(r["report"][1].as_str().unwrap().contains(": 70 px at"), "{r}");
    assert_eq!(track(&s, review, Some(copy)).style.size, 70.0, "the copy follows");
    // on a short: one line; captions.setStyle says it too
    s.execute("sequence.open", json!({"item": shorts[0]})).unwrap();
    let r = s.execute("style.set", json!({"target": "captions", "size": 60})).unwrap();
    assert!(r["report"][0].as_str().unwrap().starts_with("60 px at"), "{r}");
    let r = s.execute("captions.setStyle", json!({"y": 0.5})).unwrap();
    assert!(r["report"][0].as_str().unwrap().contains("px at"), "{r}");
    assert!(s.execute("captions.setStyle", json!({"color": "#ffff00"})).unwrap().is_null(), "a colour alone: no line");
    // a relative size on setStyle is not dropped silently: the command that takes it
    let e = s.execute("captions.setStyle", json!({"size": "+30%"})).unwrap_err().to_string();
    assert!(e.contains("style.set target=captions size=\"+30%\""), "{e}");
    // the editor (no caption_lines): no line, no face pass
    s.caption_lines = false;
    assert!(s.execute("style.set", json!({"target": "captions", "size": 50})).unwrap().get("report").is_none());
}
