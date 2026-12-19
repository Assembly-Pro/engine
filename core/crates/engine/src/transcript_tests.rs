use std::sync::Arc;

use serde_json::json;

use crate::Session;
use assembly_project::{ItemId, Transcript, Word};
use assembly_time::Tick;

/// The demo project (no transcripts yet); `import` brings in one for the first A1 clip's media.
fn session() -> (Session, ItemId, Tick) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().audio_tracks[0].items[0].item;
    let start = a_start(&s);
    (s, item, start)
}

/// Import (`transcript.set`, as an outside transcription service would) a transcript that fits the
/// first A1 clip's media: "Hello um world." (Speaker 1), a 1.2 s pause, "Second speaker here." (Speaker 2).
fn import(s: &mut Session, item: ItemId) {
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, a, b, sp) in
        [("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0), ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1)]
    {
        let mut w = Word::new(text, sec(a), sec(b));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    t.source = "fixed".into();
    s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
}

fn a_start(s: &Session) -> Tick {
    s.active_sequence().unwrap().audio_tracks[0].items[0].start
}

fn words(s: &mut Session) -> Vec<String> {
    let r = s.execute("transcript.inspect", json!({})).unwrap();
    r["words"].as_array().unwrap().iter().map(|w| w["text"].as_str().unwrap().to_string()).collect()
}

#[test]
fn import_inspect_search_and_rename() {
    let (mut s, item, start) = session();
    assert!(s.execute("transcript.select", json!({"from": 0})).is_err(), "disabled before a transcript is imported");
    import(&mut s, item);
    assert_eq!(s.project.transcripts[&item].words.len(), 6);
    assert_eq!(s.project.transcripts[&item].source, "fixed", "the importer's source is kept");

    let r = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    assert_eq!(r["words"][0]["start"].as_i64().unwrap(), (start + Tick::from_seconds_f64(0.2)).0, "mapped to sequence time");
    assert_eq!(r["paragraphs"].as_array().unwrap().len(), 2, "speaker change splits paragraphs: {}", r["paragraphs"]);
    assert_eq!(r["speakers"], json!(["Speaker 1", "Speaker 2"]));

    let r = s.execute("transcript.search", json!({"query": "second spea"})).unwrap();
    assert_eq!((r["matches"][0]["from"].as_u64(), r["matches"][0]["to"].as_u64(), r["total"].as_u64()), (Some(3), Some(4), Some(1)), "{r}");
    assert!(r["matches"][0]["start"].as_i64().is_some() && r["matches"][0]["end"].as_i64().is_some(), "ticks stay: {r}");

    s.execute("transcript.renameSpeaker", json!({"speaker": "Speaker 2", "name": "Ann"})).unwrap();
    let r = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(r["words"][3]["speaker"], "Ann");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.transcripts[&item].speakers[1].name, "Speaker 2");
    s.execute("transcript.renameSpeaker", json!({"speaker": 0, "item": item.0, "name": "Bo"})).unwrap();
    assert_eq!(s.project.transcripts[&item].speakers[0].name, "Bo");
    assert!(s.execute("transcript.renameSpeaker", json!({"speaker": "Nobody", "name": "X"})).is_err());

    // importing is one undo step
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.transcripts.is_empty());
}

#[test]
fn select_extract_and_lift_by_words() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let rate = s.sequence_rate();
    let before = s.active_sequence().unwrap().duration();

    let r = s.execute("transcript.select", json!({"from": 3, "to": 5})).unwrap();
    let (a, b) = (Tick(r["start"].as_i64().unwrap()), Tick(r["end"].as_i64().unwrap()));
    let q = s.active_sequence().unwrap();
    assert_eq!(q.mark_in, Some(a));
    assert_eq!(q.mark_out, Some(b - rate.frame_duration()), "Out is the last frame inside");
    assert_eq!(rate.snap(a), a, "frame aligned");
    assert_eq!(s.playhead(), a);

    // Extract "um": the sequence gets shorter by the word's frames and the word is gone
    let r = s.execute("transcript.extract", json!({"from": 1})).unwrap();
    let cut = Tick(r["end"].as_i64().unwrap()) - Tick(r["start"].as_i64().unwrap());
    assert!(cut > Tick::ZERO);
    assert_eq!(s.active_sequence().unwrap().duration(), before - cut);
    assert!(!words(&mut s).contains(&"um".to_string()), "{:?}", words(&mut s));
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);

    // Lift leaves a gap: same duration, word gone
    s.execute("transcript.lift", json!({"from": 1, "to": 1})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);
    assert_eq!(words(&mut s), ["Hello", "world.", "Second", "speaker", "here."]);
    assert!(s.execute("transcript.extract", json!({"from": 99})).is_err());
}

#[test]
fn remove_fillers_pauses_and_create_captions() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let before = s.active_sequence().unwrap().duration();
    let r = s.execute("transcript.removeFillers", json!({})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    assert!(!words(&mut s).contains(&"um".to_string()));
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 1.0, "keepSeconds": 0.1})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    let after = s.active_sequence().unwrap().duration();
    assert!(after < before - Tick::from_seconds_f64(1.0), "the pause and the filler are gone");
    assert_eq!(words(&mut s).len(), 5);
    s.active_sequence().unwrap().check().unwrap();

    // the filler removal left a jump cut inside one shot between "Hello" and "world.": not a shot
    // change, so pages break only at the speaker change
    let r = s.execute("transcript.createCaptions", json!({"maxChars": 32})).unwrap();
    assert_eq!(r["captions"], 2, "{r}");
    let texts: Vec<String> = s.active_sequence().unwrap().caption_tracks[0].captions.iter().map(|c| c.text.clone()).collect();
    assert_eq!(texts, ["Hello world.", "Second speaker here."]);
    s.execute("edit.undo", json!({})).unwrap();
    let r = s.execute("transcript.createCaptions", json!({"maxChars": 32, "cuts": false})).unwrap();
    assert_eq!(r["captions"], 2, "one caption per speaker: {r}");
    let q = s.active_sequence().unwrap();
    let tr = &q.caption_tracks[0];
    assert_eq!(tr.captions[0].text, "Hello world.");
    assert_eq!(tr.captions[1].speaker.as_deref(), Some("Speaker 2"));
    q.check().unwrap();
}

