//! Cut list, cut check and the report after a change (`edit_apply`, `cut_check`).

use std::path::Path;
use std::sync::Arc;

use assembly_media::DemoScene;
use assembly_project::{ItemId, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

use crate::Session;
use crate::cut_check::{self, Scope};
use crate::edit_apply::{self, Opts};
use crate::media_test_util::{make_movie, session_with, tmp_dir};

const SR: u32 = 16_000;
/// Words of the test recording: (text, start, end) seconds; quiet between them.
const WORDS: &[(&str, f64, f64)] = &[
    ("one", 0.50, 0.90),
    ("two", 1.30, 1.70),
    ("three", 2.10, 2.50),
    ("four.", 2.90, 3.30),
    ("five", 3.70, 4.10),
    ("six", 4.50, 4.90),
    ("seven", 5.30, 5.70),
    ("eight.", 6.10, 6.50),
];

/// An 8 s mono recording: a voiced tone (no hiss) during each word, a quiet floor between them.
fn talk_wav(dir: &Path) -> std::path::PathBuf {
    let n = (8.0 * f64::from(SR)) as usize;
    let mut x = vec![0f32; n];
    let mut seed = 1u32;
    for (i, v) in x.iter_mut().enumerate() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
        let t = i as f64 / f64::from(SR);
        let word = WORDS.iter().any(|w| t >= w.1 && t < w.2);
        let tone = if word { 0.3 * ((t * 220.0 * std::f64::consts::TAU).sin() + 0.5 * (t * 440.0 * std::f64::consts::TAU).sin()) as f32 } else { 0.0 };
        *v = tone + 0.002 * noise;
    }
    let p = dir.join("talk.wav");
    assembly_testkit::wav::write_f32(&p, &[&x], SR).unwrap();
    p
}

/// A session with the recording imported (with its transcript) and an audio-only sequence of
/// `pieces` = (source in, source out) placed back to back on A1.
fn talk_session(pieces: &[(f64, f64)]) -> (Session, ItemId, ItemId) {
    let dir = tmp_dir("apply-talk");
    let wav = talk_wav(&dir);
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [wav.to_string_lossy()]})).unwrap();
    let item = ItemId(r["items"][0].as_u64().unwrap());
    let words: Vec<_> = WORDS.iter().map(|(t, a, b)| json!({"word": t, "start": a, "end": b})).collect();
    s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": words}})).unwrap();
    let mut p = (*s.project).clone();
    let rate = FrameRate::FPS_24;
    let seq = p.new_sequence("Talk", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
    let mut at = Tick::ZERO;
    for &(a, b) in pieces {
        let r = TimeRange::from_bounds(Tick::from_seconds_f64(a), Tick::from_seconds_f64(b));
        let c = p.make_track_item(item, TrackKind::Audio, at, r, rate).unwrap();
        at += c.duration;
        p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(c);
    }
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    (s, item, seq)
}

/// Two 1 s movies back to back (video with linked audio on V1/A1).
fn movie_session() -> (Session, Vec<ItemId>, ItemId, std::path::PathBuf) {
    let dir = tmp_dir("apply-movie");
    let (a, b) = (dir.join("a.mov"), dir.join("b.mov"));
    make_movie(&a, DemoScene::Aurora, 64, 36, 24);
    make_movie(&b, DemoScene::Dunes, 64, 36, 24);
    let (mut s, items, seq) = session_with(&[&a, &b]);
    // link each video clip to its audio clip, as imports do
    let q = Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap();
    for i in 0..2 {
        q.video_tracks[0].items[i].link = Some(100 + i as u64);
        q.audio_tracks[0].items[i].link = Some(100 + i as u64);
    }
    s.prefs.media.approved_import_folders.push(std::fs::canonicalize(&dir).unwrap().to_string_lossy().into_owned());
    (s, items, seq, std::fs::canonicalize(&dir).unwrap())
}

#[test]
fn cut_list_rows_and_sped_up_muted_clips_stay_visible() {
    let (mut s, _items, seq, _dir) = movie_session();
    let l = cut_check::cut_list(&s.project, seq).unwrap();
    let rows = l.to_json()["segments"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 2, "linked audio is folded into its video row: {rows:?}");
    assert_eq!((rows[0]["source"].as_str(), rows[0]["track"].as_str(), rows[0]["audio"].as_bool()), (Some("a.mov"), Some("V1"), Some(true)));
    assert_eq!(rows[1]["start_s"], 1.0);
    // the second clip sped up 8x with its sound removed: still a sped clip, never `audio: false`
    let p = Arc::make_mut(&mut s.project);
    let q = p.sequence_mut(seq).unwrap();
    q.audio_tracks[0].items.remove(1);
    let v = &mut q.video_tracks[0].items[1];
    v.speed = 8.0;
    v.duration = Tick::from_seconds_f64(0.125);
    let rows = cut_check::cut_list(&s.project, seq).unwrap().to_json()["segments"].as_array().unwrap().clone();
    assert_eq!(rows[1]["speed"], 8.0, "{rows:?}");
    assert!(rows[1].get("audio").is_none(), "a sped muted clip has no audio flag: {}", rows[1]);
    assert_eq!(rows[1]["out_s"], 1.0, "8x over 0.125 s covers the whole second");
}

