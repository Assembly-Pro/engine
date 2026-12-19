//! Narration-driven timing (`narration`): timings import, marker-relative placement, ripple delete.
use serde_json::{Value, json};

use crate::Session;
use crate::narration::parse_timings;
use assembly_project::{ClipId, MarkerKind};
use assembly_time::Tick;

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
    s
}

/// Three chapters, two sentences each, 2 s per sentence with 1 s pauses.
fn items() -> Value {
    let mut v = Vec::new();
    for i in 0..6 {
        let a = 1.0 + i as f64 * 3.0;
        v.push(json!({"start_s": a, "end_s": a + 2.0, "text": format!("Sentence {}.", i + 1), "chapter": format!("Part {}", i / 2 + 1)}));
    }
    json!(v)
}

fn secs(t: Tick) -> f64 {
    (t.seconds() * 1000.0).round() / 1000.0
}

/// (start, duration) seconds of a clip.
fn clip(s: &Session, id: u64) -> (f64, f64) {
    let (_, ti) = s.active_sequence().unwrap().find_item(ClipId(id)).unwrap();
    (secs(ti.start), secs(ti.duration))
}

fn marker(s: &Session, name: &str) -> Option<(f64, f64)> {
    s.active_sequence().unwrap().markers.iter().find(|m| m.name == name).map(|m| (secs(m.start), secs(m.duration)))
}