#[test]
fn set_and_delete() {
    let (mut s, item, _) = session();
    let t = json!({"language": "en", "words": [
        {"text": "b", "start": 2000, "end": 3000, "speaker": 1},
        {"text": "a", "start": 0, "end": 1000},
    ]});
    let r = s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
    assert_eq!(r["words"], 2);
    let tr = &s.project.transcripts[&item];
    assert_eq!(tr.words[0].text, "a", "normalized: sorted");
    assert_eq!(tr.speakers.len(), 2, "missing speaker labels added");
    assert_eq!(tr.source, "imported");
    assert!(s.execute("transcript.set", json!({"item": 999_999, "transcript": {}})).is_err());
    assert!(s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": 3}})).is_err());

    // survives save/load
    let bytes = assembly_format::encode(&s.project, true).unwrap();
    let back = assembly_format::decode(&bytes).unwrap();
    assert_eq!(back.project.transcripts[&item].words.len(), 2);

    s.execute("transcript.delete", json!({"items": [item.0]})).unwrap();
    assert!(s.project.transcripts.is_empty());
    assert!(s.execute("transcript.delete", json!({})).is_err());
}

/// The old Whisper commands stay gone (V1); `media.transcribe` is the one speech-to-text command.
#[test]
fn the_app_has_no_speech_to_text_commands() {
    assert!(crate::commands::find("media.transcribe").is_some());
    for id in ["transcript.generate", "sequence.transcribe", "transcript.models", "transcript.downloadModel"] {
        assert!(crate::commands::find(id).is_none(), "{id} is removed");
    }
    let (mut s, _, _) = session();
    let e = s.execute("captions.make", json!({})).unwrap_err().to_string();
    assert!(e.contains("transcript.import"), "{e}");
}

#[test]
fn create_captions_clamps_hostile_rules() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let r = s.execute("transcript.createCaptions", json!({"maxChars": 0, "lines": 99, "minSeconds": -5.0, "maxSeconds": 1e12, "gapFrames": -3})).unwrap();
    assert!(r["captions"].as_u64().unwrap() > 0, "{r}");
}

#[test]
fn edit_word_corrects_one_word_with_undo() {
    let (mut s, item, _) = session();
    assert!(s.execute("transcript.editWord", json!({"word": 0, "text": "Hi"})).is_err(), "disabled before transcribing");
    import(&mut s, item);
    let before = s.project.transcripts[&item].words[2].clone();
    s.execute("transcript.editWord", json!({"word": 2, "text": " World! "})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "World!", "Second", "speaker", "here."]);
    let after = &s.project.transcripts[&item].words[2];
    assert_eq!((after.start, after.end, after.speaker), (before.start, before.end, before.speaker), "timing and speaker kept");
    assert!(s.execute("transcript.editWord", json!({"word": 2, "text": "  "})).is_err(), "empty text");
    assert!(s.execute("transcript.editWord", json!({"word": 999, "text": "x"})).is_err(), "no such word");
    assert!(s.execute("transcript.editWord", json!({"text": "x"})).is_err(), "word required");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(words(&mut s)[2], "world.");
}

#[test]
fn read_is_compact_and_pages_by_word_index() {
    let (mut s, item, start) = session();
    import(&mut s, item);
    let r = s.execute("transcript.read", json!({})).unwrap();
    assert_eq!((r["words"].as_u64(), r["speakers"].clone()), (Some(6), json!(["Speaker 1", "Speaker 2"])));
    let p = r["p"].as_array().unwrap();
    assert_eq!(p.len(), 2, "{r}");
    assert_eq!((p[0]["i"].as_u64(), p[0]["sp"].as_u64(), p[0]["text"].as_str()), (Some(0), Some(0), Some("Hello um world.")));
    assert_eq!((p[1]["i"].as_u64(), p[1]["sp"].as_u64(), p[1]["text"].as_str()), (Some(3), Some(1), Some("Second speaker here.")));
    let t0 = (start + Tick::from_seconds_f64(0.2)).0 as f64 / assembly_time::TICKS_PER_SECOND as f64;
    assert!((p[0]["t"][0].as_f64().unwrap() - t0).abs() < 0.006 && p[0]["t"].as_array().unwrap().len() == 3);
    assert!(r["next"].is_null());
    let full = s.execute("transcript.inspect", json!({})).unwrap();
    assert!(r.to_string().len() * 2 < full.to_string().len(), "read {} bytes vs inspect {}", r.to_string().len(), full.to_string().len());
    // windows by word index or seconds, pages with maxWords, drops times on request
    let w = s.execute("transcript.read", json!({"from": 4, "times": false})).unwrap();
    assert_eq!((w["p"][0]["i"].as_u64(), w["p"][0]["text"].as_str(), w["p"][0].get("t")), (Some(4), Some("speaker here."), None));
    let page = s.execute("transcript.read", json!({"maxWords": 2})).unwrap();
    assert_eq!((page["p"][0]["text"].as_str(), page["next"].as_u64()), (Some("Hello um"), Some(2)));
    let late = s.execute("transcript.read", json!({"start": t0 + 2.5})).unwrap();
    assert_eq!(late["p"][0]["i"].as_u64(), Some(3));
}