/// Fast run-on speech: "said" ends at 1.85 s and "so" starts at 1.87 s (a 20 ms dip), but the transcript puts the
/// edge at 1.98 s; "well" after a pause. An audio-only sequence of `pieces` (source in, source out) on A1.
fn run_on_session(pieces: &[(f64, f64)]) -> (Session, ItemId) {
    let dir = tmp_dir("apply-run-on");
    let n = (4.0 * f64::from(SR)) as usize;
    let sound = [(0.5, 0.9), (1.0, 1.85), (1.87, 2.3), (3.0, 3.4)];
    let mut seed = 1u32;
    let x: Vec<f32> = (0..n)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
            let t = i as f64 / f64::from(SR);
            let word = sound.iter().any(|w| t >= w.0 && t < w.1);
            let tone = if word { 0.3 * ((t * 220.0 * std::f64::consts::TAU).sin() + 0.5 * (t * 440.0 * std::f64::consts::TAU).sin()) as f32 } else { 0.0 };
            tone + 0.002 * noise
        })
        .collect();
    let wav = dir.join("run-on.wav");
    assembly_testkit::wav::write_f32(&wav, &[&x], SR).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [wav.to_string_lossy()]})).unwrap();
    let item = ItemId(r["items"][0].as_u64().unwrap());
    let words = json!([{"word": "and", "start": 0.5, "end": 0.9}, {"word": "said.", "start": 1.0, "end": 1.98},
        {"word": "so", "start": 1.98, "end": 2.3}, {"word": "well", "start": 3.0, "end": 3.4}]);
    s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": words}})).unwrap();
    let mut p = (*s.project).clone();
    let rate = FrameRate::FPS_24;
    let seq = p.new_sequence("Talk", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
    let mut at = Tick::ZERO;
    for &(a, b) in pieces {
        let c = p.make_track_item(item, TrackKind::Audio, at, TimeRange::from_bounds(Tick::from_seconds_f64(a), Tick::from_seconds_f64(b)), rate).unwrap();
        at += c.duration;
        p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(c);
    }
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    (s, seq)
}

#[test]
fn a_cut_in_the_real_gap_before_a_late_word_edge_is_not_a_word_cut() {
    // out at the end of the dip, 0.11 s before the transcript's (late) end of "said."
    let (s, seq) = run_on_session(&[(0.3, 1.87), (2.9, 3.6)]);
    let l = cut_check::cut_list(&s.project, seq).unwrap();
    let (_, issues) = cut_check::check(&s, seq, &l.segs, &Scope { cuts_only: true, ..Default::default() });
    assert!(issues.iter().all(|i| !i.word_cut), "{issues:?}");
    // inside the sound of "said.": still a word cut
    let (s, seq) = run_on_session(&[(0.3, 1.6), (2.9, 3.6)]);
    let l = cut_check::cut_list(&s.project, seq).unwrap();
    let (_, issues) = cut_check::check(&s, seq, &l.segs, &Scope { cuts_only: true, ..Default::default() });
    assert!(issues.iter().any(|i| i.word_cut && i.msg.contains("mid-word")), "{issues:?}");
}

#[test]
fn check_finds_word_cuts_black_and_slivers() {
    // the first piece ends inside "three" (2.10-2.50): a word cut mid-word
    let (s, _item, seq) = talk_session(&[(0.3, 2.3), (3.5, 6.8)]);
    let l = cut_check::cut_list(&s.project, seq).unwrap();
    let (info, issues) = cut_check::check(&s, seq, &l.segs, &Scope::default());
    assert_eq!(info.joins, 1, "{issues:?}");
    let join = issues.iter().find(|i| i.kind == "join").expect("the join is reported");
    assert!(join.word_cut && join.msg.contains("cuts \"three\" mid-word"), "{join:?}");
    // a clean join between words: nothing about words
    let (s, _item, seq) = talk_session(&[(0.3, 1.0), (2.9, 6.8)]);
    let l = cut_check::cut_list(&s.project, seq).unwrap();
    let (_, issues) = cut_check::check(&s, seq, &l.segs, &Scope { cuts_only: true, ..Default::default() });
    assert!(issues.iter().all(|i| !i.word_cut), "{issues:?}");
    // black between pieces and a sliver on the picture
    let (mut s, _items, seq, _dir) = movie_session();
    let p = Arc::make_mut(&mut s.project);
    let q = p.sequence_mut(seq).unwrap();
    q.video_tracks[0].items[1].start = Tick::from_seconds_f64(0.6);
    q.video_tracks[0].items[0].duration = Tick::from_seconds_f64(0.05);
    let l = cut_check::cut_list(&s.project, seq).unwrap();
    let st = cut_check::structure_issues(&s, &s.project, seq, &l.segs);
    assert!(st.iter().any(|i| i.msg.contains("of black")), "{st:?}");
    assert!(st.iter().any(|i| i.msg.contains("sliver of a.mov")), "{st:?}");
}

#[test]
fn cut_check_command_is_a_full_audit() {
    let (mut s, _item, _seq) = talk_session(&[(0.3, 2.3), (3.5, 6.8)]);
    let r = s.execute("sequence.cutCheck", json!({})).unwrap();
    assert_eq!(r["badJoins"], 1, "{r}");
    assert!(r["verdict"].as_str().unwrap().contains("1 join"), "{r}");
    assert!(r["issues"][0].as_str().unwrap().contains("mid-word"), "{r}");
}

