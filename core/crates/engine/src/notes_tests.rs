//! One-call revision notes (`notes`): quotes as times, move, insert, speed, style, replace.
use serde_json::{Value, json};

use crate::Session;
use assembly_project::ClipId;

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":3,"audio":1})).unwrap();
    // six sentences, 2 s each with 1 s pauses: sentence markers s1..s6 carry the words
    let items: Vec<Value> = (0..6)
        .map(|i| {
            let a = 1.0 + i as f64 * 3.0;
            json!({"start_s": a, "end_s": a + 2.0, "text": format!("Sentence number {} here.", i + 1)})
        })
        .collect();
    s.execute("markers.fromTimings", json!({"items": items, "chapters": false})).unwrap();
    s
}

fn start(s: &Session, id: u64) -> f64 {
    let (_, ti) = s.active_sequence().unwrap().find_item(ClipId(id)).unwrap();
    (ti.start.seconds() * 1000.0).round() / 1000.0
}

fn card(s: &mut Session, at: &str, secs: f64) -> u64 {
    s.execute("podcast.graphic.new", json!({"at": at, "duration": secs})).unwrap()["clip"].as_u64().unwrap()
}

#[test]
fn quotes_work_as_times_and_ripple_delete_takes_a_quote() {
    let mut s = session();
    let late = card(&mut s, "marker:s6", 1.0);
    assert_eq!(start(&s, late), 16.0);
    let undo = s.history.undo.len();
    let r = s.execute("sequence.rippleDelete", json!({"quote": "number 3 here"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(r["removed_s"].as_f64(), Some(2.0));
    assert_eq!(start(&s, late), 14.0);
    s.undo();
    // from a quote to the end of another quote
    let r = s.execute("sequence.rippleDelete", json!({"from": "quote:number 2", "to": "quote:number 3"})).unwrap();
    assert_eq!(r["removed_s"].as_f64(), Some(5.0));
    let e = s.execute("sequence.rippleDelete", json!({"quote": "never said"})).unwrap_err().to_string();
    assert!(e.contains("not said"), "{e}");
}

#[test]
fn move_puts_a_stretch_at_the_start_with_what_sits_on_it() {
    let mut s = session();
    let early = card(&mut s, "marker:s1", 1.0);
    // 2 s long, so the sequence runs to the end of sentence 6
    let late = card(&mut s, "marker:s6", 2.0);
    let undo = s.history.undo.len();
    let r = s.execute("sequence.move", json!({"from": "marker:s6", "to": "marker:s6:end", "at": "start"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(r["now_at"][0].as_f64(), Some(0.0));
    assert_eq!(start(&s, late), 0.0, "the graphic on the moved stretch goes with it");
    assert_eq!(start(&s, early), 3.0, "everything before moves later by the stretch");
    let m = s.active_sequence().unwrap().markers.iter().find(|m| m.name == "s6").map(|m| m.start.seconds());
    assert_eq!(m, Some(0.0));
    assert!(s.execute("sequence.move", json!({"from": 2.0, "to": 6.0, "at": 3.0})).is_err(), "into itself");
}

#[test]
fn a_card_inserted_at_the_start_ripples_everything_in_one_undo_step() {
    let mut s = session();
    let late = card(&mut s, "marker:s6", 1.0);
    let undo = s.history.undo.len();
    let r = s
        .execute(
            "graphics.make.title",
            json!({"title": "Before we start", "lines": ["one", "two"], "look": "Clean", "at": "start", "insert": true, "duration": 3}),
        )
        .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(r["inserted_s"].as_f64(), Some(3.0));
    assert_eq!(start(&s, late), 19.0);
    let s1 = s.active_sequence().unwrap().markers.iter().find(|m| m.name == "s1").map(|m| m.start.seconds());
    assert_eq!(s1, Some(4.0));
    // before a quote, as an overlay (no insert)
    let r = s.execute("graphics.make.title", json!({"title": "Part two", "look": "Clean", "at": "before:number 4"})).unwrap();
    assert_eq!(r["at"].as_f64(), Some(13.0));
    assert_eq!(start(&s, late), 19.0);
}

#[test]
fn speed_over_a_range_moves_everything_after_up() {
    let mut s = session();
    let matte = s.execute("file.newColorMatte", json!({"color": "#336699", "seconds": 20.0})).unwrap();
    let item = matte["item"].as_u64().or_else(|| matte["id"].as_u64()).expect("matte item");
    s.execute("timeline.place", json!({"item": item, "track": "V1", "seconds": 0.0})).unwrap();
    let late = card(&mut s, "marker:s6", 1.0);
    let undo = s.history.undo.len();
    let r = s.execute("sequence.speed", json!({"from": 4.0, "to": 10.0, "factor": 2})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(r["now"][1].as_f64(), Some(7.0), "{r}");
    assert_eq!(start(&s, late), 13.0, "after the stretch: 3 s earlier");
    assert_eq!(r["after_s"].as_f64(), Some(17.0), "{r}");
}

#[test]
fn style_and_replace_fail_loudly_when_nothing_matches() {
    let mut s = session();
    let e = s.execute("style.set", json!({"target": "lowerThirds", "size": "+30%"})).unwrap_err().to_string();
    assert!(e.contains("nothing matches"), "{e}");
    let e = s.execute("style.set", json!({"target": "captions"})).unwrap_err().to_string();
    assert!(e.contains("nothing to change"), "{e}");
    let e = s.execute("text.replace", json!({"find": "zebra", "with": "horse"})).unwrap_err().to_string();
    assert!(e.contains("is not in"), "{e}");
}

#[test]
fn style_grows_a_title_and_swaps_its_accent_and_replace_fixes_its_words() {
    let mut s = session();
    s.execute("graphics.make.lowerThird", json!({"name": "Ada Harmony", "title": "Guest", "look": "Clean", "start": 1.0})).unwrap();
    let r = s.execute("style.set", json!({"target": "lowerThirds", "size": "+40%"})).unwrap();
    assert_eq!(r["changed"].as_u64(), Some(1), "{r}");
    let g = &r["graphics"][0];
    let (b, a) = (&g["box"]["before"], &g["box"]["after"]);
    let w = |v: &Value| v[2].as_f64().unwrap() - v[0].as_f64().unwrap();
    assert!((w(a) / w(b) - 1.4).abs() < 0.05, "{r}");
    assert_eq!(a[0], b[0], "a left strap keeps its left edge");
    let r = s.execute("text.replace", json!({"find": "harmony", "with": "hominy"})).unwrap();
    assert_eq!(r["graphics"][0]["replaced"].as_u64(), Some(1), "{r}");
    let spec = s.execute("podcast.graphic.toSpec", json!({"item": g["item"]})).unwrap().to_string();
    assert!(spec.contains("Ada Hominy"), "capital kept: {spec}");
}

#[test]
fn replace_words_keeps_case_and_whole_words() {
    assert_eq!(crate::notes::replace_words_for_tests("Harmony and harmonyx, HARMONY.", "harmony", "hominy"), ("Hominy and harmonyx, HOMINY.".to_string(), 2));
}

#[test]
fn side_by_side_with_three_camera_tracks_shows_the_two_cameras_the_edit_uses() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let seq = s.execute("file.newSequence", json!({"width": 1920, "height": 1080, "fps": 30, "video": 3, "audio": 1})).unwrap()["sequence"].as_u64().unwrap();
    for t in ["V1", "V2", "V3"] {
        s.execute("timeline.place", json!({"item": item, "track": t, "seconds": 0, "durationSeconds": 6, "insert": false, "audio": false})).unwrap();
    }
    // V1 = the program mix / wide, hardly shown; V2 and V3 = the two people
    let q = std::sync::Arc::make_mut(&mut s.project).sequence_mut(assembly_project::ItemId(seq)).unwrap();
    q.video_tracks[0].items[0].enabled = false;
    let r = s.execute("multicam.setLayout", json!({"from": 2, "to": 4, "layout": "sideBySide"})).unwrap();
    assert_eq!(r["shown"], json!(["V2", "V3"]), "{r}");
    let q = s.active_sequence().unwrap();
    let on = |ti: usize| q.video_tracks[ti].items.iter().any(|c| c.enabled && c.start.seconds() >= 1.99 && c.end().seconds() <= 4.01);
    assert!(!on(0) && on(1) && on(2), "the program mix stays off, both people side by side");
}

// ------------------------------------------------------------------ sequence.tighten

const TPS: f64 = 254016000000.0;

/// One 17 s talking clip: six lines with pauses of 0.9-1.2 s; the quiet in each pause starts 0.25 s
/// after a word ends and stops 0.25 s before the next (tails and onsets the transcript leaves out), so
/// the clean-cut snap gives part of every cut pause back. Line 4 says line 2 again; line 3 is an aside.
fn talk_session() -> Session {
    use crate::audio_analysis::{Analysis, SpeakerPause, TEST_ANALYSIS};
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let lines = [
        (0.2, 2.0, "Welcome back to the show about engines."),
        (3.2, 4.8, "Engines burn fuel to make power."),
        (5.8, 8.2, "My cousin once grew tomatoes in a greenhouse garden."),
        (9.1, 10.7, "Engines burn fuel to make power."),
        (11.8, 13.6, "Fuel and power are what engines need."),
        (14.6, 16.4, "Thanks for watching the engine show."),
    ];
    let mut words = Vec::new();
    for (a, b, text) in lines {
        let ws: Vec<&str> = text.split_whitespace().collect();
        let step = (b - a) / ws.len() as f64;
        for (i, w) in ws.iter().enumerate() {
            let t0 = a + i as f64 * step;
            words.push((t0, t0 + step - 0.03, w.to_string(), 0u32, t0, t0 + step - 0.03, false));
        }
    }
    let mut quiet = vec![[0.0, 0.15]];
    for w in lines.windows(2) {
        quiet.push([w[0].1 + 0.25, w[1].0 - 0.25]);
    }
    quiet.push([16.65, 18.0]);
    let mut speakers = std::collections::BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.4, pause_p90: 1.0 });
    let a = Analysis { version: 1, tier: "basic".into(), source: "talk.mov".into(), duration: 18.0, speakers, words, quiet, ..Default::default() };
    let tw: Vec<Value> = a.words.iter().map(|w| json!({"text": w.2, "start": (w.0 * TPS) as i64, "end": (w.1 * TPS) as i64})).collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"words": tw}})).unwrap();
    let media = crate::transcript::media_item(&s, assembly_project::ItemId(item)).unwrap();
    TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, std::sync::Arc::new(a)));
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 17.0]], "pad": 0, "snap": false})).unwrap();
    s
}