#[test]
fn dry_runs_report_without_changing_anything() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let before = s.project.clone();
    let r = s.execute("transcript.removeFillers", json!({"dryRun": true})).unwrap();
    assert_eq!((r["removed"].as_u64(), r["cuts"][0]["text"].as_str(), r["dryRun"].as_bool()), (Some(1), Some("um"), Some(true)), "{r}");
    let r = s.execute("transcript.removePauses", json!({"dryRun": true, "minSeconds": 1.0})).unwrap();
    assert_eq!(r["removed"].as_u64(), Some(1), "{r}");
    assert!(r["seconds"].as_f64().unwrap() > 0.8, "1.2 s pause less 0.15 s air each side: {r}");
    assert!(Arc::ptr_eq(&before, &s.project), "a dry run changes nothing");
}

#[test]
fn cut_list_applies_every_range_in_one_undo() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let before = s.active_sequence().unwrap().duration();
    let plan = json!({"remove": [{"from": 1}], "pauses": {"minSeconds": 1.0, "keepSeconds": 0.1}, "dryRun": true});
    let dry = s.execute("sequence.cutList", plan.clone()).unwrap();
    assert_eq!((dry["count"].as_u64(), dry["cuts"][0]["text"].as_str()), (Some(2), Some("um")), "{dry}");
    let mut plan = plan;
    plan["dryRun"] = json!(false);
    let r = s.execute("sequence.cutList", plan).unwrap();
    assert_eq!(words(&mut s), ["Hello", "world.", "Second", "speaker", "here."]);
    let after = s.active_sequence().unwrap().duration();
    assert!(after < before - Tick::from_seconds_f64(1.0));
    assert!((r["durationAfter"].as_f64().unwrap() - after.0 as f64 / assembly_time::TICKS_PER_SECOND as f64).abs() < 0.001, "{r}");
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before, "one undo restores every cut");
    assert_eq!(words(&mut s).len(), 6);

    // keep = paper edit: only the second speaker's words remain
    s.execute("sequence.cutList", json!({"keep": [{"from": 3, "to": 5}]})).unwrap();
    assert_eq!(words(&mut s), ["Second", "speaker", "here."]);
    s.execute("edit.undo", json!({})).unwrap();
    // lift leaves gaps; time ranges work without words; bad entries fail before any change
    s.execute("sequence.cutList", json!({"remove": [{"from": 1}], "ripple": false})).unwrap();
    assert_eq!((s.active_sequence().unwrap().duration(), words(&mut s).len()), (before, 5));
    s.execute("edit.undo", json!({})).unwrap();
    let snap = s.project.clone();
    assert!(s.execute("sequence.cutList", json!({"remove": [{"from": 99}]})).is_err());
    assert!(s.execute("sequence.cutList", json!({"remove": [{"start": 3.0, "end": 2.0}]})).is_err());
    assert!(Arc::ptr_eq(&snap, &s.project));
    s.execute("sequence.cutList", json!({"remove": [{"start": 0.0, "end": 1.0}]})).unwrap();
    let second = s.sequence_rate().snap_nearest(Tick::from_seconds_f64(1.0));
    assert_eq!(s.active_sequence().unwrap().duration(), before - second, "a time range, snapped to frames");
}

#[test]
fn cut_list_rejects_malformed_input_and_clamps_to_the_sequence() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let snap = s.project.clone();
    // a lone object or an empty list must not turn into "keep nothing" / a silent no-op
    for p in [json!({"keep": {"from": 3, "to": 5}}), json!({"keep": []}), json!({"remove": {"from": 1}}), json!({"cuts": [{"from": 1}]})] {
        assert!(s.execute("sequence.cutList", p.clone()).is_err(), "{p}");
    }
    assert!(Arc::ptr_eq(&snap, &s.project));
    let before = s.active_sequence().unwrap().duration();
    let end = before.0 as f64 / assembly_time::TICKS_PER_SECOND as f64;
    let r = s.execute("sequence.cutList", json!({"remove": [{"start": end - 1.0, "end": end + 100.0}]})).unwrap();
    let after = s.active_sequence().unwrap().duration().0 as f64 / assembly_time::TICKS_PER_SECOND as f64;
    assert!((r["durationAfter"].as_f64().unwrap() - after).abs() < 0.001, "{r} vs {after}");
    assert!(r["removedSeconds"].as_f64().unwrap() <= 1.05, "{r}");
}