#[test]
fn parses_timings_json_srt_vtt_and_transcript_shapes() {
    let own = r#"{"chapters":[{"title":"One","start_s":3.0},{"title":"Two","start_s":10.0}],
        "sentences":[{"chapter":"One","start_s":3.0,"end_s":6.5,"text":"Hi."},{"chapter":"Two","start_s":10.0,"end_s":12.0,"text":"Bye."}]}"#;
    let t = parse_timings(own).unwrap();
    assert_eq!((t.cues.len(), t.chapters.len()), (2, 2));
    assert_eq!(t.chapters[1], ("Two".to_string(), 10.0));
    let srt = "1\n00:00:03,000 --> 00:00:06,808\nEvery morning\nit rains.\n\n2\n00:00:07,308 --> 00:00:11,590\nThen not.\n";
    let t = parse_timings(srt).unwrap();
    assert_eq!(t.cues.len(), 2);
    assert_eq!((t.cues[0].start, t.cues[0].end, t.cues[0].text.as_str()), (3.0, 6.808, "Every morning it rains."));
    let vtt = "WEBVTT\n\n00:01.000 --> 00:02.500 align:start\nHello\n\n00:03.000 --> 00:04.000\nWorld\n";
    let t = parse_timings(vtt).unwrap();
    assert_eq!((t.cues[0].start, t.cues[0].end, t.cues[1].text.as_str()), (1.0, 2.5, "World"));
    let whisper = r#"{"segments":[{"start":0.5,"end":1.5,"text":" one"},{"start":2,"end":3,"text":"two"}]}"#;
    assert_eq!(parse_timings(whisper).unwrap().cues[0].text, "one");
    let deepgram = r#"{"results":{"utterances":[{"start":1.0,"end":2.0,"transcript":"hey"}]}}"#;
    assert_eq!(parse_timings(deepgram).unwrap().cues[0].text, "hey");
    let array = r#"[{"start":"00:00:01.5","end":"00:00:02","text":"a"}]"#;
    assert_eq!(parse_timings(array).unwrap().cues[0].start, 1.5);
    assert!(parse_timings("nothing here").is_err());
    assert!(parse_timings(r#"{"foo":[]}"#).is_err());
}

#[test]
fn from_timings_makes_chapter_and_sentence_markers_in_one_undo_step() {
    let mut s = session();
    let undo = s.history.undo.len();
    let r = s.execute("markers.fromTimings", json!({"items": items()})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(r["sentences"], 6);
    let ch = r["chapters"].as_array().unwrap();
    assert_eq!(ch.len(), 3);
    assert_eq!(
        (ch[1]["ref"].as_str(), ch[1]["name"].as_str(), ch[1]["start_s"].as_f64(), ch[1]["sentences"].as_str()),
        (Some("c2"), Some("Part 2"), Some(7.0), Some("s3-s4"))
    );
    let q = s.active_sequence().unwrap();
    assert_eq!(q.markers.iter().filter(|m| m.kind == MarkerKind::Chapter).count(), 3);
    assert_eq!(marker(&s, "Part 1"), Some((1.0, 6.0)), "a chapter runs to the next one");
    assert_eq!(marker(&s, "Part 3"), Some((13.0, 5.0)), "the last chapter runs to the last sentence's end");
    assert_eq!(marker(&s, "s4"), Some((10.0, 2.0)));
    assert_eq!(s.active_sequence().unwrap().markers.iter().find(|m| m.name == "s4").unwrap().comment, "Sentence 4.");
    // offset + replace
    s.execute("markers.fromTimings", json!({"items": items(), "offset": 2.0, "replace": true, "sentences": false})).unwrap();
    assert_eq!(s.active_sequence().unwrap().markers.len(), 3);
    assert_eq!(marker(&s, "Part 1"), Some((3.0, 6.0)));
    assert!(s.execute("markers.fromTimings", json!({})).is_err());
}

#[test]
fn from_timings_reads_a_file() {
    let dir = std::env::temp_dir().join(format!("fc-narration-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("vo.srt");
    std::fs::write(&path, "1\n00:00:01,000 --> 00:00:02,000\nA\n\n2\n00:00:03,000 --> 00:00:05,000\nB\n").unwrap();
    let mut s = session();
    let r = s.execute("markers.fromTimings", json!({"path": path.to_str().unwrap()})).unwrap();
    assert_eq!((r["sentences"].as_u64(), r["chapters"].as_array().map(Vec::len)), (Some(2), Some(0)));
    assert_eq!(r["span_s"], json!([1.0, 5.0]));
    assert_eq!(marker(&s, "s2"), Some((3.0, 2.0)));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn graphics_and_clips_place_at_and_until_markers() {
    let mut s = session();
    s.execute("markers.fromTimings", json!({"items": items()})).unwrap();
    // a chapter card for the whole of chapter 2, half a second after it starts
    let g = s.execute("podcast.graphic.new", json!({"at": "marker:c2", "offset": 0.5, "until": "marker:c2:end", "name": "Card 2"})).unwrap();
    assert_eq!(clip(&s, g["clip"].as_u64().unwrap()), (7.5, 5.5));
    // by name, end + shift, plain seconds
    let g = s.execute("podcast.graphic.new", json!({"at": "marker:s5:end-0.5", "until": 17.0})).unwrap();
    assert_eq!(clip(&s, g["clip"].as_u64().unwrap()), (14.5, 2.5));
    let g = s.execute("podcast.graphic.new", json!({"at": "marker:part 3", "duration": 1})).unwrap();
    assert_eq!(clip(&s, g["clip"].as_u64().unwrap()).0, 13.0, "case-insensitive name");
    // a new graphic from a spec takes its length from `until`
    let spec = json!({"format":"appa-comp-spec-1","root":"Main","comps":{"Main":{"size":[320,180],"fps":30,"duration":2,"layers":[{"name":"T","text":{"text":"Hi"}}]}}});
    let g = s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "at": "marker:s2", "until": "marker:s3"})).unwrap();
    assert_eq!(clip(&s, g["clip"].as_u64().unwrap()), (4.0, 3.0));
    // timeline.place with an existing item, and inside placeMany
    let item = s.project.podcast_graphics.keys().next().copied().unwrap();
    let r = s.execute("timeline.place", json!({"item": item.0, "track": "V2", "at": "marker:s6", "until": "marker:s6:end"})).unwrap();
    assert_eq!(clip(&s, r["clips"][0].as_u64().unwrap()), (16.0, 2.0));
    let r = s
        .execute("timeline.placeMany", json!({"clips": [{"item": item.0, "track": "V2", "at": "marker:s1", "until": "marker:s1:end"}, {"item": item.0, "track": "V2", "at": "marker:c2", "until": "marker:s3:end"}]}))
        .unwrap();
    assert_eq!(clip(&s, r["clips"][1][0].as_u64().unwrap()), (7.0, 2.0));
    // errors name the problem
    let e = s.execute("podcast.graphic.new", json!({"at": "marker:c9"})).unwrap_err().to_string();
    assert!(e.contains("c9"), "{e}");
    let e = s.execute("podcast.graphic.new", json!({"at": "marker:s"})).unwrap_err().to_string();
    assert!(e.contains("matches"), "{e}");
    assert!(s.execute("podcast.graphic.new", json!({"at": "marker:s3", "until": "marker:s2"})).is_err());
    assert!(s.execute("podcast.graphic.new", json!({"at": "c2"})).is_err(), "a string needs the marker: prefix");
}

#[test]
fn ripple_delete_moves_everything_after_up_in_one_undo_step() {
    let mut s = session();
    s.execute("markers.fromTimings", json!({"items": items()})).unwrap();
    let cards: Vec<u64> = (1..=3)
        .map(|c| {
            s.execute("podcast.graphic.new", json!({"at": format!("marker:c{c}"), "until": format!("marker:c{c}:end")})).unwrap()["clip"].as_u64().unwrap()
        })
        .collect();
    let late = s.execute("podcast.graphic.new", json!({"at": "marker:s6", "duration": 1})).unwrap()["clip"].as_u64().unwrap();
    let undo = s.history.undo.len();
    // drop sentence 3 and the pause after it: chapter 2 gets 3 s shorter
    let r = s.execute("sequence.rippleDelete", json!({"from": "marker:s3", "to": "marker:s4"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!((r["removed_s"].as_f64(), r["markersRemoved"].as_u64()), (Some(3.0), Some(1)));
    assert_eq!(clip(&s, cards[0]), (1.0, 6.0), "before the cut: untouched");
    assert_eq!(clip(&s, cards[2]), (10.0, 5.0), "after the cut: moved up");
    assert_eq!(clip(&s, late), (13.0, 1.0));
    assert_eq!(marker(&s, "s3"), None, "a sentence inside the cut goes");
    assert_eq!(marker(&s, "s4"), Some((7.0, 2.0)));
    assert_eq!(marker(&s, "Part 2"), Some((7.0, 3.0)), "the chapter shrinks");
    assert_eq!(marker(&s, "Part 3"), Some((10.0, 5.0)));
    // the card that covered chapter 2 lost the cut stretch
    let q = s.active_sequence().unwrap();
    let covered: f64 =
        q.all_tracks().flat_map(|t| &t.items).filter(|i| i.start.seconds() >= 6.99 && i.end().seconds() <= 10.01).map(|i| i.duration.seconds()).sum();
    assert!((covered - 3.0).abs() < 0.01, "{covered}");
    s.undo();
    assert_eq!(clip(&s, late), (16.0, 1.0));
    assert_eq!(marker(&s, "s3"), Some((7.0, 2.0)));
    // several ranges at once, in seconds
    let r = s.execute("sequence.rippleDelete", json!({"ranges": [{"from": 15.0, "to": 16.0}, {"from": 3.0, "to": 4.0}]})).unwrap();
    assert_eq!(r["removed_s"].as_f64(), Some(2.0));
    assert_eq!(clip(&s, late), (14.0, 1.0));
    assert!(s.execute("sequence.rippleDelete", json!({"from": 5.0, "to": 4.0})).is_err());
    assert!(s.execute("sequence.rippleDelete", json!({})).is_err());
}

#[test]
fn reflow_moves_marker_placed_clips_onto_new_timings() {
    let mut s = session();
    s.execute("markers.fromTimings", json!({"items": items()})).unwrap();
    let card = s.execute("podcast.graphic.new", json!({"at": "marker:c2", "offset": 0.5, "until": "marker:c2:end"})).unwrap()["clip"].as_u64().unwrap();
    let fixed = s.execute("podcast.graphic.new", json!({"time": 0, "duration": 1})).unwrap()["clip"].as_u64().unwrap();
    assert!(s.project.cue_links.contains_key(&ClipId(card)) && !s.project.cue_links.contains_key(&ClipId(fixed)));
    // the narration was re-recorded 2 s later and chapter 2 is shorter
    let mut later: Vec<Value> = items().as_array().unwrap().clone();
    for (i, it) in later.iter_mut().enumerate() {
        let shift = if i >= 3 { 1.0 } else { 2.0 };
        it["start_s"] = json!(it["start_s"].as_f64().unwrap() + shift);
        it["end_s"] = json!(it["end_s"].as_f64().unwrap() + shift);
    }
    s.execute("markers.fromTimings", json!({"items": later, "replace": true})).unwrap();
    let r = s.execute("timeline.reflow", json!({})).unwrap();
    assert_eq!((r["moved"].as_u64(), r["resized"].as_u64()), (Some(1), Some(1)));
    // chapter 2 now runs 9 s .. 14 s
    assert_eq!(clip(&s, card), (9.5, 4.5));
    assert_eq!(clip(&s, fixed), (0.0, 1.0), "a clip placed by seconds stays");
    s.undo();
    assert_eq!(clip(&s, card), (7.5, 5.5));
}

/// Room at the start (a title before the talk, bench f1h) and in the middle: every track, the captions and the
/// markers move later in one undo step; a clip across the time is split there (bench 12-09: 8/9 runs wrote shift.py).
#[test]
fn insert_gap_moves_everything_after_later_in_one_undo_step() {
    let mut s = session();
    s.execute("markers.fromTimings", json!({"items": items()})).unwrap();
    let card = s.execute("podcast.graphic.new", json!({"at": 4.0, "duration": 6.0})).unwrap()["clip"].as_u64().unwrap();
    let late = s.execute("podcast.graphic.new", json!({"at": "marker:s6", "duration": 1})).unwrap()["clip"].as_u64().unwrap();
    let first = s.execute("podcast.graphic.new", json!({"at": 0.0, "duration": 1})).unwrap()["clip"].as_u64().unwrap();
    let undo = s.history.undo.len();
    let r = s.execute("sequence.insertGap", json!({"duration": 3})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    assert_eq!((r["at"].as_f64(), r["inserted_s"].as_f64()), (Some(0.0), Some(3.0)), "{r}");
    assert_eq!(clip(&s, first), (3.0, 1.0), "the start: everything moves");
    assert_eq!(clip(&s, late), (19.0, 1.0));
    assert_eq!(marker(&s, "s1"), Some((4.0, 2.0)));
    s.undo();
    assert_eq!(clip(&s, first), (0.0, 1.0));
    // in the middle of a clip: split there, the right part moves; before it stays
    let r = s.execute("sequence.insertGap", json!({"at": 7.0, "duration": 2})).unwrap();
    assert_eq!(r["split"], true, "{r}");
    assert_eq!(clip(&s, card), (4.0, 3.0), "the left part stays");
    assert_eq!(clip(&s, first), (0.0, 1.0));
    assert_eq!(clip(&s, late), (18.0, 1.0));
    assert_eq!(marker(&s, "s1"), Some((1.0, 2.0)));
    assert_eq!(marker(&s, "s3"), Some((9.0, 2.0)));
    assert!(s.execute("sequence.insertGap", json!({"at": 1.0})).is_err(), "needs a duration");
}

/// Hunt 12-17: a range past the end said it removed the whole asked range, and room past the end said it was made.
#[test]
fn ripple_delete_and_insert_gap_say_what_the_cut_got_past_its_end() {
    let mut s = session();
    let late = s.execute("podcast.graphic.new", json!({"at": 0.0, "duration": 10.0})).unwrap()["clip"].as_u64().unwrap();
    let r = s.execute("sequence.rippleDelete", json!({"from": 8.0, "to": 60.0})).unwrap();
    assert_eq!((r["removed_s"].as_f64(), r["duration_s"].as_f64()), (Some(2.0), Some(8.0)), "{r}");
    assert_eq!(r["ranges"], json!([[8.0, 10.0]]), "{r}");
    assert_eq!(clip(&s, late), (0.0, 8.0));
    let e = s.execute("sequence.insertGap", json!({"at": 999.0, "duration": 1})).unwrap_err().to_string();
    assert!(e.contains("the cut ends at 8.00 s"), "{e}");
}

/// Hunt 12-17: removing the first line left the 3 frames before it as a clip of its own (a flash on screen).
#[test]
fn ripple_delete_takes_a_sliver_it_would_leave_beside_a_clip_edge() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let q = s.active_sequence().unwrap();
    let fd = q.settings.frame_rate.tick_of(1).seconds();
    let c = q.video_tracks[0].items[0].clone();
    let (a, b) = (c.start.seconds() + 3.0 * fd, c.start.seconds() + 1.0);
    let r = s.execute("sequence.rippleDelete", json!({"from": a, "to": b})).unwrap();
    let q = s.active_sequence().unwrap();
    let flash: Vec<_> = q.video_tracks.iter().flat_map(|t| &t.items).filter(|x| x.duration.seconds() < 6.0 * fd - 1e-6).map(|x| x.name.clone()).collect();
    assert!(flash.is_empty(), "{flash:?} {r}");
    assert!((r["removed_s"].as_f64().unwrap() - (b - c.start.seconds())).abs() < 0.002, "{r}");
}