fn len(s: &Session) -> f64 {
    s.active_sequence().unwrap().duration().seconds()
}

fn said(s: &Session) -> usize {
    crate::transcript::sequence_words(s).len()
}

#[test]
fn tighten_reports_what_the_clean_cut_snap_really_leaves_and_reaches_a_reachable_target() {
    let mut s = talk_session();
    let (l0, w0, undo) = (len(&s), said(&s), s.history.undo.len());
    let r = s.execute("sequence.tighten", json!({"by": 1.0})).unwrap();
    let real = l0 - len(&s);
    assert!((r["removed_s"].as_f64().unwrap() - real).abs() < 0.02, "reply = what really went: {real} {r}");
    assert!((real - 1.0).abs() <= 0.31, "reaches the target: {real} {r}");
    assert!(r.get("options").is_none() && r.get("relay").is_none(), "{r}");
    assert_eq!(said(&s), w0, "nothing said is cut");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    s.undo();
    assert!((len(&s) - l0).abs() < 1e-6);
}

#[test]
fn tighten_past_the_clean_floor_stops_there_and_offers_whole_stretches_with_one_call_each() {
    let mut s = talk_session();
    let (l0, w0) = (len(&s), said(&s));
    // dry run: same numbers, nothing changes
    let d = s.execute("sequence.tighten", json!({"by": 6.0, "dryRun": true})).unwrap();
    assert!((len(&s) - l0).abs() < 1e-6, "{d}");
    let r = s.execute("sequence.tighten", json!({"by": 6.0})).unwrap();
    let real = l0 - len(&s);
    assert_eq!(d["removed_s"], r["removed_s"], "{d} {r}");
    assert!((r["removed_s"].as_f64().unwrap() - real).abs() < 0.02, "reply = what really went: {real} {r}");
    assert!(real < 4.0 && real > 1.0, "every pause, no more: {real} {r}");
    assert_eq!(r["cleanFloor"], json!(true), "{r}");
    assert_eq!(said(&s), w0, "nothing said is cut");
    let relay: Vec<&str> = r["relay"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(relay[0].contains("as tight as it gets without cutting content"), "{relay:?}");
    assert!(relay[1].contains("Ask the user which"), "{relay:?}");
    let opts = r["options"].as_array().unwrap();
    assert!((2..=3).contains(&opts.len()), "{r}");
    assert_eq!(opts[0]["kind"], json!("repeats"), "the repeated line costs least: {r}");
    assert!(opts[0]["starts"].as_str().unwrap().starts_with("Engines burn fuel"), "{r}");
    assert!(opts.iter().any(|o| o["kind"] == json!("stretch")), "{r}");
    for o in opts {
        let t = format!("{} {}", o["starts"], o["ends"]);
        assert!(!t.contains("Welcome") && !t.contains("Thanks for watching"), "never the first or last line: {o}");
    }
    // the stretch with the aside is offered
    assert!(opts.iter().any(|o| o["starts"].as_str().unwrap().contains("cousin")), "{r}");
    // one call applies an option, and saves about what it said
    let o = opts.iter().find(|o| o["kind"] == json!("stretch")).unwrap();
    let before = len(&s);
    s.execute(o["apply"][0].as_str().unwrap(), o["apply"][1].clone()).unwrap();
    assert!((before - len(&s) - o["s"].as_f64().unwrap()).abs() < 0.1, "option seconds are real: {} vs {o}", before - len(&s));
    s.undo();
    s.undo();
    assert!((len(&s) - l0).abs() < 1e-6, "one undo per call");
}

#[test]
fn tighten_options_reach_the_user_through_edit_apply() {
    let mut s = talk_session();
    let r = s.execute("edit.apply", json!({"lines": [["sequence.tighten", {"by": 6.0}]]})).unwrap();
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("as tight as it gets without cutting content") && text.contains("A) ") && text.contains("sequence.rippleDelete ranges="), "{text}");
}

