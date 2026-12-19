use super::*;

fn words(spec: &[(&str, f64, f64, usize)]) -> Vec<W> {
    spec.iter().map(|(t, s, e, sp)| W { text: (*t).into(), s: *s, e: *e, sp: Some(*sp) }).collect()
}

fn n(s: &str) -> Vec<String> {
    s.split_whitespace().map(norm).collect()
}

#[test]
fn parses_deepgram_sentence_and_engine_shapes() {
    let dg = json!({"words": [{"word": "hello", "punctuated_word": "Hello,", "start": 1.0, "end": 1.4, "speaker": 1}, {"word": "there", "start": 1.5, "end": 1.9, "speaker": 0}]});
    let t = parse_transcript(&dg).unwrap();
    assert_eq!(t.words[0].text, "Hello,");
    assert_eq!(t.speakers, ["S1", "S0"]);
    assert_eq!(t.words[1].sp, Some(1));
    let nested = json!({"results": {"channels": [{"alternatives": [{"words": [{"word": "a", "start": 0.0, "end": 0.2}]}]}]}});
    assert_eq!(parse_transcript(&nested).unwrap().words.len(), 1);
    let sents = json!({"sentences": [{"speaker": "Guest", "tokens": [{"text": " Hi.", "start": 0.5, "end": 0.8}]}]});
    let t = parse_transcript(&sents).unwrap();
    assert_eq!((t.words[0].text.as_str(), t.speaker(t.words[0].sp)), ("Hi.", "Guest".to_string()));
    let tick = TICKS_PER_SECOND as f64;
    let engine = json!({"speakers": [{"name": "Ana"}], "words": [{"text": "Yes", "start": 2.0 * tick, "end": 2.5 * tick, "speaker": 0}]});
    let t = parse_transcript(&engine).unwrap();
    assert!((t.words[0].s - 2.0).abs() < 1e-9);
    assert_eq!(t.speaker(Some(0)), "Ana");
    assert!(parse_transcript(&json!({"text": "x"})).is_err());
}

#[test]
fn sentences_split_at_punctuation_speaker_and_pause() {
    let w = words(&[("Hi.", 0.0, 0.3, 0), ("Yes", 0.4, 0.6, 1), ("ok", 0.7, 0.9, 1), ("then", 2.5, 2.8, 1)]);
    let s = sentences(&w);
    assert_eq!(s.iter().map(|x| (x.a, x.b)).collect::<Vec<_>>(), [(0, 1), (1, 3), (3, 4)]);
    assert_eq!(s[1].norm, ["yes", "ok"]);
}

#[test]
fn same_line_finds_retakes_and_false_starts_not_different_lines() {
    assert!(same_line(&n("So today we are doing an unboxing"), &n("So today, we are doing an unboxing and first look.")));
    assert!(same_line(&n("so today we are doing"), &n("so today we are doing an unboxing and a first look")));
    assert!(!same_line(&n("as you can see."), &n("as you can see, it has plenty of meat on that bone")));
    assert!(!same_line(&n("as you can see the meat"), &n("as you can see all this broth")));
    assert!(!same_line(&n("the weather is nice today"), &n("we drove to the coast on monday")));
    assert!(!same_line(&n("yeah right"), &n("yeah right")));
}

#[test]
fn retakes_group_across_clips_and_within_a_window() {
    let a = sentences(&words(&[("Welcome", 0.0, 0.3, 0), ("to", 0.3, 0.4, 0), ("the", 0.4, 0.5, 0), ("show.", 0.5, 0.9, 0)]));
    let b = sentences(&words(&[("Welcome", 1.0, 1.3, 0), ("to", 1.3, 1.4, 0), ("the", 1.4, 1.5, 0), ("show", 1.5, 1.8, 0), ("everyone.", 1.8, 2.3, 0)]));
    let g = retakes(&[a.clone(), b], 300.0);
    assert_eq!(g, vec![vec![(0, 0), (1, 0)]]);
    // the same line far apart in one recording is not a retake
    let mut far = a.clone();
    let mut later = a[0].clone();
    later.s += 1000.0;
    later.e += 1000.0;
    far.push(later);
    assert!(retakes(&[far], 300.0).is_empty());
}

#[test]
fn best_take_prefers_complete_clean_latest() {
    let mk = |t: &str| Sent { a: 0, b: 0, s: 0.0, e: 0.0, sp: None, norm: n(t) };
    let (short, full, um, full2) = (mk("so today we"), mk("so today we are doing it"), mk("so um today we are doing it"), mk("so today we are doing it"));
    assert_eq!(best_take(&[&short, &full, &um]), 1);
    assert_eq!(best_take(&[&full, &full2]), 1);
}