#[test]
fn report_says_what_changed_and_only_new_problems() {
    let (mut s, item, seq) = talk_session(&[(0.3, 3.5), (3.5, 6.8)]);
    let out = tmp_dir("apply-out");
    s.prefs.media.approved_import_folders.push(std::fs::canonicalize(&out).unwrap().to_string_lossy().into_owned());
    let out = std::fs::canonicalize(&out).unwrap();
    let opts = Opts { out: Some(out.join("out")), sequence: None };
    // no change: the cut list is written, nothing removed, no problems
    let b = edit_apply::before(&s);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("no change to what is heard"), "{lines}");
    assert!(lines.contains("check: no new problems"), "{lines}");
    let cut: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("out/cutlist.json")).unwrap()).unwrap();
    assert_eq!(cut["segments"].as_array().unwrap().len(), 2);
    let d: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("out/deliverable.json")).unwrap()).unwrap();
    assert_eq!((d["width"].as_u64(), d["duration_s"].as_f64()), (Some(64), Some(6.5)));
    // the change: the first piece now ends inside "three", the rest slides left
    let b = edit_apply::before(&s);
    let p = Arc::make_mut(&mut s.project);
    let q = p.sequence_mut(seq).unwrap();
    q.audio_tracks[0].items[0].duration = Tick::from_seconds_f64(1.9);
    q.audio_tracks[0].items[1].start = Tick::from_seconds_f64(1.9);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("length 0:06.50 -> 0:05.20 (-1.3 s)"), "{lines}");
    assert!(lines.contains("- removed talk.wav 2.20-3.50") && lines.contains("\"three four.\""), "{lines}");
    assert!(lines.contains("join now: \"one two\" | \"five six seven eight.\""), "what the join says now: {lines}");
    assert!(lines.contains("check: 1 new problem(s)") && lines.contains("cuts \"three\" mid-word"), "{lines}");
    assert!(!lines.contains("breathing room") && !lines.contains("click"), "only word cuts are reported: {lines}");
    // the same cut again: the join is old now, so nothing new is reported
    let b = edit_apply::before(&s);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("check: no new problems"), "an old problem is not reported again: {lines}");
    let _ = item;
}

#[test]
fn report_re_renders_only_changed_stills() {
    let (mut s, _items, seq, dir) = movie_session();
    let stills = dir.join("stills");
    s.execute("file.exportStills", json!({"times": [0.5, 1.5], "dir": stills.to_string_lossy(), "pattern": "t{s:05.1f}.png", "sheet": false})).unwrap();
    assert!(stills.join("t000.5.png").exists() && stills.join("t001.5.png").exists());
    let opts = Opts { out: None, sequence: Some(seq) };
    let b = edit_apply::before(&s);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("stills: none changed (2 kept)"), "{lines}");
    // the second clip shows a later frame: only the still at 1.5 s changes
    let b = edit_apply::before(&s);
    let p = Arc::make_mut(&mut s.project);
    p.sequence_mut(seq).unwrap().video_tracks[0].items[1].source_in = Tick::from_seconds_f64(0.25);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("stills: re-rendered 1 of 2 (1.5)"), "{lines}");
    // a missing still is rendered again
    std::fs::remove_file(stills.join("t000.5.png")).unwrap();
    let b = edit_apply::before(&s);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("stills: re-rendered 1 of 2 (0.5)") && stills.join("t000.5.png").exists(), "{lines}");
    // a graphic's text lives outside its item: a spelling fix in it is a changed still too (was "none changed")
    let b = edit_apply::before(&s);
    s.execute("graphics.make.title", json!({"title": "Part two", "look": "Clean", "at": "start"})).unwrap();
    edit_apply::report(&mut s, &b, &opts).unwrap();
    let b = edit_apply::before(&s);
    s.execute("text.replace", json!({"find": "two", "with": "three", "in": "graphics"})).unwrap();
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("stills: re-rendered") && lines.contains("(0.5"), "{lines}");
}

/// `edit.apply` (the control port, MCP and Chat): every line runs as its own call, the whole change is
/// one Undo step, the reply carries the same report as the CLI's `apply`, and a failing line or a typo'd
/// key changes nothing.
#[test]
fn apply_command_is_one_change_with_the_report() {
    let (mut s, _item, _seq) = talk_session(&[(0.3, 3.5), (3.5, 6.8)]);
    let undo = s.history.undo.len();
    let r = s
        .execute(
            "edit.apply",
            json!({"lines": [["sequence.rippleDelete", {"from": 1.0, "to": 1.5, "snap": false}], {"id": "sequence.rippleDelete", "params": {"from": 3.0, "to": 3.5, "snap": false}}]}),
        )
        .unwrap();
    let text = r["text"].as_str().unwrap();
    assert_eq!((r["applied"].as_u64(), r["saved"].as_bool()), (Some(2), Some(false)), "{r}");
    assert!(text.contains("length 0:06.50 -> 0:05.50 (-1.0 s)") && text.contains("- removed talk.wav"), "{text}");
    assert!(text.contains("check: "), "{text}");
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo step for the whole change");
    assert!(
        s.project.agent_calls.contains_key("sequence.rippleDelete") && !s.project.agent_calls.contains_key("edit.apply"),
        "lines are remembered, not the apply"
    );
    // a failing second line: the first is undone too, nothing changes
    let (project, undo) = (s.project.clone(), s.history.undo.len());
    let e = s
        .execute(
            "edit.apply",
            json!({"lines": [["sequence.rippleDelete", {"from": 0.5, "to": 1.0, "snap": false}], ["clip.rename", {"item": 999_999, "name": "x"}]]}),
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("line 2 `clip.rename` failed") && e.contains("params it takes") && e.contains("nothing changed"), "{e}");
    assert_eq!(
        cut_check::cut_list(&s.project, s.state.active_sequence.unwrap()).unwrap().duration,
        cut_check::cut_list(&project, s.state.active_sequence.unwrap()).unwrap().duration
    );
    assert_eq!(s.history.undo.len(), undo);
    // a typo'd key is refused before anything runs
    let e = s.execute("edit.apply", json!({"lines": [["sequence.rippleDelete", {"form": 0.5, "to": 1.0}]]})).unwrap_err().to_string();
    assert!(e.contains("line 1") && e.contains("did you mean `from`"), "{e}");
    assert_eq!(s.history.undo.len(), undo);
    let e = s.execute("edit.apply", json!({"lines": [["no.such", {}]]})).unwrap_err().to_string();
    assert!(e.contains("no command `no.such`"), "{e}");
}

