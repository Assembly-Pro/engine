//! Edits that must not leave work behind: frame-exact placement, ripple and speed changes without
//! 1-frame slivers or overlaps, captions that follow the cut and keep their hand corrections,
//! several shorts on one timeline.

use assembly_project::TrackItem;
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::Session;

const TPS: f64 = 254016000000.0;

/// A new empty 9:16 30 fps sequence in the demo project, and its 60 s footage item.
fn fresh() -> (Session, u64) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    s.execute("file.newSequence", json!({"name": "T", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    (s, item)
}

fn v(s: &Session, i: usize) -> Vec<TrackItem> {
    s.active_sequence().unwrap().video_tracks[i].items.clone()
}

fn place(s: &mut Session, item: u64, at: f64, src: f64, dur: f64) -> Value {
    s.execute("timeline.place", json!({"item": item, "track": "V1", "audioTrack": "A1", "seconds": at, "sourceInSeconds": src, "durationSeconds": dur}))
        .unwrap()
}

fn words(s: &mut Session, item: u64, list: &[(&str, f64, f64)]) {
    let w: Vec<Value> = list.iter().map(|(t, a, b)| json!({"text": t, "start": (a * TPS) as i64, "end": (b * TPS) as i64})).collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"language": "en", "words": w}})).unwrap();
}

#[test]
fn clips_placed_end_to_end_at_off_frame_seconds_stay_end_to_end() {
    let (mut s, item) = fresh();
    // 1.05 s and 4.85 s are half frames at 30 fps: start and end snap on their own
    place(&mut s, item, 1.05, 0.0, 4.85);
    place(&mut s, item, 5.9, 10.0, 1.0);
    let c = v(&s, 0);
    assert_eq!(c[0].end(), c[1].start, "no sub-frame gap between the clips");
}

#[test]
fn ripple_delete_next_to_a_cut_leaves_no_one_frame_sliver() {
    let (mut s, item) = fresh();
    place(&mut s, item, 0.0, 0.0, 3.0);
    place(&mut s, item, 3.0, 10.0, 3.0);
    // ends one frame before the cut at 3.0 s
    s.execute("sequence.rippleDelete", json!({"from": 2.0, "to": 2.9667})).unwrap();
    let c = v(&s, 0);
    assert_eq!(c.len(), 2, "{c:?}");
    assert_eq!(c[0].end(), c[1].start);
    assert!((c[0].end().seconds() - 2.0).abs() < 0.02, "the sliver went with the range");
    // a range that snaps to nothing, asked from outside, is a loud miss with the fix (revision round 2)
    let e = s.execute("sequence.rippleDelete", json!({"from": 1.0, "to": 1.005})).unwrap_err().to_string();
    assert!(e.contains("nothing removed") && e.contains("at least 2 frames"), "{e}");
}

#[test]
fn speed_up_with_ripple_trims_a_title_running_over_the_cut() {
    let (mut s, item) = fresh();
    let a = place(&mut s, item, 0.0, 0.0, 3.0)["clips"][0].clone();
    place(&mut s, item, 3.0, 10.0, 3.0);
    for (at, src, d) in [(2.5, 20.0, 1.5), (4.0, 30.0, 1.0)] {
        s.execute("timeline.place", json!({"item": item, "track": "V2", "audio": false, "seconds": at, "sourceInSeconds": src, "durationSeconds": d})).unwrap();
    }
    s.execute("clip.speedDuration", json!({"clips": [a], "speed": 200, "ripple": true})).unwrap();
    let (v1, v2) = (v(&s, 0), v(&s, 1));
    assert!((v1[0].end().seconds() - 1.5).abs() < 0.02);
    assert!(v2.windows(2).all(|w| w[0].end() <= w[1].start), "no overlap on V2: {v2:?}");
}

#[test]
fn regenerated_captions_keep_their_look_and_hand_corrections() {
    let (mut s, item) = fresh();
    place(&mut s, item, 0.0, 0.0, 10.0);
    words(&mut s, item, &[("the", 1.0, 1.2), ("bear", 1.2, 1.5), ("necessities", 1.5, 2.0), ("are", 2.0, 2.2), ("new", 2.2, 2.6)]);
    s.execute("transcript.createCaptions", json!({})).unwrap();
    s.execute("captions.setStyle", json!({"track": "C1", "size": 80})).unwrap();
    let id = s.active_sequence().unwrap().caption_tracks[0].captions[0].id.0;
    // the words sit on two lines: a space in `find` matches the line break
    s.execute("captions.setText", json!({"caption": id, "text": "the bear\nnecessities are new"})).unwrap();
    let r = s.execute("captions.replace", json!({"find": "bear necessities", "with": "bare necessities"})).unwrap();
    assert_eq!(r["replaced"], 1);
    let r = s.execute("transcript.createCaptions", json!({})).unwrap();
    assert_eq!(r["replaced"], true);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.caption_tracks.len(), 1, "made again in place");
    let t = &q.caption_tracks[0];
    assert_eq!(t.style.size, 80.0, "the look stays");
    let text: Vec<&str> = t.captions.iter().map(|c| c.text.as_str()).collect();
    assert!(text.join(" ").contains("bare necessities"), "{text:?}");
}