#[test]
fn gaps_and_quiet_runs() {
    let w = words(&[("a", 3.0, 3.5, 0), ("b", 3.6, 4.0, 0), ("c", 7.0, 7.5, 0)]);
    assert_eq!(speech_gaps(&w, 10.0, 2.0), [(0.0, 3.0), (4.0, 7.0), (7.5, 10.0)]);
    let mut db = vec![-20.0f32; 10];
    db.extend(vec![-70.0; 25]);
    db.extend(vec![-20.0; 5]);
    let q = quiet_runs(&db, 2.0);
    assert_eq!(q.len(), 1);
    assert!((q[0].0 - 1.0).abs() < 1e-9 && (q[0].1 - 3.5).abs() < 1e-9);
    assert_eq!(ts(75.3), "1:15.3");
    assert_eq!(ts(3725.0), "1:02:05.0");
}

#[test]
fn command_needs_input() {
    let mut s = Session::default();
    assert!(s.execute("footage.log", json!({})).is_err());
    assert!(s.execute("footage.log", json!({"items": [1], "detail": "huge"})).is_err());
}

#[test]
fn logs_a_clip_with_a_transcript_folder() {
    let dir = crate::media_test_util::tmp_dir("footage-log");
    let movie = dir.join("take1.mov");
    crate::media_test_util::make_movie(&movie, assembly_media::DemoScene::OceanSunset, 64, 36, 72);
    let tdir = dir.join("transcripts");
    std::fs::create_dir_all(&tdir).unwrap();
    let w = |t: &str, a: f64| json!({"word": t, "start": a, "end": a + 0.1, "speaker": 0});
    let t = json!({"words": [w("We", 0.1), w("open", 0.2), w("at", 0.3), w("nine.", 0.4), w("We", 1.6), w("open", 1.7), w("at", 1.8), w("nine.", 1.9)]});
    std::fs::write(tdir.join("take1.json"), t.to_string()).unwrap();
    let mut s = Session::default();
    let r = s.execute("footage.log", json!({"paths": [movie.to_string_lossy()], "transcripts": tdir.to_string_lossy(), "minGap": 0.5, "shots": true})).unwrap();
    let log: Vec<&str> = r["log"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    let text = log.join("\n");
    assert!(text.contains("#1 take1.mov"), "{text}");
    assert!(text.contains("64x36 landscape 24fps"), "{text}");
    assert!(text.contains("speech") && text.contains("transcript take1.json"), "{text}");
    assert!(text.contains("dead air"), "{text}");
    assert!(text.contains("shots:"), "{text}");
    assert!(text.contains("x2 \"We open at nine.\": #1@0:00.1-0:00.5 | *#1@0:01.6-0:02.0"), "{text}");
    // no items and no paths: every media item of the project
    let bare = s.execute("footage.log", json!({"transcripts": tdir.to_string_lossy(), "minGap": 0.5})).unwrap();
    let bare: Vec<&str> = bare["log"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    assert!(bare.join("\n").contains("#1 take1.mov"), "{bare:?}");
}

/// `find shots` (bench: a 4K hour hit the 600 s wall): from/to bound the read, on a source or on the open cut.
#[test]
fn find_shots_reads_only_the_range_asked() {
    let dir = crate::media_test_util::tmp_dir("footage-shots");
    let movie = dir.join("take1.mov");
    crate::media_test_util::make_movie(&movie, assembly_media::DemoScene::OceanSunset, 64, 36, 72);
    let mut s = Session::default();
    let r = s.execute("footage.log", json!({"paths": [movie.to_string_lossy()], "shots": true, "start": 1.0, "end": 2.0})).unwrap();
    let text = r["log"].as_array().unwrap().iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
    assert!(text.contains("shots:") && text.contains("(0:01.0-0:02.0)"), "{text}");
    // on the open cut: cut seconds, the clip's edges inside the range plus changes inside it
    let item = s.project.items.values().find(|i| i.as_media().is_some()).map(|i| i.id.0).unwrap();
    s.execute("file.newSequence", json!({"name": "Cut", "width": 64, "height": 36})).unwrap();
    s.execute("timeline.place", json!({"item": item, "seconds": 0.0})).unwrap();
    s.execute("timeline.place", json!({"item": item, "seconds": 3.0})).unwrap();
    let r = s.execute("find", json!({"shots": true, "from": 1.0, "to": 5.0})).unwrap();
    assert_eq!((r["from"].as_f64(), r["to"].as_f64()), (Some(1.0), Some(5.0)), "{r}");
    assert!(r["changes"].as_array().unwrap().iter().any(|t| t.as_f64() == Some(3.0)), "the edit point: {r}");
    assert!(r.get("partial").is_none(), "{r}");
}