#[test]
fn create_captions_highlights_word_by_word_with_a_preset() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let r = s.execute("transcript.createCaptions", json!({"preset": "karaoke"})).unwrap();
    // one caption per page; the spoken word is lit live from the caption's words
    assert_eq!((r["captions"].as_u64(), r["highlight"].as_bool()), (Some(2), Some(true)), "{r}");
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    assert_eq!(t.captions[0].text, "Hello um world.");
    assert_eq!(t.captions[0].words.len(), 3);
    assert_eq!((t.style.highlight, t.style.background), (Some([255, 212, 0, 255]), false));
    s.active_sequence().unwrap().check().unwrap();
    let r = s.execute("transcript.createCaptions", json!({"highlight": "#ff0000", "style": {"size": 70}})).unwrap();
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    assert_eq!((r["captions"].as_u64(), t.style.highlight, t.style.size), (Some(2), Some([255, 0, 0, 255]), 70.0));
    let r = s.execute("transcript.createCaptions", json!({"preset": "social", "highlight": false})).unwrap();
    assert_eq!(r["captions"].as_u64(), Some(3), "one 16-character line per caption: {r}");
    assert!(s.active_sequence().unwrap().caption_tracks[0].style.uppercase);
    assert!(s.execute("transcript.createCaptions", json!({"preset": "nope"})).is_err());
    assert!(s.execute("transcript.createCaptions", json!({"highlight": "notacolor"})).is_err());
    assert!(s.execute("transcript.read", json!({"from": 4, "to": 2})).is_err());
    // a word with markup of its own keeps it in the text; its caption word is plain
    s.execute("transcript.editWord", json!({"word": 1, "text": "<i>um"})).unwrap();
    s.execute("transcript.createCaptions", json!({"preset": "karaoke"})).unwrap();
    let c = &s.active_sequence().unwrap().caption_tracks[0].captions[0];
    assert!(c.text.contains("<i>um") && !c.text.contains("<b>"), "{:?}", c.text);
    assert_eq!(c.words[1].text, "um");
    assert!(!c.untimed);
    // plain createCaptions has no highlight
    let r = s.execute("transcript.createCaptions", json!({})).unwrap();
    assert_eq!((r["captions"].as_u64(), s.active_sequence().unwrap().caption_tracks[0].style.highlight), (Some(2), None));
}

#[test]
fn place_many_is_all_or_nothing_in_one_undo() {
    let (mut s, item, _) = session();
    let before = s.active_sequence().unwrap().duration();
    let end = before.0 as f64 / assembly_time::TICKS_PER_SECOND as f64;
    let clip = |at: f64| json!({"item": item.0, "seconds": at, "durationSeconds": 1.0, "track": "V1", "audioTrack": "A1"});
    let r = s.execute("timeline.placeMany", json!({"clips": [clip(end + 1.0), clip(end + 3.0)]})).unwrap();
    assert_eq!(r["clips"].as_array().map(Vec::len), Some(2), "{r}");
    let q = s.active_sequence().unwrap();
    assert!(q.duration() + q.settings.frame_rate.frame_duration() >= before + Tick::from_seconds_f64(4.0), "both placed after the end");
    q.check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before, "one undo removes the whole batch");
    let snap = s.project.clone();
    let e = s.execute("timeline.placeMany", json!({"clips": [clip(end + 1.0), {"item": 999_999}]})).unwrap_err().to_string();
    assert!(e.contains("clips[1]"), "{e}");
    assert!(Arc::ptr_eq(&snap, &s.project), "a failed entry places nothing");
    assert!(s.execute("timeline.placeMany", json!({"clips": []})).is_err());
}

/// Token replay for the edit-ops commands on a real transcript (bytes of requests + replies; tokens ≈ bytes / 4).
/// `EDIT_OPS_TRANSCRIPT=<transcript.set json> cargo test -p assembly-engine --lib edit_ops_replay -- --ignored --nocapture`
#[test]
#[ignore = "needs EDIT_OPS_TRANSCRIPT"]
fn edit_ops_replay() {
    let Ok(path) = std::env::var("EDIT_OPS_TRANSCRIPT") else { return };
    let t: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let (mut s, item, _) = session();
    // one long dialogue clip from the media start, so every word maps through it
    let seq = s.state.active_sequence.unwrap();
    let q = Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap();
    q.audio_tracks[0].items.truncate(1);
    let a = &mut q.audio_tracks[0].items[0];
    (a.source_in, a.duration) = (Tick::ZERO, Tick::from_seconds_f64(3600.0));
    s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
    let run = |s: &mut Session, id: &str, p: serde_json::Value| -> (usize, serde_json::Value) {
        let r = s.execute(id, p.clone()).unwrap();
        (p.to_string().len() + r.to_string().len() + id.len(), r)
    };
    let n = words(&mut s).len();
    let (inspect, _) = run(&mut s, "transcript.inspect", json!({}));
    let (read, _) = run(&mut s, "transcript.read", json!({}));
    let (read_plain, _) = run(&mut s, "transcript.read", json!({"times": false}));
    println!("words {n}: transcript.inspect {inspect} B, transcript.read {read} B, read times:false {read_plain} B");

    // cleanup: 10 sections out + fillers + pauses. Old: 10 transcript.extract right to left, removeFillers, removePauses.
    let sections: Vec<(usize, usize)> = (0..10).map(|k| (200 + k * 400, 200 + k * 400 + 30)).collect();
    let before = s.project.clone();
    let mut old = (0, 0);
    for &(a, b) in sections.iter().rev() {
        old.0 += run(&mut s, "transcript.extract", json!({"from": a, "to": b})).0;
        old.1 += 1;
    }
    old.0 += run(&mut s, "transcript.removeFillers", json!({})).0 + run(&mut s, "transcript.removePauses", json!({})).0;
    old.1 += 2;
    let old_dur = s.active_sequence().unwrap().duration();
    s.project = before;
    let remove: Vec<_> = sections.iter().map(|&(a, b)| json!({"from": a, "to": b})).collect();
    let plan = json!({"remove": remove, "fillers": true, "pauses": true});
    let mut dry = plan.clone();
    dry["dryRun"] = json!(true);
    let (dry_b, _) = run(&mut s, "sequence.cutList", dry);
    let (new_b, r) = run(&mut s, "sequence.cutList", plan);
    let d = (s.active_sequence().unwrap().duration().0 - old_dur.0).abs() as f64 / assembly_time::TICKS_PER_SECOND as f64;
    println!(
        "cleanup: old {} calls / {} B / {} undos; new 1 call / {new_b} B / 1 undo (+ dry run {dry_b} B); {} cuts, durations differ by {d:.3} s",
        old.1, old.0, old.1, r["count"]
    );

    // word-highlight captions: old = blocks, then one captions.add per word cue (no highlight command existed)
    let (blocks, _) = run(&mut s, "transcript.createCaptions", json!({}));
    let (new_c, r) = run(&mut s, "transcript.createCaptions", json!({"preset": "karaoke"}));
    let cues = &s.active_sequence().unwrap().caption_tracks[0].captions;
    let per_word: usize = cues
        .iter()
        .map(|c| {
            json!({"track": "C1", "text": c.text, "seconds": c.start.0 as f64 / 2.54016e11, "durationSeconds": c.duration.0 as f64 / 2.54016e11})
                .to_string()
                .len()
                + 40
        })
        .sum();
    println!("highlight captions: old {} calls / ~{} B; new 1 call / {new_c} B", cues.len() + 1, per_word + blocks);
    assert_eq!(r["captions"].as_u64(), Some(cues.len() as u64));

    // 20 b-roll placements
    let end = s.active_sequence().unwrap().duration().0 as f64 / 2.54016e11;
    let clips: Vec<_> =
        (0..20).map(|k| json!({"item": item.0, "seconds": end + k as f64 * 2.0, "durationSeconds": 1.5, "track": "V1", "audioTrack": "A1"})).collect();
    let before = s.project.clone();
    let old_p: usize = clips.iter().map(|c| run(&mut s, "timeline.place", c.clone()).0).sum();
    s.project = before;
    let (new_p, _) = run(&mut s, "timeline.placeMany", json!({"clips": clips}));
    println!("20 placements: old 20 calls / {old_p} B / 20 undos; new 1 call / {new_p} B / 1 undo");
}