/// Every save writes the project note next to the project (the app, the control port, MCP, Chat), and
/// `edit.apply {save: true}` saves after a change that worked.
#[test]
fn saving_writes_the_project_note_and_apply_can_save() {
    let (mut s, _item, _seq) = talk_session(&[(0.3, 3.5), (3.5, 6.8)]);
    let e = s.execute("edit.apply", json!({"lines": [["sequence.rippleDelete", {"from": 1.0, "to": 1.5}]], "save": true})).unwrap_err().to_string();
    assert!(e.contains("never saved"), "{e}");
    let dir = std::fs::canonicalize(tmp_dir("apply-save")).unwrap();
    let path = dir.join("p.assembly");
    s.execute("file.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
    let note = dir.join("p.assembly.md");
    assert!(std::fs::read_to_string(&note).unwrap().contains("project note"), "Save As writes the note");
    let r = s.execute("edit.apply", json!({"lines": [["sequence.rippleDelete", {"from": 1.0, "to": 1.5, "snap": false}]], "save": true})).unwrap();
    assert_eq!(r["saved"], true, "{r}");
    assert!(!s.is_dirty());
    let md = std::fs::read_to_string(&note).unwrap();
    assert!(md.contains(r#"["sequence.rippleDelete",{"#) && md.contains("edit.apply"), "the line is the example: {md}");
    // saving, undo and history are not examples (an agent driving the app sends them too)
    for id in ["edit.apply", "file.save", "edit.undo", "history.list"] {
        assert!(!crate::project_note::remember_call(&mut s, id, &json!({})) && !s.project.agent_calls.contains_key(id), "{id}");
    }
}

/// A short shortened by moving its end earlier loses its last line, usually the payoff. The report
/// says so plainly, with the words that went, on each piece of a review timeline (pieces apart by
/// black); cutting from the middle or the start, or a piece left alone, says nothing.
#[test]
fn report_says_when_a_change_cuts_a_pieces_ending() {
    // two pieces with black between them, like shorts on a review timeline: 0-3.2 s and 5.0-8.3 s
    let (mut s, _item, seq) = talk_session(&[(0.3, 3.5), (3.5, 6.8)]);
    Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap().audio_tracks[0].items[1].start = Tick::from_seconds_f64(5.0);
    let opts = Opts { out: None, sequence: Some(seq) };
    // cut from the middle of the second piece ("six"): its ending stays, nothing said about endings
    let b = edit_apply::before(&s);
    let p = Arc::make_mut(&mut s.project);
    let q = p.sequence_mut(seq).unwrap();
    let c = q.audio_tracks[0].items[1].clone();
    let mut tail = c.clone();
    q.audio_tracks[0].items[1].duration = Tick::from_seconds_f64(4.3 - 3.5); // "five" only
    tail.start = Tick::from_seconds_f64(5.8);
    tail.source_in = Tick::from_seconds_f64(5.1);
    tail.duration = Tick::from_seconds_f64(6.8 - 5.1); // "seven eight."
    q.audio_tracks[0].items.push(tail);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("- removed talk.wav 4.30-5.10"), "{lines}");
    assert!(!lines.contains("ending"), "a middle cut keeps the ending: {lines}");
    // the first piece now ends after "two" (a clean cut in the pause): its last line "three four." is gone
    let b = edit_apply::before(&s);
    let p = Arc::make_mut(&mut s.project);
    p.sequence_mut(seq).unwrap().audio_tracks[0].items[0].duration = Tick::from_seconds_f64(2.0 - 0.3);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(!lines.contains("check: no new problems"), "{lines}");
    assert!(lines.contains("ending") && lines.contains("no longer ends on") && lines.contains("\"three four.\""), "{lines}");
    assert!(lines.contains("sequence.tighten"), "says how to shorten without losing the ending: {lines}");
    assert!(!lines.contains("mid-word"), "a clean cut: {lines}");
    // the second piece is untouched by that change: only one ending reported, at the first piece
    assert_eq!(lines.matches("no longer ends on").count(), 1, "{lines}");
    // cutting the start of a piece is not an ending cut
    let b = edit_apply::before(&s);
    let p = Arc::make_mut(&mut s.project);
    let c = &mut p.sequence_mut(seq).unwrap().audio_tracks[0].items[0];
    c.source_in = Tick::from_seconds_f64(1.1);
    c.duration = Tick::from_seconds_f64(2.0 - 1.1);
    let lines = edit_apply::report(&mut s, &b, &opts).unwrap().join("\n");
    assert!(lines.contains("- removed talk.wav 0.30-1.10") && !lines.contains("ending"), "{lines}");
}

/// `file.exportStills {pastEnd, changed, cutlist}`: a fixed set of deliverable stills is complete even when
/// the cut is shorter than the asked times, a repeat call re-renders only stills whose picture changed, and
/// the cut list + deliverable facts are written in the same call; the reply reads the files back.
#[test]
fn stills_past_the_end_changed_only_and_cut_list_in_one_call() {
    let (mut s, _items, seq, dir) = movie_session();
    let (stills, out) = (dir.join("deliver/stills"), dir.join("deliver"));
    let req = json!({"times": [0.5, 1.5, 9.0], "dir": stills.to_string_lossy(), "pattern": "t{s:05.1f}.png", "sheet": false, "pastEnd": "last", "cutlist": out.to_string_lossy()});
    let r = s.execute("file.exportStills", req.clone()).unwrap();
    assert!(stills.join("t009.0.png").exists(), "a time past the end gets the last frame under its name: {r}");
    assert!(r["pastEnd"].as_str().unwrap().contains("9.00s"), "{r}");
    let files = r["files"].as_str().unwrap();
    assert!(files.starts_with("3 PNGs on disk, each 64x36: t000.5.png, t001.5.png, t009.0.png"), "{files}");
    let cut: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("cutlist.json")).unwrap()).unwrap();
    assert_eq!(cut["segments"].as_array().unwrap().len(), 2, "{cut}");
    let facts: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("deliverable.json")).unwrap()).unwrap();
    assert_eq!((facts["width"].as_u64(), facts["duration_s"].as_f64()), (Some(64), Some(2.0)), "{facts}");
    assert!(r["cutlist"].as_str().unwrap().contains("2 pieces"), "{r}");
    // the default still skips a time past the end, and says how to get it
    let skip = s.execute("file.exportStills", json!({"times": [9.0], "dir": dir.join("skip").to_string_lossy(), "sheet": false, "pattern": "x{s}.png"}));
    assert!(skip.is_err_and(|e| e.to_string().contains("pastEnd")), "every time past the end is an error that names pastEnd");
    // nothing changed: every still is kept
    let mut again = req.clone();
    again["changed"] = json!(true);
    let r = s.execute("file.exportStills", again.clone()).unwrap();
    assert!(r["unchanged"].as_str().unwrap().starts_with("3 kept"), "{r}");
    // the second clip shows a later frame: 1.5 s and the last frame (9.0, inside that clip) change, 0.5 is kept
    Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap().video_tracks[0].items[1].source_in = Tick::from_seconds_f64(0.25);
    let r = s.execute("file.exportStills", again.clone()).unwrap();
    assert!(r["unchanged"].as_str().unwrap().starts_with("1 kept (picture unchanged): 0.5"), "{r}");
    assert_eq!(r["stills"].as_array().unwrap().len(), 2, "{r}");
    // a still that is not from file.exportStills (no picture note in the file) is always rendered
    std::fs::write(stills.join("t000.5.png"), b"not a png").unwrap();
    let r = s.execute("file.exportStills", again).unwrap();
    assert!(r["unchanged"].as_str().unwrap().starts_with("2 kept"), "{r}");
    assert!(image::open(stills.join("t000.5.png")).is_ok());
}

