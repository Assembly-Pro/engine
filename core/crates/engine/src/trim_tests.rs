//! Trim Monitor + dynamic (J/K/L) trimming, driven by an exact simulated clock.

use super::*;
use serde_json::json;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    for t in ["V2", "V3", "A2", "A3"] {
        let _ = s.execute("timeline.setTrack", json!({"track": t, "syncLock": false}));
    }
    s
}

/// V1 clips as (id, start, end).
fn v1(s: &Session) -> Vec<(u64, Tick, Tick)> {
    s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| (i.id.0, i.start, i.end())).collect()
}

/// Whole frames covered by `secs` of real time at the sequence rate.
fn frames(s: &Session, secs: f64) -> i64 {
    s.sequence_rate().frame_at(Tick::from_seconds_f64(secs))
}

/// Select the cut between V1 clips 0 and 1 as `kind` (roll / ripple out of clip 0).
fn select_first_cut(s: &mut Session, kind: &str) -> (u64, Tick) {
    let c = v1(s);
    s.execute("trim.selectEditPoint", json!({"clip": c[0].0, "edge": "out", "kind": kind})).unwrap();
    (c[0].0, c[0].2)
}

#[test]
fn dynamic_roll_forward_is_one_undo_step() {
    let mut s = demo();
    let (left, cut) = select_first_cut(&mut s, "roll");
    let rate = s.sequence_rate();
    let undo0 = s.history.undo.len();
    let journal0 = s.journal.len();
    let dur0 = s.active_sequence().unwrap().duration();
    s.execute("trim.shuttle", json!({"direction": "forward", "clock": 10.0})).unwrap();
    // live: the cut moves with the clock, no history yet
    s.execute("trim.tick", json!({"clock": 10.5})).unwrap();
    let mid = v1(&s).into_iter().find(|c| c.0 == left).unwrap();
    assert_eq!(mid.2, cut + rate.tick_of(frames(&s, 0.5)), "half a second of roll");
    assert_eq!(s.playhead(), mid.2, "the Program monitor follows the edit");
    assert_eq!(s.history.undo.len(), undo0, "no undo step while trimming");
    let info = s.execute("trim.monitor", json!({})).unwrap();
    assert_eq!(info["dynamic"]["offsetFrames"], json!(frames(&s, 0.5)), "{info}");
    assert_eq!(info["outShift"], json!(frames(&s, 0.5)));
    assert_eq!(info["inShift"], json!(frames(&s, 0.5)), "roll moves both sides");
    // K commits
    let r = s.execute("trim.shuttleStop", json!({"clock": 11.0})).unwrap();
    assert_eq!(r["committed"], json!(true), "{r}");
    assert_eq!(r["offsetFrames"], json!(frames(&s, 1.0)));
    let after = v1(&s).into_iter().find(|c| c.0 == left).unwrap();
    assert_eq!(after.2, cut + rate.tick_of(frames(&s, 1.0)));
    assert_eq!(s.active_sequence().unwrap().duration(), dur0, "roll keeps the duration");
    assert_eq!(s.history.undo.len(), undo0 + 1, "exactly one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Dynamic Rolling Edit");
    assert!(
        s.journal[journal0..].iter().all(|(id, _)| id.starts_with("trim.")),
        "live updates are not journaled as separate edits: {:?}",
        &s.journal[journal0..]
    );
    assert!(s.trim_play.dynamic.is_none());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == left).unwrap().2, cut, "undo restores the cut in one step");
}