/// Media seconds of `t` the way `transcript.read` rounds them.
fn sec2(t: Tick) -> f64 {
    (t.0 as f64 / assembly_time::TICKS_PER_SECOND as f64 * 100.0).round() / 100.0
}

#[test]
fn transcript_read_is_compact_for_an_imported_media_transcript() {
    let (mut s, item, _) = session();
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    import(&mut s, item);
    // the same shape as a timeline read (`p`), in media seconds
    let r = s.execute("transcript.read", json!({"item": item.0})).unwrap();
    assert_eq!((r["item"].as_u64(), r["time"].as_str()), (Some(item.0), Some("media seconds")), "{r}");
    assert_eq!(r["speakers"], json!(["Speaker 1", "Speaker 2"]));
    let paras = r["p"].as_array().unwrap();
    assert_eq!(paras.len(), 2, "speaker change splits: {r}");
    assert_eq!((paras[0]["text"].as_str(), paras[0]["sp"].as_u64(), paras[0]["i"].as_u64()), (Some("Hello um world."), Some(0), Some(0)));
    assert_eq!(paras[0]["s"].as_f64(), Some(sec2(sin + Tick::from_seconds_f64(0.2))), "media seconds");
    assert!(paras[0].get("words").is_none(), "word timings are opt-in");

    let r = s.execute("transcript.read", json!({"item": item.0, "words": true})).unwrap();
    let w = &r["p"][1]["words"][0];
    assert_eq!(
        (w[0].as_str(), w[1].as_f64(), w[2].as_f64()),
        (Some("Second"), Some(sec2(sin + Tick::from_seconds_f64(2.6))), Some(sec2(sin + Tick::from_seconds_f64(3.0))))
    );
    assert!(r["p"][1].get("t").is_none() && r["key"].as_str().unwrap().contains("words = [text, start, end]"), "{r}");
    // the same on the timeline
    let r = s.execute("transcript.read", json!({"words": true})).unwrap();
    assert_eq!(r["p"][1]["words"][0][0], "Second", "{r}");
    // without an item: the open sequence by word index (read_is_compact_and_pages_by_word_index)
    let r = s.execute("transcript.read", json!({})).unwrap();
    assert_eq!(r["p"].as_array().map(Vec::len), Some(2), "{r}");
    let r = s.execute("transcript.read", json!({"item": item.0, "start": sec2(sin) + 2.0})).unwrap();
    assert_eq!(r["p"][0]["text"], "Second speaker here.", "start/end window: {r}");
    let r = s.execute("transcript.read", json!({"footage": true})).unwrap();
    assert_eq!((r["item"].as_u64(), r["p"][0]["text"].as_str()), (Some(item.0), Some("Hello um world.")), "footage = every media transcript: {r}");
    assert!(s.execute("transcript.read", json!({"item": 999_999})).is_err_and(|e| e.to_string().contains("transcript.import")));
    // an item that is not an id, or seconds that are not numbers, fail instead of reading everything
    assert!(s.execute("transcript.read", json!({"item": "@take3.mov"})).is_err_and(|e| e.to_string().contains("media item id")));
    assert!(s.execute("transcript.read", json!({"start": "66 140", "end": ""})).is_err_and(|e| e.to_string().contains("`start` is a number")));
}