/// Two camera pieces shown side by side (cropped, as `multicam.setLayout` splits) are marked
/// `layout: "side_by_side"` in the cut list; a B-roll piece over the same span without a crop is not.
#[test]
fn cut_list_marks_side_by_side_pairs() {
    let (mut s, _items, seq, _dir) = movie_session();
    let p = Arc::make_mut(&mut s.project);
    let q = p.sequence_mut(seq).unwrap();
    let mut top = q.video_tracks[0].items[0].clone();
    top.id = assembly_project::ClipId(999);
    top.link = None;
    q.video_tracks.push(assembly_project::Track::new(assembly_project::TrackId(998), TrackKind::Video, "V2".into()));
    q.video_tracks[1].items.push(top);
    let rows = cut_check::cut_list(&s.project, seq).unwrap().to_json()["segments"].as_array().unwrap().clone();
    assert!(rows.iter().all(|r| r.get("layout").is_none()), "same span, full frame: B-roll, not side by side: {rows:?}");
    let p = Arc::make_mut(&mut s.project);
    let q = p.sequence_mut(seq).unwrap();
    for t in 0..2 {
        crate::multicam_auto::lay_out(&mut q.video_tracks[t].items[0], t == 0, false, (64.0, 36.0));
    }
    let rows = cut_check::cut_list(&s.project, seq).unwrap().to_json()["segments"].as_array().unwrap().clone();
    let marked: Vec<&str> = rows.iter().filter_map(|r| r["layout"].as_str()).collect();
    assert_eq!(marked, ["side_by_side", "side_by_side"], "{rows:?}");
}

// ------------------------------------------------------------------ cutCheck agrees with the builders (round 2, 2026-12-02)