#[test]
fn pressing_l_again_doubles_speed_and_j_reverses() {
    let mut s = demo();
    let (left, cut) = select_first_cut(&mut s, "roll");
    let rate = s.sequence_rate();
    let r = s.execute("trim.shuttle", json!({"direction": "forward", "clock": 0.0})).unwrap();
    assert_eq!(r["speed"], json!(1.0));
    let r = s.execute("trim.shuttle", json!({"direction": "forward", "clock": 0.5})).unwrap();
    assert_eq!(r["speed"], json!(2.0));
    // 0.5 s at 1× + 0.5 s at 2×
    let a = frames(&s, 0.5);
    s.execute("trim.tick", json!({"clock": 1.0})).unwrap();
    let expect = a + frames(&s, 1.0);
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == left).unwrap().2, cut + rate.tick_of(expect));
    // J: reverse at 1×
    let r = s.execute("trim.shuttle", json!({"direction": "reverse", "clock": 1.0})).unwrap();
    assert_eq!(r["speed"], json!(-1.0));
    s.execute("trim.tick", json!({"clock": 1.25})).unwrap();
    let back = expect - frames(&s, 0.25);
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == left).unwrap().2, cut + rate.tick_of(back));
    // slow (Shift+J / Shift+L) = quarter speed
    let r = s.execute("trim.shuttle", json!({"direction": "forward", "slow": true, "clock": 1.25})).unwrap();
    assert_eq!(r["speed"], json!(0.25));
    let r = s.execute("trim.shuttleStop", json!({"clock": 2.25})).unwrap();
    assert_eq!(r["offsetFrames"], json!(back + frames(&s, 0.25)));
    assert_eq!(s.history.undo.last().unwrap().0, "Dynamic Rolling Edit");
}

#[test]
fn dynamic_ripple_backward_shortens_and_stops_at_a_limit() {
    let mut s = demo();
    let (clip, end0) = select_first_cut(&mut s, "ripple");
    let rate = s.sequence_rate();
    let start0 = v1(&s)[0].1;
    let v1_end = |s: &Session| v1(s).last().unwrap().2;
    let dur0 = v1_end(&s);
    s.execute("trim.shuttle", json!({"direction": "reverse", "clock": 0.0})).unwrap();
    s.execute("trim.tick", json!({"clock": 0.25})).unwrap();
    let n = frames(&s, 0.25);
    assert_eq!(v1(&s)[0].2, end0 - rate.tick_of(n));
    assert_eq!(v1_end(&s), dur0 - rate.tick_of(n), "ripple pulls later material in");
    // keep going for a minute: the clip can't get shorter than one frame
    s.execute("trim.tick", json!({"clock": 600.0})).unwrap();
    let info = s.execute("trim.monitor", json!({})).unwrap();
    assert_eq!(info["dynamic"]["atLimit"], json!(true), "{info}");
    assert_eq!(info["dynamic"]["speed"], json!(0.0));
    let c = v1(&s).into_iter().find(|c| c.0 == clip).unwrap();
    assert_eq!(c.2 - c.1, rate.frame_duration(), "held at the one-frame limit");
    assert_eq!(c.1, start0);
    let r = s.execute("trim.shuttleStop", json!({})).unwrap();
    assert_eq!(r["label"], json!("Dynamic Ripple Trim"));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(v1_end(&s), dur0);
}

#[test]
fn another_command_commits_first_and_cancel_restores() {
    let mut s = demo();
    let (left, cut) = select_first_cut(&mut s, "roll");
    let undo0 = s.history.undo.len();
    s.execute("trim.shuttle", json!({"direction": "forward", "clock": 0.0})).unwrap();
    s.execute("trim.tick", json!({"clock": 0.5})).unwrap();
    // Undo mid-trim: the dynamic trim is committed, then undone as a single step
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.trim_play.dynamic.is_none());
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == left).unwrap().2, cut);
    assert_eq!(s.history.undo.len(), undo0);
    assert_eq!(s.history.redo.last().unwrap().0, "Dynamic Rolling Edit");
    // Esc cancels without an undo step (and restores the counters)
    let shift0 = s.execute("trim.monitor", json!({})).unwrap()["outShift"].clone();
    s.execute("trim.shuttle", json!({"direction": "forward", "clock": 0.0})).unwrap();
    s.execute("trim.tick", json!({"clock": 0.5})).unwrap();
    assert_ne!(v1(&s).into_iter().find(|c| c.0 == left).unwrap().2, cut);
    s.execute("trim.cancelDynamic", json!({})).unwrap();
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == left).unwrap().2, cut);
    assert_eq!(s.history.undo.len(), undo0);
    assert_eq!(s.execute("trim.monitor", json!({})).unwrap()["outShift"], shift0);
    // K with nothing moved commits nothing
    s.execute("trim.shuttle", json!({"direction": "forward", "clock": 0.0})).unwrap();
    let r = s.execute("trim.shuttleStop", json!({"clock": 0.0})).unwrap();
    assert_eq!(r["committed"], json!(false));
    assert_eq!(s.history.undo.len(), undo0);
}