#[test]
fn set_text_corrections_survive_new_captions() {
    let (mut s, item) = fresh();
    place(&mut s, item, 0.0, 0.0, 10.0);
    words(&mut s, item, &[("add", 1.0, 1.3), ("the", 1.3, 1.5), ("flower", 1.5, 2.0), ("now", 2.0, 2.4)]);
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let c = s.active_sequence().unwrap().caption_tracks[0].captions[0].clone();
    s.execute("captions.setText", json!({"caption": c.id.0, "text": c.text.replace("flower", "flour")})).unwrap();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    // V5 phrase breaks may regroup the words ("add\nthe flour" | "now"); the correction is what must survive
    assert!(t.captions.iter().any(|c| c.text.contains("flour")) && !t.captions.iter().any(|c| c.text.contains("flower")));
}

#[test]
fn captions_follow_their_words_through_apply_edit_list() {
    let (mut s, item) = fresh();
    let a = place(&mut s, item, 0.0, 0.0, 3.0)["clips"][0].as_u64().unwrap();
    let b = place(&mut s, item, 3.0, 10.0, 3.0)["clips"][0].as_u64().unwrap();
    words(&mut s, item, &[("alpha", 1.0, 1.5), ("bravo", 11.0, 11.5)]);
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let at = |s: &Session, w: &str| s.active_sequence().unwrap().caption_tracks[0].captions.iter().find(|c| c.text.contains(w)).map(|c| c.start.seconds());
    assert!((at(&s, "bravo").unwrap() - 4.0).abs() < 0.05);
    // swap the two shots
    s.execute("sequence.applyEditList", json!({"list": {"tracks": {"V1": [[0, 3, item, 10, b, "A1"], [3, 6, item, 0, a, "A1"]]}}})).unwrap();
    assert!((at(&s, "bravo").unwrap() - 1.0).abs() < 0.05, "bravo moved with its shot");
    assert!((at(&s, "alpha").unwrap() - 4.0).abs() < 0.05, "alpha moved with its shot");
    // drop the alpha shot: its caption goes
    s.execute("sequence.applyEditList", json!({"list": {"tracks": {"V1": [[0, 3, item, 10, b, "A1"]]}}})).unwrap();
    assert_eq!(at(&s, "alpha"), None);
    assert!(at(&s, "bravo").is_some());
}

#[test]
fn several_shorts_lay_out_on_one_timeline() {
    let (mut s, item) = fresh();
    words(&mut s, item, &[("one", 1.0, 1.5), ("two", 21.0, 21.5)]);
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 0.5, "end": 3.0, "focus": [960, 540]})).unwrap();
    let seq = r["sequence"].as_u64().unwrap();
    let r2 = s.execute("sequence.makeShort", json!({"item": item, "start": 20.5, "end": 23.0, "into": seq, "at": 10.0})).unwrap();
    assert_eq!(r2["sequence"].as_u64(), Some(seq));
    let c = v(&s, 0);
    assert_eq!(c.len(), 2);
    assert_eq!(c[1].start, s.sequence_rate().snap_nearest(Tick::from_seconds_f64(10.0)));
    let caps = &s.active_sequence().unwrap().caption_tracks[0].captions;
    assert!(caps.iter().any(|c| c.text.contains("one")) && caps.iter().any(|c| c.text.contains("two")), "both shorts captioned");
}

#[test]
fn stills_past_the_end_are_skipped_not_fatal() {
    let (mut s, item) = fresh();
    place(&mut s, item, 0.0, 0.0, 3.0);
    let r = s.execute("file.exportStills", json!({"times": [1.0, 46.0], "inline": true, "size": 64})).unwrap();
    assert!(r["skipped"].as_str().is_some_and(|w| w.contains("46.00")), "{r}");
    assert!(s.execute("file.exportStills", json!({"times": [46.0], "inline": true})).is_err());
}

#[test]
fn a_correction_matches_words_split_over_two_captions() {
    use assembly_project::ClipId;
    let caps = vec![(ClipId(1), "checking out\nthe bear".to_string()), (ClipId(2), "necessities, today".to_string()), (ClipId(3), "bear".to_string())];
    let r = crate::captions::replace_across(&caps, "bear necessities", "bare necessities");
    assert_eq!(r, vec![(ClipId(1), "checking out\nthe bare".to_string())], "{r:?}");
    let r = crate::captions::replace_across(&caps, "the bear necessities", "bare essentials");
    assert_eq!(r, vec![(ClipId(1), "checking out\nbare essentials".to_string()), (ClipId(2), ", today".to_string())]);
}