/// A recording of `sound` = (start, end, amplitude) tones over a quiet floor, with transcript `words`, and an
/// audio-only sequence of `pieces` (source in, source out) back to back.
fn sound_session(sound: &[(f64, f64, f32)], words: &[(&str, f64, f64)], pieces: &[(f64, f64)]) -> (Session, ItemId, ItemId) {
    let dir = tmp_dir("cutcheck-sound");
    let n = (sound.iter().fold(8.0f64, |m, w| m.max(w.1)) * f64::from(SR)) as usize;
    let mut seed = 5u32;
    let x: Vec<f32> = (0..n)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
            let t = i as f64 / f64::from(SR);
            let a = sound.iter().find(|w| t >= w.0 && t < w.1).map_or(0.0, |w| w.2);
            a * ((t * 220.0 * std::f64::consts::TAU).sin() + 0.5 * (t * 440.0 * std::f64::consts::TAU).sin()) as f32 + 0.002 * noise
        })
        .collect();
    let wav = dir.join("sound.wav");
    assembly_testkit::wav::write_f32(&wav, &[&x], SR).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [wav.to_string_lossy()]})).unwrap();
    let item = ItemId(r["items"][0].as_u64().unwrap());
    let w: Vec<_> = words.iter().map(|(t, a, b)| json!({"word": t, "start": a, "end": b})).collect();
    s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": w}})).unwrap();
    // the sound analysis the builders use (tests have no cache folder: keep it for this session's checks)
    let media = crate::transcript::media_item(&s, item).unwrap();
    let an = crate::audio_analysis::for_item(&s, item).expect("analysed");
    crate::audio_analysis::TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, an));
    let mut p = (*s.project).clone();
    let rate = FrameRate::FPS_24;
    let seq = p.new_sequence("Talk", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
    let mut at = Tick::ZERO;
    for &(a, b) in pieces {
        let c = p.make_track_item(item, TrackKind::Audio, at, TimeRange::from_bounds(Tick::from_seconds_f64(a), Tick::from_seconds_f64(b)), rate).unwrap();
        at += c.duration;
        p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(c);
    }
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    (s, item, seq)
}

#[test]
fn cut_check_reads_word_cuts_at_the_measured_onset_like_qc_review() {
    // gym p1: "starts mid-word" on a join the builder put right at the next word's measured onset (its transcript
    // start runs early); the scorer found no chopped word. "two" sounds from 1.30, its transcript says 1.15.
    let sound = [(0.5, 0.9, 0.3), (1.3, 1.7, 0.3), (2.1, 2.5, 0.3)];
    let words = [("one", 0.5, 0.9), ("two", 1.15, 1.7), ("three", 2.1, 2.5)];
    let (mut s, _, _) = sound_session(&sound, &words, &[(0.3, 0.95), (1.3, 2.6)]);
    let r = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    assert!(!r.to_string().contains("mid-word") && !r.to_string().contains("cut off"), "{r}");
    // a real cut into the sound of "two" is still flagged
    let (mut s, _, _) = sound_session(&sound, &words, &[(0.3, 0.95), (1.5, 2.6)]);
    let r = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    assert!(r.to_string().contains("mid-word \\\"two\\\""), "{r}");
}

#[test]
fn cut_check_dead_air_is_a_measured_pause_and_fused_fillers_are_kept_on_purpose() {
    // "one" | 1.6 s transcript gap: 0.5 s quiet, a breath, 0.6 s quiet (no pause over 1 s: not dead air) | "two" |
    // 1.1 s of silence (dead air) | "um" | "three"
    let sound = [(0.5, 0.9, 0.3), (1.4, 1.9, 0.01), (2.5, 2.9, 0.3), (4.0, 4.3, 0.3), (4.6, 5.0, 0.3)];
    let words = [("one", 0.5, 0.9), ("two", 2.5, 2.9), ("um", 4.0, 4.3), ("three", 4.6, 5.0)];
    let (mut s, item, _) = sound_session(&sound, &words, &[(0.3, 5.2)]);
    let r = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    let dead: Vec<&str> = r["issues"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|i| i.contains("dead air")).collect();
    assert_eq!(dead.len(), 1, "only the silent gap: {r}");
    assert!(dead[0].contains("source 2.9") || dead[0].contains("source 3.0"), "{r}");
    // a filler the analysis can cut cleanly is flagged; one fused to the next word (no clean cut) is kept on purpose
    assert_eq!(r["fillers"], 1, "{r}");
    let media = crate::transcript::media_item(&s, item).unwrap();
    let mut a = (*crate::audio_analysis::cached_for_item(&s, item).expect("analysed")).clone();
    a.filler_cuts = vec![crate::audio_analysis::FillerCut { text: "um".into(), start: 4.0, end: 4.3, keep: "glued to a word".into(), ..Default::default() }];
    crate::audio_analysis::TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, Arc::new(a)));
    let r = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    assert_eq!(r["fillers"], 0, "{r}");
    assert!(r["fillersKept"].as_str().is_some_and(|k| k.starts_with("1,")), "{r}");
}

#[test]
fn cut_pauses_reports_the_longest_pause_heard_not_the_transcript_gap() {
    // combo-1 shorts rev3: a 1.6 s transcript gap that has speech/room sound in it (1.3-2.1) is no pause to cut;
    // the reply named it as "longest pause now" and the agent hunted it. Heard: about 0.37 s of quiet on each side.
    let sound = [(0.5, 0.9, 0.3), (1.3, 2.1, 0.3), (2.5, 2.9, 0.3), (4.0, 4.3, 0.3), (4.6, 5.0, 0.3)];
    let words = [("one", 0.5, 0.9), ("two", 2.5, 2.9), ("three", 4.0, 4.3), ("four", 4.6, 5.0)];
    let (mut s, _, _) = sound_session(&sound, &words, &[(0.3, 3.1)]);
    let r = s.execute("cut", json!({"pauses": 0.5})).unwrap();
    let line = r["longest"].as_str().unwrap_or_default().to_string();
    assert!(line.starts_with("longest pause now"), "{r}");
    let gap: f64 = line.split_whitespace().nth(3).and_then(|x| x.parse().ok()).unwrap_or(9.0);
    assert!((0.3..0.45).contains(&gap), "the heard pause (0.37 s), not the 1.6 s transcript gap: {line}");
    assert!(line.ends_with("; nothing left to shorten under this rule"), "{line}");
    // final test 12-14 (lane F3): the gap the sound fills is said, whole, with the call that takes it out
    let held = r["relay"][0].as_str().unwrap_or_default();
    assert!(held.starts_with("1 word gap(s) over 0.5 s hold sound (not pauses): ") && held.contains("cut remove=[{\"from\":"), "{r}");
}