#[test]
fn play_around_loops_preroll_to_postroll() {
    let mut s = demo();
    let (_, cut) = select_first_cut(&mut s, "roll");
    let rate = s.sequence_rate();
    s.execute("prefs.set", json!({"values": {"playback.prerollSeconds": 1.0, "playback.postrollSeconds": 0.5}})).unwrap();
    let r = s.execute("trim.playAround", json!({"clock": 100.0})).unwrap();
    let start = rate.snap(cut - Tick::from_seconds_f64(1.0));
    let end = rate.snap(cut + Tick::from_seconds_f64(0.5));
    assert_eq!(r["start"], json!(start.0));
    assert_eq!(r["end"], json!(end.0));
    assert_eq!(s.playhead(), start);
    s.execute("trim.tick", json!({"clock": 101.0})).unwrap();
    assert_eq!(s.playhead(), rate.snap(start + Tick::from_seconds_f64(1.0)));
    // loops: 1.5 s later we're back at the start + (elapsed mod length)
    let len = (end - start).seconds();
    let el = 1.75 % len;
    s.execute("trim.tick", json!({"clock": 101.75})).unwrap();
    assert_eq!(s.playhead(), rate.snap(start + Tick::from_seconds_f64(el)));
    // trim buttons keep the loop running; other commands stop it
    s.execute("trim.forward", json!({})).unwrap();
    assert!(s.trim_play.around.is_some());
    s.execute("markers.add", json!({})).unwrap();
    assert!(s.trim_play.around.is_none());
    // playhead mode
    s.execute("prefs.set", json!({"key": "trim.playheadDeterminesLoop", "value": true})).unwrap();
    s.execute("playhead.set", json!({"time": (cut + rate.tick_of(48)).0})).unwrap();
    let r = s.execute("trim.playAround", json!({"clock": 0.0, "loop": false})).unwrap();
    assert_eq!(r["start"], json!(rate.snap(cut + rate.tick_of(48) - Tick::from_seconds_f64(1.0)).0));
    s.execute("trim.tick", json!({"clock": 5.0})).unwrap();
    assert!(s.trim_play.around.is_none(), "one-shot play-around stops at the postroll");
}