/// `ranges`: several windows in one call, overlapping ones read once; the key only names fields present.
#[test]
fn transcript_read_takes_several_ranges() {
    let (mut s, item, start) = session();
    import(&mut s, item);
    let t0 = sec2(start);
    let r = s.execute("transcript.read", json!({"ranges": [[t0 + 2.5, t0 + 3.2], [t0, t0 + 0.7], [t0 + 0.1, t0 + 0.65]], "times": false})).unwrap();
    let texts: Vec<&str> = r["p"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["Hello um", "Second speaker"], "in time order, each word once: {r}");
    assert_eq!(r["p"][1]["i"].as_u64(), Some(3));
    assert!(!r["key"].as_str().unwrap().contains(", t = ") && r["p"][0].get("t").is_none(), "no `t` promised when absent: {r}");
    assert!(s.execute("transcript.read", json!({"ranges": [[3, 1]]})).is_err());
    assert!(s.execute("transcript.read", json!({"ranges": "1-2"})).is_err());
}

/// A timeline window with no words says why and how to read source seconds (a short's timeline asked for
/// the episode's seconds used to answer an empty list).
#[test]
fn transcript_read_explains_an_empty_window() {
    let (mut s, item, _) = session();
    import(&mut s, item);
    let r = s.execute("transcript.read", json!({"start": 2605.0, "end": 2700.0})).unwrap();
    assert_eq!(r["p"], json!([]));
    let why = r["empty"].as_str().unwrap();
    assert!(why.contains("2605-2700 s") && why.contains(&format!("transcript.read item={}", item.0)), "{why}");
    assert!(s.execute("transcript.read", json!({})).unwrap().get("empty").is_none());
}

/// `transcript.outline item=`: plan from a media transcript in source seconds, no sequence needed.
#[test]
fn transcript_outline_reads_a_media_item() {
    let (mut s, item, _) = session();
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    import(&mut s, item);
    let r = s.execute("transcript.outline", json!({"item": item.0, "seconds": 1})).unwrap();
    assert_eq!((r["item"].as_u64(), r["time"].as_str()), (Some(item.0), Some("media seconds")), "{r}");
    assert_eq!(r["lines"][0]["s"].as_f64(), Some(((sin + Tick::from_seconds_f64(0.2)).seconds() * 10.0).round() / 10.0), "{r}");
}