#[test]
fn a_join_the_cut_audit_finds_with_no_breathing_room_says_so_in_the_join_report() {
    // final test 12-14 (QUALITY Q3): `cut.report` said "18/18 ok" while sequence.cutCheck flagged 4 joins "no
    // breathing room". One verdict: the join line says TIGHT exactly where the audit does.
    let sound = [(0.5, 0.9, 0.3), (1.3, 1.6, 0.3), (2.5, 2.9, 0.3), (3.6, 4.0, 0.3)];
    let words = [("It", 0.5, 0.9), ("ends.", 1.3, 1.6), ("Then", 2.5, 2.9), ("more.", 3.6, 4.0)];
    let (mut s, _, _) = sound_session(&sound, &words, &[(0.3, 0.92), (2.48, 4.3)]);
    let audit = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    let n = audit["issues"].as_array().unwrap().iter().filter(|i| i.as_str().unwrap_or("").contains("no breathing room")).count();
    let rep = s.execute("cut.report", json!({"full": true})).unwrap();
    let rep = rep.get("joins").cloned().unwrap_or(rep);
    let tight: Vec<&str> = rep["lines"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|l| l.contains("TIGHT: no breathing room")).collect();
    assert!(n >= 1, "{audit}");
    assert_eq!(tight.len(), n, "{rep} {audit}");
    assert_eq!(rep["tight"].as_u64(), Some(n as u64), "{rep}");
    assert!(tight[0].contains("out=\"It ends.\""), "the sentence end on the left as the option: {rep}");
}

/// docs questions 12-27: `check` offered `pause=0.22` at a tight join; taken, the join came out ROUGH (its in landed in
/// the sound before the quiet). Every pause the report offers leaves the join clean.
#[test]
fn a_pause_offered_at_a_tight_join_never_makes_it_rough() {
    let mut offered = 0;
    for k in 0..16 {
        // "then" has a quiet before it that ends in the word before, at 2.20-2.35 (between whole frames too)
        let e = 2.2 + f64::from(k) * 0.01;
        let sound = [(0.5, 0.9, 0.3), (0.94, 1.6, 0.3), (1.7, e, 0.3), (2.5, 2.9, 0.3), (3.2, 4.0, 0.3)];
        let words = [("It", 0.5, 0.9), ("goes", 0.94, 1.6), ("and", 1.7, e), ("then", 2.5, 2.9), ("more", 3.2, 4.0)];
        let (mut s, _, _) = sound_session(&sound, &words, &[(0.3, 0.92), (2.48, 4.3)]);
        let rep = s.execute("cut.report", json!({})).unwrap().to_string();
        let Some(p) = rep.split("pause=").nth(1).and_then(|x| x.split(' ').next()).and_then(|x| x.parse::<f64>().ok()) else { continue };
        offered += 1;
        let r = s.execute("cut.join", json!({"join": 1, "pause": p})).unwrap();
        let line = r["line"].as_str().unwrap_or_default();
        assert!(!line.contains("ROUGH") && line.contains("clean"), "quiet from {e:.2}: pause={p}: {r}");
    }
    assert!(offered >= 8, "a pause is still offered where there is room: {offered} of 16");
}

#[test]
fn a_tight_join_with_no_quiet_to_add_is_a_fact_not_a_warning() {
    // confirm run 12-14 (n3 next day): TIGHT lines with no option sent agents re-timing joins (`pause=` answered
    // "pause 0.00 s ... set by you"). With nothing that adds room it is said once as a fact, not counted, not checked.
    let sound = [(0.5, 0.9, 0.3), (0.94, 1.6, 0.3), (2.0, 2.46, 0.3), (2.5, 2.9, 0.3), (3.6, 4.0, 0.3)];
    let words = [("It", 0.5, 0.9), ("goes", 0.94, 1.6), ("and", 2.0, 2.46), ("then", 2.5, 2.9), ("more", 3.6, 4.0)];
    let (mut s, _, _) = sound_session(&sound, &words, &[(0.3, 0.92), (2.48, 4.3)]);
    let audit = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    assert!(audit.to_string().contains("no breathing room"), "the audit still flags it (unchanged): {audit}");
    let rep = s.execute("cut.report", json!({})).unwrap();
    let rep = rep.get("joins").cloned().unwrap_or(rep);
    assert!(!rep.to_string().contains("TIGHT") && rep.get("tight").is_none(), "{rep}");
    assert_eq!(rep["noRoom"], json!("join 1: tight (no quiet to add here)"), "{rep}");
    assert_eq!(rep["ok"], json!(1), "{rep}");
    let full = s.execute("cut.report", json!({"full": true})).unwrap().to_string();
    assert!(full.contains("tight (no quiet to add here)  ok") && !full.contains("noRoom"), "{full}");
    let chk = s.execute("qc.physics", json!({})).unwrap();
    assert!(!chk.to_string().contains("tight") && !chk.to_string().contains("TIGHT"), "{chk}");
    // a pause there cannot add air: one line says so and why
    let r = s.execute("cut.join", json!({"join": 1, "pause": 0.3})).unwrap();
    let note = r["relay"][0].as_str().unwrap_or_default();
    assert!(note.starts_with("join 1: no air can be added here: the source has 0.0") && r["set"].get("pauseNote").is_none(), "{r}");
}