#[test]
fn trim_monitor_sides_and_shift_counters() {
    let mut s = demo();
    let c = v1(&s);
    s.execute("trim.selectEditPoint", json!({"clip": c[1].0, "edge": "in", "kind": "ripple"})).unwrap();
    let info = s.execute("trim.monitor", json!({})).unwrap();
    assert_eq!(info["outgoing"]["clip"], json!(c[0].0), "{info}");
    assert_eq!(info["incoming"]["clip"], json!(c[1].0));
    assert_eq!(info["outgoing"]["time"], json!((c[0].2 - s.sequence_rate().frame_duration()).0), "outgoing shows its last frame");
    assert_eq!(info["incoming"]["time"], json!(c[1].1));
    assert_eq!(info["edge"], json!("in"));
    s.execute("prefs.set", json!({"key": "trim.largeTrimOffset", "value": 3})).unwrap();
    s.execute("trim.forwardMany", json!({})).unwrap();
    s.execute("trim.forward", json!({})).unwrap();
    let info = s.execute("trim.monitor", json!({})).unwrap();
    assert_eq!(info["inShift"], json!(4), "large offset 3 + 1: {info}");
    assert_eq!(info["outShift"], json!(0), "a ripple In trim leaves the outgoing side alone");
    // a new selection starts new counters
    s.execute("trim.selectEditPoint", json!({"clip": c[1].0, "edge": "in", "kind": "roll"})).unwrap();
    assert_eq!(s.execute("trim.monitor", json!({})).unwrap()["inShift"], json!(0));
    // Apply Default Transitions to Selection at the edit point. Linked (the default), the clicked
    // video cut gets the audio transition too (was video only before 2026-11-28), in one undo step.
    // (The fixture's first cut already has both; the new ones replace them.)
    let ids = |s: &Session, video: bool| -> Vec<u64> {
        let q = s.active_sequence().unwrap();
        let tracks = if video { &q.video_tracks } else { &q.audio_tracks };
        tracks.iter().flat_map(|t| t.transitions.iter().map(|x| x.id.0)).collect()
    };
    let before = (ids(&s, true), ids(&s, false));
    let r = s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    let new: Vec<u64> = r["transitions"].as_array().unwrap().iter().filter_map(|v| v.as_u64()).collect();
    assert_eq!(new.len(), 2, "video + audio: {r}");
    assert!(ids(&s, true).contains(&new[0]) && ids(&s, false).contains(&new[1]), "one on the video cut, one on the linked audio cut: {r}");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!((ids(&s, true), ids(&s, false)), before, "one undo step");
    // linked selection off: the video cut only
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    let r = s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    assert_eq!(r["transitions"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(ids(&s, false), before.1, "audio untouched");
    let seq = s.execute("sequence.inspect", json!({})).unwrap();
    assert!(!seq["video"][0]["transitions"].as_array().unwrap().is_empty());
}

#[test]
fn deselect_all_leaves_trim_mode_and_prevents_hidden_trim_nudges() {
    let mut s = demo();
    select_first_cut(&mut s, "roll");
    s.execute("trim.nudge", json!({"frames":1})).unwrap();
    assert_ne!(s.state.trim_shift.out_shift, Tick::ZERO);
    let project = serde_json::to_value(&s.project).unwrap();
    let history = s.history.undo.len();
    s.execute("edit.deselectAll", json!({})).unwrap();
    assert!(s.state.edit_points.is_empty(), "Deselect All must remove trim brackets too");
    assert_eq!(s.state.trim_shift.out_shift, Tick::ZERO);
    assert_eq!(s.state.trim_shift.in_shift, Tick::ZERO);
    assert_eq!(s.execute("trim.monitor", json!({})).unwrap()["active"], false);
    assert!(s.execute("trim.nudge", json!({"frames":1})).is_err(), "no hidden edit may survive deselection");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn select_all_leaves_trim_mode_and_clears_obsolete_caption_selection() {
    let mut s = demo();
    s.execute("captions.newTrack", json!({"name":"Captions"})).unwrap();
    s.execute("captions.add", json!({"track":"C1","text":"Keep me","time":0,"durationSeconds":2})).unwrap();
    let caption = s.active_sequence().unwrap().caption_tracks[0].captions[0].id;
    select_first_cut(&mut s, "roll");
    s.execute("trim.nudge", json!({"frames":1})).unwrap();
    s.state.caption_selection = vec![caption];
    let all: Vec<_> = s.active_sequence().unwrap().all_tracks().flat_map(|track| track.items.iter().map(|item| item.id)).collect();
    let project = serde_json::to_value(&s.project).unwrap();
    let history = s.history.undo.len();
    s.execute("edit.selectAll", json!({})).unwrap();
    assert_eq!(s.state.selection, all);
    assert!(s.state.caption_selection.is_empty(), "Select All selects ordinary clips exclusively");
    assert!(s.state.edit_points.is_empty(), "clip selection must leave trim mode");
    assert_eq!(s.state.trim_shift.out_shift, Tick::ZERO);
    assert_eq!(s.state.trim_shift.in_shift, Tick::ZERO);
    assert!(s.execute("trim.nudge", json!({"frames":1})).is_err());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn ripple_trim_caption_timing_is_one_undo_step_and_redoes_exactly() {
    for edge in ["in", "out"] {
        for frames in [-2, 2] {
            let mut s = Session::default();
            let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
            let clip = s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap()["clips"][0].as_u64().unwrap();
            s.execute("timeline.trim", json!({"clip":clip,"edge":"in","deltaFrames":12})).unwrap();
            s.execute("timeline.trim", json!({"clip":clip,"edge":"out","deltaFrames":-12})).unwrap();
            s.execute("captions.newTrack", json!({"name":"Captions"})).unwrap();
            s.execute("captions.add", json!({"track":"C1","text":"Later words","time":s.sequence_rate().tick_of(240).0,"durationSeconds":1})).unwrap();
            let before = serde_json::to_value(&s.project).unwrap();
            let history = s.history.undo.len();
            let caption_start = s.active_sequence().unwrap().caption_tracks[0].captions[0].start;
            let result = s.execute("timeline.trim", json!({"clip":clip,"edge":edge,"mode":"ripple","deltaFrames":frames})).unwrap();
            assert_eq!(result["delta"], s.sequence_rate().tick_of(frames).0, "fixture must apply the requested delta");
            let shift = s.sequence_rate().tick_of(if edge == "in" { -frames } else { frames });
            assert_eq!(s.active_sequence().unwrap().caption_tracks[0].captions[0].start, caption_start + shift);
            assert_eq!(s.history.undo.len(), history + 1);
            let after = serde_json::to_value(&s.project).unwrap();
            s.execute("edit.undo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            s.execute("edit.redo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), after);
        }
    }
}

#[test]
fn preview_sequence_matches_the_trim_command_and_changes_nothing() {
    let mut s = demo();
    let c = v1(&s);
    let clip = assembly_project::ClipId(c[0].0);
    let d = Tick::from_seconds_f64(-0.5);
    let partners = crate::commands::with_links(&s, &[clip]);
    let before = serde_json::to_value(&s.project).unwrap();
    let undo0 = s.history.undo.len();
    let (work, applied) = s
        .preview_sequence(|q, ctx| crate::commands::trim_linked(q, ctx, clip, &partners, assembly_edit::Edge::Out, assembly_edit::TrimMode::Ripple, d))
        .unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "preview leaves the project alone");
    assert_eq!(s.history.undo.len(), undo0);
    let r = s.execute("timeline.trim", json!({"clip": clip.0, "edge": "out", "mode": "ripple", "delta": d.0})).unwrap();
    assert_eq!(r["delta"], json!(applied.0));
    // release = the preview plus the join physics every cut path gets (lane A, 2026-12-03): the new join's short
    // audio crossfade. Nothing else differs.
    let mut release = s.active_sequence().unwrap().clone();
    let mut added = 0;
    for (t, w) in release.audio_tracks.iter_mut().zip(&work.audio_tracks) {
        let before = t.transitions.len();
        t.transitions.retain(|x| w.transitions.iter().any(|y| y.id == x.id));
        added += before - t.transitions.len();
    }
    assert!(added <= 1, "at most the one new join is crossfaded");
    assert_eq!(&work, &release, "preview is exactly what release does (besides the new join's crossfade)");
}

/// Bars and tone (4 s, linked V1/A1) razored at 2 s: two linked pairs with handles at the cut.
fn split_pair() -> (Session, [assembly_project::TrackItem; 4]) {
    let mut s = Session::default();
    let item = s.execute("file.newBarsAndTone", json!({"seconds": 4})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    s.execute("timeline.razor", json!({"time": Tick::from_seconds_f64(2.0).0})).unwrap();
    let q = s.active_sequence().unwrap();
    let (v, a) = (&q.video_tracks[0].items, &q.audio_tracks[0].items);
    assert_eq!((v.len(), a.len()), (2, 2));
    assert!(v[0].link.is_some() && v[0].link == a[0].link && v[1].link == a[1].link);
    let items = [v[0].clone(), v[1].clone(), a[0].clone(), a[1].clone()];
    (s, items)
}

fn item(s: &Session, c: assembly_project::ClipId) -> assembly_project::TrackItem {
    s.active_sequence().unwrap().find_item(c).unwrap().1.clone()
}

#[test]
fn unlinked_trim_roll_razor_and_edit_point_touch_only_one_side() {
    let half = Tick::from_seconds_f64(0.5);
    // trim
    let (mut s, [v0, _, a0, _]) = split_pair();
    s.execute("timeline.trim", json!({"clip": v0.id.0, "edge": "out", "delta": -half.0, "linked": false})).unwrap();
    assert_eq!(item(&s, v0.id).duration, v0.duration - half);
    assert_eq!(item(&s, a0.id), a0, "audio partner untouched");
    s.execute("timeline.trim", json!({"clip": v0.id.0, "edge": "out", "delta": -half.0})).unwrap();
    assert_eq!(item(&s, a0.id).duration, a0.duration - half, "default still trims both");
    // roll (makes an L-cut)
    let (mut s, [v0, _, a0, a1]) = split_pair();
    s.execute("timeline.roll", json!({"left": a0.id.0, "right": a1.id.0, "delta": half.0, "linked": false})).unwrap();
    assert_eq!((item(&s, a0.id).end(), item(&s, v0.id).end()), (a0.end() + half, v0.end()), "audio cut moved alone");
    // razor
    let (mut s, [v0, _, a0, _]) = split_pair();
    s.execute("timeline.razor", json!({"time": Tick::from_seconds_f64(1.0).0, "clip": v0.id.0, "linked": false})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!((q.video_tracks[0].items.len(), q.audio_tracks[0].items.len()), (3, 2));
    assert_eq!(item(&s, a0.id), a0);
    // Option-click edit point, then trim forward
    let (mut s, [v0, _, a0, _]) = split_pair();
    s.execute("trim.selectEditPoint", json!({"clip": v0.id.0, "edge": "out", "kind": "trim", "linked": false})).unwrap();
    s.execute("trim.nudge", json!({"frames": -3})).unwrap();
    assert!(item(&s, v0.id).duration < v0.duration);
    assert_eq!(item(&s, a0.id), a0, "edit point trims only the video side");
}

#[test]
fn rolling_a_split_edit_moves_both_cuts_keeping_the_offset() {
    let half = Tick::from_seconds_f64(0.5);
    let quarter = Tick::from_seconds_f64(0.25);
    let (mut s, [v0, v1, a0, a1]) = split_pair();
    s.execute("timeline.roll", json!({"left": a0.id.0, "right": a1.id.0, "delta": half.0, "linked": false})).unwrap();
    // linked roll of the video cut used to fail with "linked clips do not share an unlocked cut"
    let undo0 = s.history.undo.len();
    s.execute("timeline.roll", json!({"left": v0.id.0, "right": v1.id.0, "delta": quarter.0})).unwrap();
    assert_eq!(item(&s, v0.id).end(), v0.end() + quarter);
    assert_eq!(item(&s, a0.id).end(), a0.end() + half + quarter, "audio cut keeps its offset");
    assert_eq!(item(&s, a1.id).start, item(&s, a0.id).end());
    assert_eq!(s.history.undo.len(), undo0 + 1, "one undo step");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(item(&s, a0.id).end(), a0.end() + half);
}

#[test]
fn several_edit_points_trim_as_one_atomic_undo_step_without_double_ripple() {
    let three = |s: &Session| s.sequence_rate().tick_of(3);
    // V1 and A1 Out points of one linked pair, both Ripple: the later clips shift once, not twice
    let (mut s, [v0, v1, a0, a1]) = split_pair();
    s.execute("trim.selectEditPoint", json!({"clip": v0.id.0, "edge": "out", "kind": "ripple"})).unwrap();
    s.execute("trim.selectEditPoint", json!({"clip": a0.id.0, "edge": "out", "kind": "ripple", "add": true})).unwrap();
    let undo0 = s.history.undo.len();
    s.execute("trim.nudge", json!({"frames": -3})).unwrap();
    assert_eq!(s.history.undo.len(), undo0 + 1, "one undo step for both points");
    assert_eq!(item(&s, v0.id).duration, v0.duration - three(&s));
    assert_eq!(item(&s, a0.id).duration, a0.duration - three(&s));
    assert_eq!(item(&s, v1.id).start, v1.start - three(&s), "video shifted once");
    assert_eq!(item(&s, a1.id).start, a1.start - three(&s), "audio shifted once");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!((item(&s, v0.id), item(&s, v1.id), item(&s, a1.id)), (v0.clone(), v1.clone(), a1.clone()));

    // a point that cannot trim (locked track) leaves every point untouched
    let (mut s, [v0, _, a0, _]) = split_pair();
    s.execute("trim.selectEditPoint", json!({"clip": v0.id.0, "edge": "out", "kind": "trim", "linked": false})).unwrap();
    s.execute("trim.selectEditPoint", json!({"clip": a0.id.0, "edge": "out", "kind": "trim", "linked": false, "add": true})).unwrap();
    s.execute("timeline.setTrack", json!({"track": "A1", "locked": true})).unwrap();
    let undo0 = s.history.undo.len();
    assert!(s.execute("trim.nudge", json!({"frames": -3})).is_err());
    assert_eq!(item(&s, v0.id), v0, "no partial trim");
    assert_eq!(s.history.undo.len(), undo0);
}

/// TRM-035: ripple Out on V1 + ripple In on A1 trim together, each track shifting once by its own
/// side (sync locks on), not by the sum of both sides.
#[test]
fn asymmetric_ripple_out_and_in_shift_each_track_once() {
    let (mut s, [v0, v1, a0, a1]) = split_pair();
    for t in ["V1", "A1"] {
        s.execute("timeline.setTrack", json!({"track": t, "syncLock": true})).unwrap();
    }
    let three = s.sequence_rate().tick_of(3);
    s.execute("trim.selectEditPoint", json!({"clip": v0.id.0, "edge": "out", "kind": "ripple", "linked": false})).unwrap();
    s.execute("trim.selectEditPoint", json!({"clip": a1.id.0, "edge": "in", "kind": "ripple", "linked": false, "add": true})).unwrap();
    let undo0 = s.history.undo.len();
    s.execute("trim.nudge", json!({"frames": -3})).unwrap();
    assert_eq!(s.history.undo.len(), undo0 + 1);
    assert_eq!(item(&s, v0.id).duration, v0.duration - three);
    assert_eq!(item(&s, v1.id).start, v1.start - three, "V1 shifts by its Out ripple only");
    assert_eq!(item(&s, a0.id), a0);
    let got = item(&s, a1.id);
    assert_eq!((got.start, got.duration), (a1.start, a1.duration + three), "A1 keeps its place: the In ripple extends the head");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!((item(&s, v0.id), item(&s, v1.id), item(&s, a1.id)), (v0, v1, a1));
}

/// TRM-023 / TRM-043: a Trim Monitor drag moves the edit live (no undo step), holds at a limit
/// with `atLimit`, and commits as one undo step; plain and podcast-episode sequences.
#[test]
fn trim_monitor_drag_is_live_holds_at_limits_and_commits_once() {
    for podcast in [false, true] {
        let mut s = demo();
        if podcast {
            let seq = s.state.active_sequence.unwrap();
            let mut p = (*s.project).clone();
            p.podcast_episodes.insert(
                seq,
                assembly_project::PodcastEpisode {
                    package_path: String::new(),
                    media_path: String::new(),
                    documents: [("native-panel-media.json".into(), "{}".into())].into(),
                    warnings: vec![],
                    cut_review: Default::default(),
                    source_sequence: None,
                    applied_cuts: vec![],
                    sources: vec![],
                    applied_decisions: vec![],
                },
            );
            s.project = std::sync::Arc::new(p);
        }
        let (clip, end0) = select_first_cut(&mut s, "ripple");
        let rate = s.sequence_rate();
        let before = s.project.clone();
        let undo0 = s.history.undo.len();
        let r = s.execute("trim.drag", json!({"frames": -3})).unwrap();
        assert_eq!(r["dynamic"]["atLimit"], json!(false), "{r}");
        assert_eq!(v1(&s)[0].2, end0 - rate.tick_of(3), "live (podcast {podcast})");
        assert_eq!(s.playhead(), end0 - rate.tick_of(3), "Program follows the edit");
        assert_eq!(s.history.undo.len(), undo0, "no undo step while dragging");
        // dragging back re-applies from the start, not on top
        s.execute("trim.drag", json!({"frames": -2})).unwrap();
        assert_eq!(v1(&s)[0].2, end0 - rate.tick_of(2));
        // far past the one-frame limit: holds there, flagged
        let r = s.execute("trim.drag", json!({"frames": -100_000})).unwrap();
        assert_eq!(r["dynamic"]["atLimit"], json!(true), "{r}");
        let c = v1(&s).into_iter().find(|c| c.0 == clip).unwrap();
        assert_eq!(c.2 - c.1, rate.frame_duration());
        assert_eq!(s.execute("trim.monitor", json!({})).unwrap()["dynamic"]["atLimit"], json!(true));
        s.execute("trim.drag", json!({"frames": -4})).unwrap();
        let r = s.execute("trim.shuttleStop", json!({})).unwrap();
        assert_eq!(r["committed"], json!(true), "{r}");
        assert_eq!(v1(&s)[0].2, end0 - rate.tick_of(4));
        assert_eq!(s.history.undo.len(), undo0 + 1, "one undo step");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before, "undo restores (podcast {podcast})");
    }
    // disabled without edit points
    let mut s = demo();
    assert!(s.execute("trim.drag", json!({"frames": 1})).is_err());
}