/// `transcript.import`: the reply says what came in and how to read it; two files for one item are one transcript.
#[test]
fn transcript_import_reply_and_merged_parts() {
    let (mut s, item, _) = session();
    let dir = std::env::temp_dir().join(format!("tx-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, r#"{"words":[{"text":"one","start":1.0,"end":1.4},{"text":"two.","start":1.5,"end":1.9}]}"#).unwrap();
    std::fs::write(&b, r#"{"words":[{"text":"two.","start":1.5,"end":1.9},{"text":"later","start":20.0,"end":20.5}]}"#).unwrap();
    let r = s.execute("transcript.import", json!({"item": item.0, "path": a})).unwrap();
    assert_eq!((r["words"].as_u64(), r["span"].clone()), (Some(2), json!([1.0, 1.9])), "{r}");
    assert!(r["read"].as_str().unwrap().contains(&format!("transcript.outline item={}", item.0)), "{r}");
    let r = s.execute("transcript.import", json!({"files": [{"item": item.0, "path": a}, {"item": item.0, "path": b}]})).unwrap();
    let words: Vec<&str> = s.project.transcripts[&item].words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(words, ["one", "two.", "later"], "merged in time order, the shared word once: {r}");
    assert_eq!(r["span"], json!([1.0, 20.5]), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transcript_read_pages_long_transcripts() {
    let (mut s, item, _) = session();
    // word i spans i*0.5+0.006 .. i*0.5+0.009 s: a `next` rounded to 0.01 s would skip one
    let at = |x: f64| Tick::from_seconds_f64(x).0;
    let words: Vec<_> = (0..3500).map(|i| json!({"text": format!("w{i}."), "start": at(i as f64 * 0.5 + 0.006), "end": at(i as f64 * 0.5 + 0.009)})).collect();
    s.execute("transcript.set", json!({"item": item.0, "transcript": {"language": "en", "words": words}})).unwrap();
    let page = |s: &mut Session, from: &serde_json::Value| {
        let t = s.execute("transcript.read", json!({"item": item.0, "from": from, "maxWords": 3000})).unwrap();
        let w: Vec<String> =
            t["p"].as_array().unwrap().iter().flat_map(|p| p["text"].as_str().unwrap().split(' ').map(String::from).collect::<Vec<_>>()).collect();
        (w, t["next"].clone())
    };
    let (mut all, next) = page(&mut s, &json!(0));
    assert!(all.len() <= 3000 && next.as_u64().is_some(), "capped with the next word: {} {next}", all.len());
    let (rest, last) = page(&mut s, &next);
    assert!(last.is_null(), "the rest fits");
    all.extend(rest);
    assert_eq!(all, (0..3500).map(|i| format!("w{i}.")).collect::<Vec<_>>(), "every word exactly once across pages");
}

#[test]
fn no_shipped_message_sends_the_user_to_transcribe() {
    // The app has no speech-to-text, so no error or Chat prompt may tell anyone to transcribe.
    let mut shipped = vec![
        include_str!("workflow/words.rs").to_string(),
        include_str!("workflow/judgment.rs").to_string(),
        include_str!("workflow/graph_place.rs").to_string(),
        include_str!("workflow/graph_still.rs").to_string(),
    ];
    // The desktop editor's Chat scripts; the public engine tree has no editor (`crates/ui-egui`), so they are read
    // when present.
    let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui-egui/src/workflows_preview");
    for js in ["words-decide.js", "judgment-edit.js", "assistant-prompt.js"] {
        match std::fs::read_to_string(ui.join(js)) {
            Ok(src) => shipped.push(src),
            Err(_) => eprintln!("SKIP {js}: {} not found (the editor is not in this tree)", ui.display()),
        }
    }
    for src in shipped {
        let low = src.to_lowercase();
        assert!(!low.contains(&["transcribe", " first"].concat()) && !low.contains(&["offer to ", "transcribe"].concat()));
    }
}

/// 60 words, two speakers taking turns every 10 words (0.06 s each, so turns start every 0.6 s); words
/// 25..=27 say "the crimson foxes.". Also returns the clip's sequence start in seconds.
fn long_session() -> (Session, f64) {
    let (mut s, item, start) = session();
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let at = |x: f64| (sin + Tick::from_seconds_f64(x)).0;
    let words: Vec<_> = (0..60)
        .map(|i| {
            let text = match i {
                25 => "the".to_string(),
                26 => "crimson".to_string(),
                27 => "foxes.".to_string(),
                _ => format!("w{i}"),
            };
            let t = i as f64 * 0.06;
            json!({"text": text, "start": at(t), "end": at(t + 0.04), "speaker": (i / 10) % 2})
        })
        .collect();
    let tr = json!({"language": "en", "speakers": [{"name": "Host"}, {"name": "Guest"}], "words": words});
    s.execute("transcript.set", json!({"item": item.0, "transcript": tr})).unwrap();
    (s, start.0 as f64 / assembly_time::TICKS_PER_SECOND as f64)
}

#[test]
fn search_returns_snippets_filtered_by_speaker_and_time() {
    let (mut s, t0) = long_session();
    let r = s.execute("transcript.search", json!({"query": "crimson fox", "context": 2})).unwrap();
    let m = &r["matches"][0];
    assert_eq!((m["from"].as_u64(), m["to"].as_u64(), m["c"].as_u64(), m["sp"].as_u64()), (Some(26), Some(27), Some(24), Some(0)), "{r}");
    assert_eq!(m["text"], "w24 the [crimson foxes.] w28 w29", "{r}");
    assert!(m["s"].as_f64().unwrap() < m["e"].as_f64().unwrap());
    // speaker filter: "crimson fox" is the Host's, so the Guest has none; a window that misses it finds none
    let none = s.execute("transcript.search", json!({"query": "crimson fox", "speaker": "Guest"})).unwrap();
    assert_eq!(none["total"].as_u64(), Some(0), "{none}");
    let none = s.execute("transcript.search", json!({"query": "crimson fox", "start": t0 + 2.0})).unwrap();
    assert_eq!(none["total"].as_u64(), Some(0), "{none}");
    // no query: the speaker's turns, each a from/to range with its first words, paged by limit
    let turns = s.execute("transcript.search", json!({"speaker": 1, "context": 1, "limit": 2})).unwrap();
    assert_eq!((turns["total"].as_u64(), turns["more"].as_u64()), (Some(3), Some(1)), "{turns}");
    assert_eq!((turns["matches"][0]["from"].as_u64(), turns["matches"][0]["to"].as_u64()), (Some(10), Some(19)));
    assert_eq!(turns["matches"][0]["text"], "[w10 w11]…", "{turns}");
    assert!(s.execute("transcript.search", json!({})).is_err(), "needs a query, speaker or window");
    assert!(s.execute("transcript.search", json!({"speaker": "Nobody"})).is_err());
    // a match goes straight into a cut list
    let before = s.active_sequence().unwrap().duration();
    let cut = s.execute("sequence.cutList", json!({"remove": [m.clone()], "dryRun": true})).unwrap();
    assert_eq!(cut["cuts"][0]["text"], "crimson foxes.", "{cut}");
    s.execute("sequence.cutList", json!({"remove": [m.clone()]})).unwrap();
    assert!(s.active_sequence().unwrap().duration() < before);
}

#[test]
fn outline_summarises_blocks_with_word_ranges() {
    let (mut s, t0) = long_session();
    let r = s.execute("transcript.outline", json!({"seconds": 1.2, "head": 3})).unwrap();
    let lines = r["lines"].as_array().unwrap();
    // turns start every 0.6 s: blocks of 1.2 s join two turns
    assert_eq!(lines.len(), 3, "{r}");
    assert_eq!((lines[0]["i"].as_u64(), lines[0]["to"].as_u64(), lines[0]["sp"].clone()), (Some(0), Some(19), json!([0, 1])));
    assert_eq!(lines[0]["text"], "w0 w1 w2…");
    assert_eq!((lines[2]["i"].as_u64(), lines[2]["to"].as_u64()), (Some(40), Some(59)));
    assert_eq!(lines[1]["kw"], json!(["crimson", "foxes"]), "4+ letter words only (w20.. are 3): {r}");
    let w = s.execute("transcript.outline", json!({"start": t0 + 1.21})).unwrap();
    assert_eq!(w["lines"][0]["i"].as_u64(), Some(20), "windowed: {w}");
    let full = s.execute("transcript.read", json!({"times": false})).unwrap();
    assert!(r.to_string().len() < full.to_string().len(), "outline {} bytes vs read {}", r.to_string().len(), full.to_string().len());
}

/// A transcript saying "It costs five thousand dollars." in `language`.
fn import_numbers(s: &mut Session, item: ItemId, language: &str) {
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: language.into(), ..Default::default() };
    for (i, text) in ["It", "costs", "five", "thousand", "dollars."].into_iter().enumerate() {
        t.words.push(Word::new(text, sec(0.2 + i as f64 * 0.3), sec(0.45 + i as f64 * 0.3)));
    }
    s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
}

fn first_caption(s: &Session) -> String {
    s.active_sequence().unwrap().caption_tracks[0].captions[0].text.clone()
}

#[test]
fn create_captions_shows_numbers_in_english_only_and_can_turn_it_off() {
    let (mut s, item, _) = session();
    import_numbers(&mut s, item, "en");
    s.execute("transcript.createCaptions", json!({})).unwrap();
    assert_eq!(first_caption(&s), "It costs $5,000.");
    assert_eq!(s.project.transcripts[&item].words[2].text, "five", "the transcript is not changed");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("transcript.createCaptions", json!({"numbers": false, "cuts": false})).unwrap();
    assert_eq!(first_caption(&s), "It costs five thousand dollars.");

    let (mut s, item, _) = session();
    import_numbers(&mut s, item, "es");
    s.execute("transcript.createCaptions", json!({})).unwrap();
    assert_eq!(first_caption(&s), "It costs five thousand dollars.", "other languages are left alone");
}

#[test]
fn a_merged_number_is_one_caption_word_lit_as_one() {
    use assembly_captions::burn::{render_caption, render_caption_at};
    let (mut s, item, _) = session();
    import_numbers(&mut s, item, "en");
    s.execute("transcript.createCaptions", json!({"preset": "karaoke"})).unwrap();
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    let c = &t.captions[0];
    assert_eq!(c.text, "It costs $5,000.");
    // word k is the k-th token of the text: "five thousand dollars." is ONE word...
    let texts: Vec<&str> = c.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["It", "costs", "$5,000."]);
    assert!(!c.untimed);
    // ...timed from "five" (0.8 s) to the end of "dollars." (1.65 s); "It" starts at 0.2 s
    let rel = |x: Tick| (x - c.words[0].start).seconds();
    assert!((rel(c.words[2].start) - 0.6).abs() < 1e-4 && (rel(c.words[2].end) - 1.45).abs() < 1e-4, "{:?}", c.words[2]);
    // while "thousand" is spoken the whole number is the lit word, drawn like `<b>$5,000.</b>`
    let mid = c.words[2].start + Tick::from_seconds_f64(0.4);
    assert_eq!(c.active_word(mid), Some(2));
    let mut old = c.clone();
    old.text = "It costs <b>$5,000.</b>".into();
    old.words.clear();
    assert_eq!(render_caption_at(c, &t.style, Some(mid), 1080, 1920), render_caption(&old, &t.style, 1080, 1920));
}

/// A note names a moment: one search gives timeline seconds, source seconds and the clip; a moment cut
/// out of the sequence is still found in the footage (with an empty `timeline`).
#[test]
fn search_gives_source_time_and_finds_moments_cut_from_the_sequence() {
    let (mut s, _) = long_session();
    let r = s.execute("transcript.search", json!({"query": "crimson fox", "footage": true})).unwrap();
    let m = &r["matches"][0];
    assert!(m["src"].as_f64().is_some() && m["clip"].as_u64().is_some() && m["m"].as_u64().is_some(), "{r}");
    let f = &r["footage"][0];
    assert_eq!(f["src"], m["src"], "{r}");
    assert_eq!(f["timeline"][0], m["s"], "{r}");
    s.execute("sequence.cutList", json!({"remove": [{"from": m["from"], "to": m["to"]}]})).unwrap();
    let r = s.execute("transcript.search", json!({"query": "crimson fox"})).unwrap();
    assert_eq!(r["total"].as_u64(), Some(0), "{r}");
    let f = &r["footage"][0];
    assert!(f["text"].as_str().unwrap().contains("[crimson foxes.]"), "{r}");
    assert_eq!(f["timeline"], json!([]), "cut out: not on the timeline: {r}");
    assert!(s.execute("transcript.search", json!({"speaker": 0, "footage": true})).is_err(), "footage needs a query");
}

/// One call for a note: several phrasings at once (each match says which), source start AND end, and a
/// reworded phrase that nobody says word for word still finds the stretch (`close`), with its timeline place.
#[test]
fn search_takes_phrasings_and_finds_a_reworded_moment() {
    let (mut s, _) = long_session();
    let r = s.execute("transcript.search", json!({"query": ["purple wolves", "crimson fox"]})).unwrap();
    assert_eq!(r["total"].as_u64(), Some(1), "{r}");
    let m = &r["matches"][0];
    assert_eq!(m["q"], "crimson fox", "{r}");
    assert!(m["srcEnd"].as_f64().unwrap() > m["src"].as_f64().unwrap(), "{r}");
    assert!(r.get("footage").is_none(), "found on the timeline: no footage list: {r}");
    assert!(r.get("paramWarnings").is_none(), "a list of phrasings is documented: {r}");
    // nobody says "crimson little foxes"; the closest stretch says crimson + foxes
    let r = s.execute("transcript.search", json!({"query": "crimson little foxes"})).unwrap();
    assert_eq!(r["total"].as_u64(), Some(0), "{r}");
    let f = &r["footage"][0];
    assert_eq!(f["close"], true, "{r}");
    assert!(f["text"].as_str().unwrap().contains("[crimson foxes.]"), "{r}");
    assert!(f["timeline"][0].as_f64().is_some(), "on the cut: {r}");
    // an exact footage hit is never mixed with close ones; one word has no close form
    let r = s.execute("transcript.search", json!({"query": "zebra"})).unwrap();
    assert_eq!(r["footage"], json!([]), "{r}");
    assert!(s.execute("transcript.search", json!({"query": [1, 2]})).is_err());
    assert!(s.execute("transcript.search", json!({"query": vec!["a"; 11]})).is_err());
}