#[test]
fn a_join_in_moved_past_a_short_piece_of_the_same_take_goes_on_into_the_next() {
    // confirm run 12-14 (f2): the join report's own `in=` option failed on shorts ("items ... overlap"): the right
    // side is razored per camera shot, and the in moved past the whole first piece (0.12 s here).
    let sound = [(0.5, 0.9, 0.3), (1.3, 1.6, 0.3), (2.5, 2.9, 0.3), (3.6, 4.0, 0.3)];
    let words = [("It", 0.5, 0.9), ("ends.", 1.3, 1.6), ("Then", 2.5, 2.9), ("more.", 3.6, 4.0)];
    let (mut s, _, seq) = sound_session(&sound, &words, &[(0.3, 0.92), (2.48, 2.6), (2.6, 4.3)]);
    let r = s.execute("cut.join", json!({"join": 1, "in": "more."})).unwrap();
    let q = s.project.sequence(seq).unwrap();
    let items = &q.audio_tracks[0].items;
    assert_eq!(items.len(), 2, "the short piece is used up: {r}");
    let (a, b) = (&items[0], &items[1]);
    assert_eq!(a.start + a.duration, b.start, "no overlap, no gap: {r}");
    assert!((b.source_in.seconds() - 3.58).abs() < 0.05, "opens just before \"more.\": {} {r}", b.source_in.seconds());
    assert!(r["line"].as_str().unwrap_or_default().contains("| \"more.\""), "{r}");
}

#[test]
fn a_join_crossfade_sits_on_the_side_whose_sound_past_the_edge_is_quiet() {
    // gym p1 (round 2, own-audio scorer): at a cut exactly on a word's onset (a removed filler fused to it) the centred
    // fade played the filler's tail again and the step stayed audible. "uh" 1.0-1.3 runs straight into "two".
    let sound = [(0.5, 0.9, 0.3), (1.0, 1.3, 0.2), (1.3, 1.7, 0.3)];
    let words = [("one", 0.5, 0.9), ("uh", 1.0, 1.3), ("two", 1.3, 1.7)];
    let align = |pieces: &[(f64, f64)]| {
        let (mut s, _, seq) = sound_session(&sound, &words, pieces);
        assert_eq!(crate::audio_snap::crossfade_joins(&mut s, seq, &Default::default()), 1);
        let q = s.project.sequence(seq).unwrap();
        q.audio_tracks.iter().flat_map(|t| t.transitions.iter()).map(|x| format!("{:?}", x.align)).collect::<Vec<_>>()
    };
    // out in the quiet after "one", in on the onset of "two": the fade goes after the cut (the quiet past the out)
    assert_eq!(align(&[(0.3, 0.92), (1.3, 1.8)]), vec!["StartAtCut".to_string()]);
    // both edges in quiet: centred, as before
    assert_eq!(align(&[(0.3, 0.92), (1.95, 2.2)]), vec!["CenterAtCut".to_string()]);
}

#[test]
fn cut_check_hears_word_cuts_in_a_loud_room_by_the_sound() {
    // a quiet pre-roll, then a room 20 dB over it (a phone bridge, a hall): the transcript pads "two" over the room
    // after it. A cut in that room cuts no word (NASA demo, 12-13: 53 of 80 joins flagged, 6 clipped by the sound).
    let sound = [(1.5, 2.5, 0.3), (3.0, 4.2, 0.3), (4.6, 5.8, 0.3), (6.2, 7.4, 0.3), (1.2, 8.0, 0.01)];
    let words = [("one", 1.5, 1.9), ("two", 2.0, 2.95), ("three", 3.0, 4.2), ("four", 4.6, 5.8), ("five", 6.2, 7.4)];
    let (mut s, _, _) = sound_session(&sound, &words, &[(1.4, 2.7), (3.0, 7.6)]);
    let r = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    assert!(!r.to_string().contains("mid-word") && !r.to_string().contains("cut off"), "{r}");
    // a cut inside the sound of "two" still is a word cut
    let (mut s, _, _) = sound_session(&sound, &words, &[(1.4, 2.2), (3.0, 7.6)]);
    let r = s.execute("sequence.cutCheck", json!({"all": true})).unwrap();
    assert!(r.to_string().contains("cuts \\\"two\\\" mid-word"), "{r}");
}

#[test]
fn cut_report_reads_a_join_in_a_loud_room_as_clean_and_a_word_into_word_join_as_rough() {
    // a quiet pre-roll (the file's floor), then a room 30 dB over it for 40 s: by the file's floor the room is speech,
    // so a join cut in it read ROUGH; by the room around it, it is clean (recipe bench 12-09: 77 of 121 ROUGH fine)
    let sound = [(42.0, 42.8, 0.3), (44.0, 44.8, 0.3), (46.0, 47.6, 0.3), (12.0, 52.0, 0.04)];
    let words = [("one", 42.0, 42.8), ("two", 44.0, 44.8), ("three", 46.0, 46.8), ("four", 46.8, 47.6)];
    // "one | two" cut in the room on both sides; "two | four" opens inside "three four"'s sound (word into word)
    let (mut s, _, _) = sound_session(&sound, &words, &[(41.8, 43.2), (43.4, 44.9), (47.1, 47.9)]);
    let r = s.execute("cut.report", json!({"full": true})).unwrap();
    let lines: Vec<&str> = r["joins"]["lines"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let rough: Vec<&&str> = lines.iter().filter(|l| l.contains("ROUGH")).collect();
    assert_eq!(rough.len(), 1, "{lines:#?}");
    assert!(rough[0].contains("\"four\" starts at full voice"), "{lines:#?}");
}