#[test]
fn a_move_takes_the_pause_before_its_words_along_and_leaves_no_wordless_sliver() {
    // check bench 12-13 shorts note 1: the move left the 0.24 s before "I am the..." behind, a piece with no words
    // whose out sounded into the moved word (`join 3 "" | ... ROUGH`)
    let mut s = talk_session();
    // a cut 0.24 s before line 2's first word (as a built cut has one in the pause)
    s.execute("timeline.razor", json!({"seconds": 2.96})).unwrap();
    let w0 = said(&s);
    s.execute("sequence.move", json!({"from": "quote:Engines burn fuel to make", "to": "quote:to make power.:end", "at": "start"})).unwrap();
    let q = s.active_sequence().unwrap();
    let short: Vec<f64> = q.audio_tracks[0].items.iter().map(|c| c.duration.seconds()).filter(|d| *d < 0.5).collect();
    assert!(short.is_empty(), "no sliver left: {short:?}");
    assert_eq!(said(&s), w0, "no word lost or doubled");
    assert_eq!(q.audio_tracks[0].items[0].source_in.seconds(), 2.96, "the pause before the words went along");
    assert_eq!(crate::transcript::sequence_words(&s)[0].text, "Engines");
}

#[test]
fn cut_remove_takes_plain_words_as_keep_does() {
    // 31 older sessions: `cut remove=[{"from":"words","to":"words"}]` failed with "a time is seconds ..."
    let mut s = talk_session();
    let l0 = len(&s);
    let r = s.execute("cut", json!({"remove": [{"from": "My cousin once", "to": "greenhouse garden."}]})).unwrap();
    let gone = l0 - len(&s);
    assert!((2.3..3.6).contains(&gone), "the aside went ({gone} s): {r}");
    assert!(!crate::transcript::sequence_words(&s).iter().any(|w| w.text == "cousin" || w.text == "garden."));
    // the same words as quotes remove the same stretch
    s.undo();
    s.execute("cut", json!({"remove": [{"from": "quote:My cousin once", "to": "quote:greenhouse garden."}]})).unwrap();
    assert!((l0 - len(&s) - gone).abs() < 0.01);
    // two stretches, and words not said say so
    s.undo();
    s.execute("cut", json!({"remove": [{"from": "My cousin", "to": "garden."}, {"from": "Thanks for", "to": "engine show."}]})).unwrap();
    assert!(said(&s) < 30);
    let e = s.execute("cut", json!({"remove": [{"from": "never said", "to": "garden."}]})).unwrap_err().to_string();
    assert!(e.contains("not said"), "{e}");
}

#[test]
fn a_name_cut_at_its_space_says_how_to_quote_it() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Short 1", "width": 320, "height": 180, "fps": 30})).unwrap();
    let e = crate::verbs::item_ref(&s, &json!("@Short"), "on").unwrap_err().to_string();
    assert!(e.contains("on=\"@Short 1\""), "{e}");
}
