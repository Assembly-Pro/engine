use super::*;
use serde_json::json;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn clip_ids(s: &Session, track: usize) -> Vec<u64> {
    s.active_sequence().unwrap().video_tracks[track].items.iter().map(|i| i.id.0).collect()
}

#[test]
fn demo_project_is_valid_and_renders() {
    let s = demo();
    let q = s.active_sequence().unwrap();
    q.check().unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 6);
    assert!(q.duration() > Tick::ZERO);
    let img = s.render_program(0.125).unwrap();
    assert_eq!((img.w, img.h), (240, 135));
    assert!(img.px.chunks(4).any(|p| p[3] > 0.9));
}

#[test]
fn add_edit_undo_redo() {
    let mut s = demo();
    let before = clip_ids(&s, 0).len();
    s.execute("playhead.set", json!({"seconds": 2.0})).unwrap();
    s.execute("sequence.addEditAllTracks", json!({})).unwrap();
    assert_eq!(clip_ids(&s, 0).len(), before + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(clip_ids(&s, 0).len(), before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(clip_ids(&s, 0).len(), before + 1);
    assert!(s.execute("edit.redo", json!({})).is_err(), "disabled when nothing to redo");
}

/// EXP-093: the History States preference caps the undo list; the oldest state drops off.
#[test]
fn history_states_preference_caps_undo() {
    let mut s = demo();
    assert_eq!(s.prefs.general.history_states as usize, crate::HISTORY_LIMIT, "default keeps every state");
    s.execute("prefs.set", json!({"key": "general.historyStates", "value": 2})).unwrap();
    let before = clip_ids(&s, 0).len();
    for sec in [1.0, 2.0, 3.0] {
        s.execute("playhead.set", json!({"seconds": sec})).unwrap();
        s.execute("sequence.addEditAllTracks", json!({})).unwrap();
    }
    assert_eq!(s.history.undo.len(), 2);
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.execute("edit.undo", json!({})).is_err(), "the oldest state is gone");
    assert_eq!(clip_ids(&s, 0).len(), before + 1);
    // a hostile 0 still keeps one state
    s.execute("prefs.set", json!({"key": "general.historyStates", "value": 0})).unwrap();
    s.execute("sequence.addEditAllTracks", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), 1);
}

#[test]
fn history_delete_and_clear() {
    let mut s = demo();
    let before = clip_ids(&s, 0).len();
    assert!(s.execute("history.clear", json!({})).is_err(), "disabled with no history");
    assert!(s.execute("history.delete", json!({})).is_err(), "disabled with no state to delete");
    for sec in [1.0, 2.0, 3.0] {
        s.execute("playhead.set", json!({"seconds": sec})).unwrap();
        s.execute("sequence.addEditAllTracks", json!({})).unwrap();
    }
    s.execute("edit.undo", json!({})).unwrap();
    // Delete the current (second) state: the project goes back to the first, the later ones are gone
    let n = s.history.undo.len();
    s.execute("history.delete", json!({})).unwrap();
    assert_eq!(clip_ids(&s, 0).len(), before + 1);
    assert_eq!(s.history.undo.len(), n - 1);
    assert!(s.history.redo.is_empty());
    assert!(s.execute("edit.redo", json!({})).is_err());
    // Clear History keeps the project and forgets every state
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("history.clear", json!({})).unwrap();
    assert_eq!(clip_ids(&s, 0).len(), before);
    assert!(!s.history.can_undo() && !s.history.can_redo());
}

#[test]
fn source_insert_three_point() {
    let mut s = demo();
    let item = s
        .project
        .root
        .children
        .iter()
        .find_map(|c| {
            if let assembly_project::BinEntry::Bin(b) = c {
                b.children.first().and_then(|e| if let assembly_project::BinEntry::Item(i) = e { Some(*i) } else { None })
            } else {
                None
            }
        })
        .unwrap();
    s.execute("source.open", json!({"item": item.0})).unwrap();
    let r = s.sequence_rate();
    s.execute("project.setMarks", json!({"item": item.0, "in": r.tick_of(24).0, "out": r.tick_of(47).0})).unwrap();
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    let dur0 = s.active_sequence().unwrap().duration();
    s.execute("source.insert", json!({})).unwrap();
    let dur1 = s.active_sequence().unwrap().duration();
    assert_eq!(dur1 - dur0, r.tick_of(24), "one second inserted, sequence rippled");
    assert_eq!(s.playhead(), r.tick_of(24), "playhead moves to end of edit");
    s.active_sequence().unwrap().check().unwrap();
}

/// SRC-006/007/008: three-point edits from any three marks; a four-point mismatch refuses.
#[test]
fn source_overwrite_three_point_variants_and_backtiming() {
    let mut s = demo();
    let item = s
        .project
        .root
        .children
        .iter()
        .find_map(|c| {
            if let assembly_project::BinEntry::Bin(b) = c {
                b.children.first().and_then(|e| if let assembly_project::BinEntry::Item(i) = e { Some(*i) } else { None })
            } else {
                None
            }
        })
        .unwrap();
    s.execute("source.open", json!({"item": item.0})).unwrap();
    let r = s.sequence_rate();
    let f = |n: i64| r.tick_of(n);
    // (seq In, seq Out, src In, src Out) -> (record start, source in, duration) in frames
    let cases: [((Option<i64>, Option<i64>, Option<i64>, Option<i64>), (i64, i64, i64)); 4] = [
        ((Some(48), Some(95), Some(24), None), (48, 24, 48)),     // sequence In->Out sets the duration
        ((None, Some(95), Some(24), Some(47)), (72, 24, 24)),     // sequence Out alone backtimes
        ((Some(48), Some(95), None, Some(71)), (48, 24, 48)),     // source Out alone backtimes in the source
        ((Some(48), Some(71), Some(24), Some(47)), (48, 24, 24)), // four points that agree
    ];
    for ((si, so, ci, co), (start, src_in, dur)) in cases {
        let undo = s.history.undo.len();
        s.edit_sequence("marks", |q, _, _| {
            q.mark_in = si.map(f);
            q.mark_out = so.map(f);
            Ok(())
        })
        .unwrap();
        s.execute("project.setMarks", json!({"item": item.0, "in": ci.map(|n| f(n).0), "out": co.map(|n| f(n).0)})).unwrap();
        s.execute("source.overwrite", json!({})).unwrap();
        let q = s.active_sequence().unwrap();
        q.check().unwrap();
        let placed = q.video_tracks.iter().flat_map(|t| &t.items).find(|i| i.item == item && i.start == f(start));
        let placed = placed.unwrap_or_else(|| panic!("{si:?} {so:?} {ci:?} {co:?}: no clip at {start}"));
        assert_eq!((placed.source_in, placed.duration), (f(src_in), f(dur)), "{si:?} {so:?} {ci:?} {co:?}");
        assert_eq!(s.playhead(), f(start + dur), "playhead lands at the end of the edit");
        // undo the edit, the marks and the source marks
        while s.history.undo.len() > undo {
            s.execute("edit.undo", json!({})).unwrap();
        }
    }
    // four points that disagree: refused, nothing edited
    s.edit_sequence("marks", |q, _, _| {
        q.mark_in = Some(f(48));
        q.mark_out = Some(f(95));
        Ok(())
    })
    .unwrap();
    s.execute("project.setMarks", json!({"item": item.0, "in": f(24).0, "out": f(47).0})).unwrap();
    let before = s.active_sequence().unwrap().clone();
    let err = s.execute("source.overwrite", json!({})).unwrap_err().to_string();
    assert!(err.starts_with(crate::commands::FOUR_POINT_MISMATCH), "{err}");
    assert_eq!(s.active_sequence().unwrap(), &before);
    // SRC-009 Fit Clip (the reference editor's dialog choices): seq 48..95 (48 frames), source 24..47 (24)
    let placed =
        |s: &Session| s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.item == item && i.start >= f(48) - f(24)).cloned();
    for (fit, (start, src_in, dur, speed)) in [
        ("speed", (48, 24, 48, 0.5)),             // Change Clip Speed: the source fills the sequence range
        ("ignoreSourceIn", (48, 0, 48, 1.0)),     // source Out backtimes 48 frames
        ("ignoreSourceOut", (48, 24, 48, 1.0)),   // from source In, 48 frames
        ("ignoreSequenceIn", (72, 24, 24, 1.0)),  // backtimed from the sequence Out
        ("ignoreSequenceOut", (48, 24, 24, 1.0)), // at the sequence In, the source length
    ] {
        let undo = s.history.undo.len();
        s.execute("source.overwrite", json!({"fit": fit})).unwrap_or_else(|e| panic!("{fit}: {e}"));
        assert_eq!(s.history.undo.len(), undo + 1, "{fit}: one undo step");
        let c = placed(&s).unwrap_or_else(|| panic!("{fit}: nothing placed"));
        assert_eq!((c.start, c.source_in, c.duration), (f(start), f(src_in), f(dur)), "{fit}");
        assert!((c.speed - speed).abs() < 1e-9, "{fit}: speed {}", c.speed);
        if fit == "speed" {
            assert_eq!(c.source_out(), f(48), "plays exactly the marked source range");
        }
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.active_sequence().unwrap(), &before, "{fit}: undo");
    }
    // faster than real time: seq 48..59 (12 frames) from the 24-frame source = 200 %
    s.edit_sequence("marks", |q, _, _| {
        q.mark_out = Some(f(59));
        Ok(())
    })
    .unwrap();
    s.execute("source.overwrite", json!({"fit": "speed"})).unwrap();
    let c = placed(&s).unwrap();
    assert_eq!((c.start, c.duration, c.source_out()), (f(48), f(12), f(48)));
    assert!((c.speed - 2.0).abs() < 1e-9);
    assert!(s.execute("source.overwrite", json!({"fit": "bogus"})).is_err());
}

#[test]
fn trim_linked_and_ripple_delete() {
    let mut s = demo();
    let first = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    s.execute("timeline.trim", json!({"clip": first.id.0, "edge": "out", "mode": "regular", "deltaFrames": -12})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items[0].duration, first.duration - s.sequence_rate().tick_of(12));
    let a = q.audio_tracks[0].items.iter().find(|i| i.link == first.link).unwrap();
    assert_eq!(a.duration, q.video_tracks[0].items[0].duration, "linked audio trimmed too");
    s.execute("timeline.select", json!({"clips": [first.id.0]})).unwrap();
    assert_eq!(s.state.selection.len(), 2, "linked selection adds audio");
    assert!(s.execute("edit.rippleDelete", json!({})).is_err(), "music on sync-locked A2 blocks the ripple");
    s.execute("timeline.setTrack", json!({"track": "A2", "syncLock": false})).unwrap();
    s.execute("edit.rippleDelete", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items[0].start, s.sequence_rate().tick_of(12), "the trim gap remains");
}

#[test]
fn rolling_edit_keeps_linked_video_and_audio_at_the_same_cut() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let left = q.video_tracks[0].items[0].clone();
    let right = q.video_tracks[0].items[1].clone();
    let linked_audio = |s: &Session, link| s.active_sequence().unwrap().audio_tracks[0].items.iter().find(|i| i.link == link).unwrap().clone();
    let audio_left = linked_audio(&s, left.link);
    let audio_right = linked_audio(&s, right.link);
    assert_eq!(left.end(), audio_left.end());
    assert_eq!(right.start, audio_right.start);

    let delta = s.sequence_rate().tick_of(5);
    let before = s.project.clone();
    s.execute("timeline.roll", json!({"left": left.id.0, "right": right.id.0, "delta": delta.0})).unwrap();
    let after = s.project.clone();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.find_item(left.id).unwrap().1.end(), left.end() + delta);
    assert_eq!(q.find_item(right.id).unwrap().1.start, right.start + delta);
    assert_eq!(q.find_item(audio_left.id).unwrap().1.end(), left.end() + delta);
    assert_eq!(q.find_item(audio_right.id).unwrap().1.start, right.start + delta);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project, before);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.find_item(left.id).unwrap().1.end(), left.end());
    assert_eq!(q.find_item(audio_left.id).unwrap().1.end(), audio_left.end());
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(s.project, after);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.find_item(left.id).unwrap().1.end(), left.end() + delta);
    assert_eq!(q.find_item(audio_left.id).unwrap().1.end(), audio_left.end() + delta);
}

#[test]
fn rolling_edit_respects_linked_selection_opt_out() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let left = q.video_tracks[0].items[0].clone();
    let right = q.video_tracks[0].items[1].clone();
    let audio_cut = q.audio_tracks[0].items.iter().find(|i| i.link == left.link).unwrap().end();
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    s.execute("timeline.roll", json!({"left": left.id.0, "right": right.id.0, "deltaFrames": 5})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.find_item(left.id).unwrap().1.end(), left.end() + s.sequence_rate().tick_of(5));
    assert_eq!(q.audio_tracks[0].items.iter().find(|i| i.link == left.link).unwrap().end(), audio_cut);
}

#[test]
fn rolling_edit_rejects_locked_or_mismatched_audio_without_mutation() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let left = q.video_tracks[0].items[0].clone();
    let right = q.video_tracks[0].items[1].clone();
    let audio_left = q.audio_tracks[0].items.iter().find(|i| i.link == left.link).unwrap().id;
    s.execute("timeline.setTrack", json!({"track": "A1", "locked": true})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    assert!(s.execute("timeline.roll", json!({"left": left.id.0, "right": right.id.0, "deltaFrames": 5})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);

    s.execute("timeline.setTrack", json!({"track": "A1", "locked": false})).unwrap();
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    s.execute("timeline.trim", json!({"clip": audio_left.0, "edge": "out", "deltaFrames": -5})).unwrap();
    s.execute("sequence.linkedSelection", json!({"on": true})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    assert!(s.execute("timeline.roll", json!({"left": left.id.0, "right": right.id.0, "deltaFrames": 5})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn rolling_edit_clamps_all_linked_tracks_to_the_shortest_handle() {
    for direction in [1, -1] {
        let mut s = demo();
        let q = s.active_sequence().unwrap();
        let left = q.video_tracks[0].items[0].clone();
        let right = q.video_tracks[0].items[1].clone();
        let audio = q.audio_tracks[0].items.iter().find(|i| i.link == if direction > 0 { left.link } else { right.link }).unwrap().clone();
        let limit = s.sequence_rate().tick_of(2);
        let mut project = (*s.project).clone();
        let seq = project.sequence_mut(s.state.active_sequence.unwrap()).unwrap();
        let item = seq.find_item_mut(audio.id).unwrap().1;
        item.source_in = if direction > 0 { s.project.item(audio.item).unwrap().duration() - audio.duration - limit } else { limit };
        s.project = std::sync::Arc::new(project);
        let requested = s.sequence_rate().tick_of(direction * 10);
        let result = s.execute("timeline.roll", json!({"left": left.id.0, "right": right.id.0, "delta": requested.0})).unwrap();
        let actual = s.sequence_rate().tick_of(direction * 2);
        assert_eq!(result["delta"], actual.0);
        let q = s.active_sequence().unwrap();
        let audio_left = q.audio_tracks[0].items.iter().find(|i| i.link == left.link).unwrap();
        let audio_right = q.audio_tracks[0].items.iter().find(|i| i.link == right.link).unwrap();
        assert_eq!(q.find_item(left.id).unwrap().1.end(), left.end() + actual);
        assert_eq!(q.find_item(right.id).unwrap().1.start, right.start + actual);
        assert_eq!(audio_left.end(), left.end() + actual);
        assert_eq!(audio_right.start, right.start + actual);
    }
}

#[test]
fn slide_moves_linked_audio_with_the_video() {
    let mut s = demo();
    let v = s.active_sequence().unwrap().video_tracks[0].items[1].clone();
    s.execute("timeline.slide", json!({"clip": v.id.0, "deltaFrames": 5})).unwrap();
    let q = s.active_sequence().unwrap();
    let (_, nv) = q.find_item(v.id).unwrap();
    let a = q.audio_tracks[0].items.iter().find(|i| i.link == v.link).unwrap();
    assert_eq!(nv.start, v.start + s.sequence_rate().tick_of(5));
    assert_eq!((a.start, a.source_in), (nv.start, nv.source_in), "linked audio slides too and stays in sync");
}

#[test]
fn slide_by_an_extreme_delta_stops_at_the_neighbours() {
    let mut s = demo();
    let v = s.active_sequence().unwrap().video_tracks[0].items[1].clone();
    for delta in [i64::MIN, i64::MAX] {
        s.execute("timeline.slide", json!({"clip": v.id.0, "delta": delta})).unwrap();
        let q = s.active_sequence().unwrap();
        let (_, nv) = q.find_item(v.id).unwrap();
        assert_eq!(nv.duration, v.duration, "slide keeps the clip's length (delta {delta})");
    }
}

#[test]
fn zero_fps_is_refused() {
    let mut s = demo();
    let rate = s.sequence_rate();
    assert!(s.execute("file.newSequence", json!({"name": "z", "fps": 0})).is_err());
    assert!(s.execute("sequence.settings", json!({"fps": 0})).is_err());
    assert!(s.execute("sequence.settings", json!({"fps": -24})).is_err());
    assert_eq!(s.sequence_rate(), rate, "the active sequence keeps its rate");
    s.execute("markers.markIn", json!({"time": 0})).unwrap();
}

#[test]
fn effects_and_keyframes() {
    let mut s = demo();
    let c = s.active_sequence().unwrap().video_tracks[0].items[1].id.0;
    s.execute("effects.apply", json!({"clips": [c], "effect": "Gaussian Blur"})).unwrap();
    s.execute("effects.setParam", json!({"clip": c, "effect": "gaussian_blur", "param": "blurriness", "value": 25.0})).unwrap();
    let q = s.active_sequence().unwrap();
    let it = q.find_item(assembly_project::ClipId(c)).unwrap().1;
    assert_eq!(it.effects[0].effect, "gaussian_blur", "standard effects render before intrinsics");
    assert_eq!(it.effects[0].params["blurriness"].value, assembly_project::ParamValue::Float(25.0));
    s.execute("effects.toggleAnimation", json!({"clip": c, "effect": "motion", "param": "scale"})).unwrap();
    let it = s.active_sequence().unwrap().find_item(assembly_project::ClipId(c)).unwrap().1.clone();
    assert!(it.effect("motion").unwrap().params["scale"].is_animated());
}

#[test]
fn set_param_merge_is_one_undo_step_and_keyframes_when_animated() {
    let mut s = demo();
    let c = s.active_sequence().unwrap().video_tracks[0].items[1].id.0;
    let motion = |s: &Session| s.active_sequence().unwrap().find_item(assembly_project::ClipId(c)).unwrap().1.effect("motion").unwrap().clone();
    let before = motion(&s).params.get("position").map(|p| p.value.clone());
    for x in [100.0, 120.0, 140.0] {
        s.execute("effects.setParam", json!({"clip": c, "effect": "motion", "param": "position", "value": [x, 200.0], "merge": "drag-1"})).unwrap();
        s.execute("effects.setParam", json!({"clip": c, "effect": "motion", "param": "scale", "value": x, "merge": "drag-1"})).unwrap();
    }
    let p = motion(&s).vec2_at("position", Tick(0));
    assert_eq!((p.x, p.y), (140.0, 200.0));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(motion(&s).params.get("position").map(|p| p.value.clone()), before, "one undo restores the whole drag");
    assert_eq!(motion(&s).f64_at("scale", Tick(0)), 100.0);
    // stopwatch on: the drag writes a keyframe at the playhead instead of the static value
    let start = s.active_sequence().unwrap().find_item(assembly_project::ClipId(c)).unwrap().1.start;
    s.execute("playhead.set", json!({"time": start.0})).unwrap();
    s.execute("effects.toggleAnimation", json!({"clip": c, "effect": "motion", "param": "rotation"})).unwrap();
    s.execute("playhead.set", json!({"time": start.0 + 254_016_000_000})).unwrap();
    s.execute("effects.setParam", json!({"clip": c, "effect": "motion", "param": "rotation", "value": 45.0, "merge": "drag-2"})).unwrap();
    s.execute("effects.setParam", json!({"clip": c, "effect": "motion", "param": "rotation", "value": 90.0, "merge": "drag-2"})).unwrap();
    let rot = &motion(&s).params["rotation"];
    assert_eq!(rot.keyframes.len(), 2, "{rot:?}");
}

#[test]
fn effect_reset_move_copy_paste() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let (a, b) = (q.video_tracks[0].items[1].id.0, q.video_tracks[0].items[2].id.0);
    let item = |s: &Session, c: u64| s.active_sequence().unwrap().find_item(assembly_project::ClipId(c)).unwrap().1.clone();
    s.execute("effects.apply", json!({"clips": [a], "effect": "gaussian_blur"})).unwrap();
    s.execute("effects.apply", json!({"clips": [a], "effect": "invert"})).unwrap();
    let ids = |it: &assembly_project::TrackItem| it.effects.iter().map(|e| e.effect.clone()).collect::<Vec<_>>();
    assert_eq!(&ids(&item(&s, a))[..2], ["gaussian_blur", "invert"]);
    // reorder: Invert above Gaussian Blur; intrinsics cannot move
    s.execute("effects.move", json!({"clip": a, "index": 1, "to": 0})).unwrap();
    assert_eq!(&ids(&item(&s, a))[..2], ["invert", "gaussian_blur"]);
    let motion = ids(&item(&s, a)).iter().position(|e| e == "motion").unwrap();
    assert!(s.execute("effects.move", json!({"clip": a, "index": motion, "to": 0})).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(&ids(&item(&s, a))[..2], ["gaussian_blur", "invert"]);
    // Reset keeps masks; an animated parameter gets a default keyframe at the playhead
    s.execute("timeline.select", json!({"clips": [a]})).unwrap();
    let start = item(&s, a).start;
    s.execute("playhead.set", json!({"time": start.0})).unwrap();
    s.execute("effects.setParam", json!({"clip": a, "effect": 0, "param": "blurriness", "value": 40.0})).unwrap();
    s.execute("masks.add", json!({"clip": a, "effect": 0, "shape": "ellipse"})).unwrap();
    s.execute("effects.toggleAnimation", json!({"clip": a, "effect": 0, "param": "blurriness"})).unwrap();
    s.execute("playhead.set", json!({"time": start.0 + 254_016_000_000})).unwrap();
    s.execute("effects.reset", json!({"clip": a, "index": 0})).unwrap();
    let e = item(&s, a).effects[0].clone();
    assert_eq!(e.masks.len(), 1, "masks survive Reset");
    let k = &e.params["blurriness"].keyframes;
    assert_eq!(k.len(), 2, "{k:?}");
    assert_eq!(k[1].value, assembly_project::ParamValue::Float(0.0));
    assert_eq!(k[0].value, assembly_project::ParamValue::Float(40.0));
    // per-parameter reset on a static value
    s.execute("effects.setParam", json!({"clip": a, "effect": "motion", "param": "scale", "value": 50.0})).unwrap();
    s.execute("effects.setParam", json!({"clip": a, "effect": "motion", "param": "rotation", "value": 10.0})).unwrap();
    s.execute("effects.reset", json!({"clip": a, "index": motion, "param": "scale"})).unwrap();
    let m = item(&s, a).effect("motion").unwrap().clone();
    assert_eq!(m.f64_at("scale", Tick(0)), 100.0);
    assert_eq!(m.f64_at("rotation", Tick(0)), 10.0, "only the named parameter resets");
    assert!(s.execute("effects.reset", json!({"clip": a, "index": motion, "param": "nope"})).is_err());
    // copy Gaussian Blur + Invert, paste onto clip b: appended before b's intrinsics, keyframes retimed
    assert!(s.execute("effects.paste", json!({"clips": [b]})).is_err(), "nothing copied yet");
    s.execute("effects.copy", json!({"clip": a, "indices": [0, 1]})).unwrap();
    let before = item(&s, b).effects.len();
    s.execute("effects.paste", json!({"clips": [b]})).unwrap();
    let ib = item(&s, b);
    assert_eq!(ib.effects.len(), before + 2);
    assert_eq!(&ids(&ib)[..2], ["gaussian_blur", "invert"]);
    let k0 = ib.effects[0].params["blurriness"].keyframes[0].time;
    assert_eq!(k0, ib.source_in, "first keyframe lands at b's start");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(item(&s, b).effects.len(), before, "paste is one undo step");
}

#[test]
fn transitions_and_markers() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let cut = q.video_tracks[0].items[2].start;
    s.execute("playhead.set", json!({"time": cut.0})).unwrap();
    s.execute("sequence.applyVideoTransition", json!({"effect": "wipe"})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].transitions.iter().any(|t| t.effect.effect == "wipe"));
    let n = q.markers.len();
    s.execute("markers.add", json!({"name": "Test"})).unwrap();
    assert_eq!(s.active_sequence().unwrap().markers.len(), n + 1);
}

/// DECISIONS (the reference editor): Cmd+D with clips selected applies at the selected clips' edit point nearest
/// the playhead (targeting ignored); with nothing selected, at the playhead's edit on targeted tracks.
#[test]
fn apply_video_transition_uses_the_selected_clips() {
    let mut s = demo();
    let q = s.active_sequence().unwrap().clone();
    let (far, near) = (q.video_tracks[0].items[1].clone(), q.video_tracks[0].items[4].clone());
    let has_at = |s: &Session, cut: Tick| s.active_sequence().unwrap().video_tracks[0].transitions.iter().any(|t| t.start <= cut && t.end() >= cut);
    assert!(!has_at(&s, near.start), "fixture: the playhead's cut starts without a transition");
    s.execute("playhead.set", json!({"time": near.start.0})).unwrap();
    s.execute("timeline.select", json!({"clips": [far.id.0], "linked": false})).unwrap();
    let n = s.history.undo.len();
    let r = s.execute("sequence.applyVideoTransition", json!({})).unwrap();
    let q2 = s.active_sequence().unwrap();
    let tr = q2.video_tracks[0].transitions.iter().find(|t| Some(t.id.0) == r["transition"].as_u64()).unwrap();
    assert!(tr.from == Some(far.id) || tr.to == Some(far.id), "on the selected clip's edge: {r}");
    assert!(!has_at(&s, near.start), "not at the playhead's cut");
    assert_eq!(s.history.undo.len(), n + 1);
    s.execute("edit.undo", json!({})).unwrap();
    // nothing selected: the playhead's cut, as before
    s.execute("timeline.select", json!({"clips": []})).unwrap();
    s.execute("sequence.applyVideoTransition", json!({})).unwrap();
    assert!(has_at(&s, near.start));
}

#[test]
fn every_video_transition_applies_via_command() {
    let mut s = demo();
    let cut = s.active_sequence().unwrap().video_tracks[0].items[2].start;
    s.execute("playhead.set", json!({"time": cut.0})).unwrap();
    let defs: Vec<_> =
        assembly_project::effect_defs().iter().filter(|d| d.kind == assembly_project::EffectKind::VideoTransition && d.category[0] != "Obsolete").collect();
    assert_eq!(defs.len(), 84 + 21);
    for (i, d) in defs.iter().enumerate() {
        // alternate id and display-name lookups
        let name = if i % 2 == 0 { d.id } else { d.name };
        let r = s.execute("sequence.applyVideoTransition", json!({"effect": name})).unwrap_or_else(|e| panic!("{}: {e}", d.id));
        let q = s.active_sequence().unwrap();
        let tr = q.video_tracks[0].transitions.iter().find(|t| t.id.0 == r["transition"].as_u64().unwrap()).unwrap();
        assert_eq!(tr.effect.effect, d.id);
        // rendering the middle of the transition works through the engine
        let mid = tr.start + tr.duration.mul_ratio(1, 2);
        s.execute("playhead.set", json!({"time": mid.0})).unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().video_tracks[0].transitions.iter().all(|t| t.id.0 != r["transition"].as_u64().unwrap()));
        s.execute("playhead.set", json!({"time": cut.0})).unwrap();
    }
    // names shared with video effects resolve to the transition here
    let r = s.execute("sequence.applyVideoTransition", json!({"effect": "Mosaic"})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].transitions.iter().any(|t| t.id.0 == r["transition"].as_u64().unwrap() && t.effect.effect == "mosaic_transition"));
    assert!(s.execute("sequence.applyVideoTransition", json!({"effect": "Constant Power"})).is_err());
}

#[test]
fn transition_params_and_reverse_via_commands() {
    let mut s = demo();
    let cut = s.active_sequence().unwrap().video_tracks[0].items[2].start;
    s.execute("playhead.set", json!({"time": cut.0})).unwrap();
    let r = s
        .execute(
            "sequence.applyVideoTransition",
            json!({"effect": "Iris Round", "params": {"border_width": 12.0, "border_color": "#ff0000", "antialias": "High"}, "reverse": true}),
        )
        .unwrap();
    let id = r["transition"].as_u64().unwrap();
    let find = |s: &Session| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned().unwrap();
    let tr = find(&s);
    assert!(tr.reverse);
    assert_eq!(tr.effect.params["border_width"].value, assembly_project::ParamValue::Float(12.0));
    assert_eq!(tr.effect.params["antialias"].value, assembly_project::ParamValue::Choice(3));
    s.execute("sequence.setTransition", json!({"transition": id, "params": {"center": [100.0, 50.0], "border_width": 9999.0}, "reverse": false})).unwrap();
    let tr = find(&s);
    assert!(!tr.reverse);
    assert_eq!(tr.effect.params["border_width"].value, assembly_project::ParamValue::Float(200.0), "clamped to the range");
    assert!(s.execute("sequence.setTransition", json!({"transition": id, "params": {"nope": 1}})).is_err());
    assert!(s.execute("sequence.setTransition", json!({"transition": id, "params": {"antialias": "Ultra"}})).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    assert!(find(&s).reverse, "setTransition is one undo step");
    s.execute("sequence.setTransition", json!({"transition": id, "reset": true})).unwrap();
    assert_eq!(find(&s).effect.params["border_width"].value, assembly_project::ParamValue::Float(0.0));
    let seq = s.execute("sequence.inspect", json!({})).unwrap();
    let js = seq["video"][0]["transitions"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone();
    assert_eq!(js["effect"], "iris_round");
    assert!(js["params"]["border_width"].is_object() || js["params"]["border_width"].is_number(), "{js}");
}

#[test]
fn transition_alignment_places_and_renders_relative_to_the_cut() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let (a, b) = (q.video_tracks[0].items[1].clone(), q.video_tracks[0].items[2].clone());
    assert_eq!(a.end(), b.start, "demo has a two-sided cut");
    let cut = b.start;
    let fd = s.sequence_rate().frame_duration();
    let frame = |s: &mut Session, t: Tick| {
        s.set_playhead(t);
        s.render_program(0.125).unwrap().px
    };
    let plain_before = frame(&mut s, cut - fd);
    let plain_after = frame(&mut s, cut);
    assert_ne!(plain_before, plain_after, "the two clips look different");
    let find = |s: &Session, id: u64| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned().unwrap();
    s.set_playhead(cut);
    for (align, label) in [("start", "Start at Cut"), ("end", "End at Cut"), ("center", "Center at Cut")] {
        let id = s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 10, "align": align})).unwrap()["transition"]
            .as_u64()
            .unwrap();
        let tr = find(&s, id);
        assert_eq!(tr.duration, Tick(fd.0 * 10));
        assert_eq!(tr.align.label(), label);
        let expect = match align {
            "start" => cut,
            "end" => cut - Tick(fd.0 * 10),
            _ => cut - Tick(fd.0 * 5),
        };
        assert_eq!(tr.start, expect, "{align}");
        // pixels: the frame before the cut is untouched only when the transition starts at the cut
        let before = frame(&mut s, cut - fd);
        assert_eq!(before == plain_before, align == "start", "{align}: frame before the cut");
        // and the frame at the cut is pure B only when the transition ends at the cut
        let at = frame(&mut s, cut);
        assert_eq!(at == plain_after, align == "end", "{align}: frame at the cut");
        s.set_playhead(cut);
        s.execute("edit.undo", json!({})).unwrap();
    }
    // changing the alignment later moves it (one undo step); a single-sided fade keeps its side
    let id = s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 10})).unwrap()["transition"].as_u64().unwrap();
    s.execute("sequence.setTransition", json!({"transition": id, "align": "end"})).unwrap();
    assert_eq!((find(&s, id).start, find(&s, id).duration), (cut - Tick(fd.0 * 10), Tick(fd.0 * 10)));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(find(&s, id).start, cut - Tick(fd.0 * 5));
    assert!(s.execute("sequence.setTransition", json!({"transition": id, "align": "sideways"})).is_err());
    let first = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    let fade = s.execute("sequence.applyVideoTransition", json!({"clip": first.id.0, "edge": "in", "frames": 10, "align": "end"})).unwrap()["transition"]
        .as_u64()
        .unwrap();
    assert_eq!((find(&s, fade).start, find(&s, fade).align.label()), (first.start, "Start at Cut"), "a fade in starts at the clip");
}

#[test]
fn transition_duration_is_set_clamped_and_undoable() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let (a, b) = (q.video_tracks[0].items[1].clone(), q.video_tracks[0].items[2].clone());
    let fd = s.sequence_rate().frame_duration();
    s.set_playhead(b.start);
    let id = s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 10})).unwrap()["transition"].as_u64().unwrap();
    let find = |s: &Session| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned().unwrap();
    s.execute("sequence.setTransition", json!({"transition": id, "frames": 20})).unwrap();
    assert_eq!((find(&s).start, find(&s).duration), (b.start - Tick(fd.0 * 10), Tick(fd.0 * 20)), "stays centred");
    s.execute("sequence.setTransition", json!({"transition": id, "duration": Tick(fd.0 * 7).0, "align": "start"})).unwrap();
    assert_eq!((find(&s).start, find(&s).duration), (b.start, Tick(fd.0 * 7)));
    // never longer than the clips it covers, never shorter than a frame
    s.execute("sequence.setTransition", json!({"transition": id, "frames": 1_000_000})).unwrap();
    assert_eq!(find(&s).duration, b.duration);
    s.execute("sequence.setTransition", json!({"transition": id, "align": "center", "frames": 1_000_000})).unwrap();
    assert_eq!(find(&s).duration, Tick(a.duration.0.min(b.duration.0) * 2));
    s.execute("sequence.setTransition", json!({"transition": id, "frames": 0})).unwrap();
    assert_eq!(find(&s).duration, fd);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(find(&s).duration, Tick(a.duration.0.min(b.duration.0) * 2), "each change is one undo step");
}

#[test]
fn select_and_clear_a_transition() {
    let mut s = demo();
    let id = s.active_sequence().unwrap().video_tracks[0].transitions[0].id.0;
    let n = s.active_sequence().unwrap().video_tracks[0].transitions.len();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    s.execute("timeline.select", json!({"clips": [clip]})).unwrap();
    s.execute("timeline.selectTransition", json!({"transition": id})).unwrap();
    assert!(s.state.selection.is_empty(), "replaces the clip selection");
    assert_eq!(s.state.selected_transition.map(|t| t.0), Some(id));
    assert!(s.execute("timeline.selectTransition", json!({"transition": 999_999_999})).is_err());
    s.execute("edit.clear", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions.len(), n - 1);
    assert!(s.state.selected_transition.is_none());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions.len(), n, "one undo step");
    // selecting a clip drops the transition selection; Clear then removes the clip, not the transition
    s.execute("timeline.selectTransition", json!({"transition": id})).unwrap();
    s.execute("timeline.select", json!({"clips": [clip]})).unwrap();
    assert!(s.state.selected_transition.is_none());
    s.execute("timeline.selectTransition", json!({"transition": null})).unwrap();
    assert!(s.execute("edit.clear", json!({})).is_err(), "nothing selected");
}

#[test]
fn shift_select_transitions_and_set_one_duration_for_all() {
    let mut s = demo();
    let fd = s.sequence_rate().frame_duration();
    let q = s.active_sequence().unwrap();
    let (b, c) = (q.video_tracks[0].items[2].start, q.video_tracks[0].items[4].start);
    s.set_playhead(b);
    let t1 = s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 10})).unwrap()["transition"].as_u64().unwrap();
    s.set_playhead(c);
    let t2 = s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 10})).unwrap()["transition"].as_u64().unwrap();
    s.execute("sequence.setTransition", json!({"transition": t2, "align": "start"})).unwrap();
    let find = |s: &Session, id: u64| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned();
    assert!(s.execute("sequence.setTransitionDuration", json!({"frames": 20})).is_err(), "disabled with nothing selected");
    s.execute("timeline.selectTransition", json!({"transition": t1})).unwrap();
    let r = s.execute("timeline.selectTransition", json!({"transition": t2, "add": true})).unwrap();
    assert_eq!(r["transitions"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(s.state.selected_transition.map(|t| t.0), Some(t2), "the newest is the primary");
    s.execute("sequence.setTransitionDuration", json!({"frames": 20})).unwrap();
    let (a1, a2) = (find(&s, t1).unwrap(), find(&s, t2).unwrap());
    assert_eq!((a1.duration, a1.start), (Tick(fd.0 * 20), b - Tick(fd.0 * 10)), "centred one stays centred");
    assert_eq!((a2.duration, a2.start), (Tick(fd.0 * 20), c), "Start at Cut one keeps its alignment");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!((find(&s, t1).unwrap().duration, find(&s, t2).unwrap().duration), (Tick(fd.0 * 10), Tick(fd.0 * 10)), "one undo step");
    // Shift-click again toggles it out; Clear removes every selected transition
    s.execute("timeline.selectTransition", json!({"transition": t1, "add": true})).unwrap();
    assert_eq!(s.state.selected_transition.map(|t| t.0), Some(t2));
    s.execute("timeline.selectTransition", json!({"transition": t1, "add": true})).unwrap();
    s.execute("edit.clear", json!({})).unwrap();
    assert!(find(&s, t1).is_none() && find(&s, t2).is_none(), "both cleared");
    assert!(s.state.more_transitions.is_empty());
    s.execute("edit.undo", json!({})).unwrap();
    assert!(find(&s, t1).is_some() && find(&s, t2).is_some(), "one undo step");
    // hostile params
    assert!(s.execute("sequence.setTransitionDuration", json!({"transitions": [999_999_999], "frames": 5})).is_err());
    assert!(s.execute("sequence.setTransitionDuration", json!({"transitions": [t1]})).is_err(), "needs a duration");
    s.execute("sequence.setTransitionDuration", json!({"transitions": [t1], "frames": -5})).unwrap();
    assert_eq!(find(&s, t1).unwrap().duration, fd, "never shorter than a frame");
}

#[test]
fn copy_and_paste_a_transition_at_edit_points_clips_or_the_playhead() {
    let mut s = demo();
    let items = s.active_sequence().unwrap().video_tracks[0].items.clone();
    let trs = |s: &Session| s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    s.set_playhead(items[2].start);
    let id = s
        .execute(
            "sequence.applyVideoTransition",
            json!({"effect": "iris_round", "frames": 12, "align": "start", "reverse": true, "params": {"border_width": 7.0}}),
        )
        .unwrap()["transition"]
        .as_u64()
        .unwrap();
    let src = trs(&s).into_iter().find(|t| t.id.0 == id).unwrap();
    assert!(s.execute("edit.copy", json!({})).is_err(), "nothing selected");
    s.execute("timeline.selectTransition", json!({"transition": id})).unwrap();
    s.execute("edit.copy", json!({})).unwrap();
    assert!(s.state.clipboard.is_empty() && s.state.transition_clipboard.is_some());
    // Debug strings: the default iris centre is NaN (= frame centre), which never compares equal
    let same = |t: &assembly_project::Transition| {
        format!("{:?}", (&t.effect, t.duration, t.align, t.reverse)) == format!("{:?}", (&src.effect, src.duration, src.align, src.reverse))
    };
    // selected edit point: the transition lands there
    s.execute("trim.selectEditPoint", json!({"clip": items[4].id.0, "edge": "in", "kind": "roll"})).unwrap();
    let undo = s.history.undo.len();
    s.execute("edit.paste", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let at = trs(&s).into_iter().find(|t| t.to == Some(items[4].id)).unwrap();
    assert!(same(&at), "same transition, duration, alignment, reverse and settings: {at:?}");
    assert_eq!(at.start, items[4].start, "Start at Cut kept");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!trs(&s).iter().any(|t| t.to == Some(items[4].id)));
    // selected clip: both of its edges (its in point already has a Dip to Black: replaced)
    s.state.edit_points.clear();
    s.execute("timeline.select", json!({"clips": [items[3].id.0], "linked": false})).unwrap();
    s.execute("edit.paste", json!({})).unwrap();
    let t = trs(&s);
    assert!(t.iter().any(|x| x.to == Some(items[3].id) && same(x)) && t.iter().any(|x| x.from == Some(items[3].id) && same(x)), "{t:?}");
    s.execute("edit.undo", json!({})).unwrap();
    // nothing selected: the edit nearest the playhead on the targeted tracks
    s.execute("timeline.select", json!({"clips": []})).unwrap();
    s.set_playhead(items[5].start);
    s.execute("edit.paste", json!({})).unwrap();
    assert!(trs(&s).iter().any(|x| x.to == Some(items[5].id) && same(x)));
    // copying clips replaces the copied transition
    s.execute("timeline.select", json!({"clips": [items[1].id.0]})).unwrap();
    s.execute("edit.copy", json!({})).unwrap();
    assert!(s.state.transition_clipboard.is_none() && !s.state.clipboard.is_empty());
}

#[test]
fn moving_a_transition_off_centre_is_custom_start_within_its_clips() {
    let mut s = demo();
    let b = s.active_sequence().unwrap().video_tracks[0].items[4].clone();
    let fd = s.sequence_rate().frame_duration();
    s.set_playhead(b.start);
    let id = s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 10})).unwrap()["transition"].as_u64().unwrap();
    let find = |s: &Session| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned().unwrap();
    let set = |s: &mut Session, p: Value| s.execute("sequence.setTransition", p).unwrap()["align"].clone();
    // 2 frames before the cut: Custom Start, one undo step
    let undo = s.history.undo.len();
    assert_eq!(set(&mut s, json!({"transition": id, "start": (b.start - Tick(fd.0 * 2)).0})), "Custom Start");
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!((find(&s).start, find(&s).align), (b.start - Tick(fd.0 * 2), assembly_project::TransitionAlign::CustomStart));
    // a duration change keeps the custom start
    set(&mut s, json!({"transition": id, "frames": 12}));
    assert_eq!((find(&s).start, find(&s).duration), (b.start - Tick(fd.0 * 2), Tick(fd.0 * 12)));
    // dragged past the cut it stops where it still covers it (Start at Cut / End at Cut)
    assert_eq!(set(&mut s, json!({"transition": id, "start": (b.start + Tick(fd.0 * 30)).0})), "Start at Cut");
    assert_eq!(find(&s).start, b.start);
    assert_eq!(set(&mut s, json!({"transition": id, "start": (b.start - Tick(fd.0 * 300)).0})), "End at Cut");
    assert_eq!(find(&s).end(), b.start);
    // back to centre by the menu
    assert_eq!(set(&mut s, json!({"transition": id, "align": "center"})), "Center at Cut");
    // a single-sided transition cannot move off its clip edge
    let last = s.active_sequence().unwrap().video_tracks[0].items.last().cloned().unwrap();
    let fade = s.execute("sequence.applyVideoTransition", json!({"clip": last.id.0, "edge": "out"})).unwrap()["transition"].as_u64().unwrap();
    assert!(s.execute("sequence.setTransition", json!({"transition": fade, "start": last.start.0})).is_err());
}

#[test]
fn duplicate_a_transition_onto_another_edit() {
    let mut s = demo();
    let items = s.active_sequence().unwrap().video_tracks[0].items.clone();
    s.set_playhead(items[4].start);
    let id = s
        .execute("sequence.applyVideoTransition", json!({"effect": "iris_round", "frames": 8, "reverse": true, "params": {"border_width": 5.0}}))
        .unwrap()["transition"]
        .as_u64()
        .unwrap();
    let undo = s.history.undo.len();
    let r = s.execute("sequence.duplicateTransition", json!({"transition": id, "clip": items[5].id.0, "edge": "in", "align": "end"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let q = s.active_sequence().unwrap();
    let (src, dup) = (
        q.video_tracks[0].transitions.iter().find(|t| t.id.0 == id).unwrap(),
        q.video_tracks[0].transitions.iter().find(|t| t.id.0 == r["transitions"][0].as_u64().unwrap()).unwrap(),
    );
    assert_eq!((dup.to, dup.end(), dup.duration, dup.reverse), (Some(items[5].id), items[5].start, src.duration, true));
    assert_eq!(format!("{:?}", dup.effect), format!("{:?}", src.effect), "same settings");
    assert!(s.execute("sequence.duplicateTransition", json!({"transition": id, "clip": items[5].id.0, "edge": "middle"})).is_err());
    assert!(s.execute("sequence.duplicateTransition", json!({"transition": 999_999, "clip": items[5].id.0, "edge": "in"})).is_err());
}

#[test]
fn single_sided_transition_on_a_two_clip_cut() {
    let mut s = demo();
    let items = s.active_sequence().unwrap().video_tracks[0].items.clone();
    let (a, b) = (&items[3], &items[4]);
    assert_eq!(a.end(), b.start);
    let r = s.execute("sequence.applyVideoTransition", json!({"clip": b.id.0, "edge": "in", "single": true, "frames": 10})).unwrap();
    let id = r["transition"].as_u64().unwrap();
    let find = |s: &Session, id: u64| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned().unwrap();
    let t = find(&s, id);
    assert_eq!((t.from, t.to, t.start, t.align), (None, Some(b.id), b.start, assembly_project::TransitionAlign::StartAtCut));
    let r = s.execute("sequence.applyVideoTransition", json!({"clip": a.id.0, "edge": "out", "single": true, "frames": 10})).unwrap();
    let t = find(&s, r["transition"].as_u64().unwrap());
    assert_eq!((t.from, t.to, t.end()), (Some(a.id), None, a.end()));
    // without `single` the cut gets one two-sided transition again
    let r = s.execute("sequence.applyVideoTransition", json!({"clip": b.id.0, "edge": "in"})).unwrap();
    let t = find(&s, r["transition"].as_u64().unwrap());
    assert_eq!((t.from, t.to), (Some(a.id), Some(b.id)));
}

#[test]
fn replacing_a_transition_keeps_duration_alignment_and_reverse() {
    let mut s = demo();
    let b = s.active_sequence().unwrap().video_tracks[0].items[2].clone();
    s.set_playhead(b.start);
    let id =
        s.execute("sequence.applyVideoTransition", json!({"effect": "cross_dissolve", "frames": 12, "align": "start", "reverse": true})).unwrap()["transition"]
            .as_u64()
            .unwrap();
    let find = |s: &Session| s.active_sequence().unwrap().video_tracks[0].transitions.iter().find(|t| t.id.0 == id).cloned().unwrap();
    let before = find(&s);
    s.execute("sequence.setTransition", json!({"transition": id, "effect": "Iris Round"})).unwrap();
    let after = find(&s);
    assert_eq!(after.effect.effect, "iris_round");
    assert_eq!((after.start, after.duration, after.align, after.reverse), (before.start, before.duration, before.align, before.reverse));
    assert!(s.execute("sequence.setTransition", json!({"transition": id, "effect": "Constant Power"})).is_err(), "audio onto video");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(find(&s).effect.effect, "cross_dissolve");
}

#[test]
fn shift_d_command_applies_to_selected_clips_or_edit_points() {
    let mut s = demo();
    assert!(s.execute("trim.applyDefaultTransition", json!({})).is_err(), "nothing selected");
    let q = s.active_sequence().unwrap();
    let clip = q.video_tracks[0].items[4].clone();
    let prev = q.video_tracks[0].items[3].id.0;
    let n = q.video_tracks[0].transitions.len();
    // (with its butted neighbour: The reference editor skips a cut against an unselected clip)
    s.execute("timeline.select", json!({"clips": [prev, clip.id.0], "linked": false})).unwrap();
    s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].transitions.len() > n);
    assert!(q.video_tracks[0].transitions.iter().any(|t| t.to == Some(clip.id)));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions.len(), n, "one undo step");
    // edit points (trim mode) still work
    let other = s.active_sequence().unwrap().video_tracks[0].items[3].id.0;
    s.execute("trim.selectEditPoint", json!({"clip": other, "edge": "out", "kind": "roll"})).unwrap();
    assert!(s.state.selection.is_empty() || s.state.edit_points.len() == 1);
    s.state.selection.clear();
    s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().video_tracks[0].transitions.iter().any(|t| t.from.map(|c| c.0) == Some(other)));
}

#[test]
fn cmd_d_uses_the_nearest_edit_on_every_targeted_track() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let seq = s.state.active_sequence.unwrap();
    let (a, b) = (q.video_tracks[0].items[3].clone(), q.video_tracks[0].items[4].clone());
    let fd = s.sequence_rate().frame_duration();
    let v2 = q.video_tracks.get(1).map(|t| t.id).expect("demo has V2");
    // a clip on V2 starting 10 frames after V1's cut
    s.execute("timeline.place", json!({"item": a.item.0, "track": "V2", "time": (b.start + Tick(fd.0 * 10)).0})).unwrap();
    // nothing selected (placing selects the new clip, and Cmd+D then acts on the selection)
    s.execute("timeline.select", json!({"clips": []})).unwrap();
    let mut tg = s.targeting();
    if !tg.targeted.contains(&v2) {
        tg.targeted.push(v2);
    }
    s.state.targeting.insert(seq, tg);
    // 6 frames after the cut (used to need to be within 3 frames)
    s.set_playhead(b.start + Tick(fd.0 * 6));
    let r = s.execute("sequence.applyVideoTransition", json!({"frames": 4})).unwrap();
    assert_eq!(r["transitions"].as_array().unwrap().len(), 2, "{r}");
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].transitions.iter().any(|t| t.from == Some(a.id) && t.to == Some(b.id)), "V1: the cut");
    let placed = q.video_tracks[1].items.iter().find(|i| i.start == b.start + Tick(fd.0 * 10)).unwrap().id;
    assert!(q.video_tracks[1].transitions.iter().any(|t| t.to == Some(placed) && t.from.is_none()), "V2: its nearest edge (a fade in)");
    s.execute("edit.undo", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[1].transitions.is_empty() && !q.video_tracks[0].transitions.iter().any(|t| t.to == Some(b.id)), "one undo step");
}

#[test]
fn transitions_without_handles_report_insufficient_media() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    let q = s.active_sequence().unwrap();
    let (a, b) = (q.video_tracks[0].items[3].clone(), q.video_tracks[0].items[4].clone());
    let fd = s.sequence_rate().frame_duration();
    // plenty of media: no warning
    s.set_playhead(b.start);
    let r = s.execute("sequence.applyVideoTransition", json!({"frames": 10})).unwrap();
    assert!(r.get("warning").is_none(), "{r}");
    s.execute("edit.undo", json!({})).unwrap();
    // make both clips real movies with no handles: A's media ends at its Out, B starts at frame 0
    for (item, dur) in [(a.item, a.source_out()), (b.item, Tick(b.duration.0 + b.source_in.0))] {
        if let Some(assembly_project::ItemKind::Media(m)) = std::sync::Arc::make_mut(&mut s.project).item_mut(item).map(|i| &mut i.kind) {
            m.info.kind = assembly_media::MediaKind::Movie;
            m.info.duration = if a.item == b.item { a.source_out().max(Tick(b.duration.0 + b.source_in.0)) } else { dur };
        }
    }
    if let Some(it) = std::sync::Arc::make_mut(&mut s.project).sequence_mut(seq).and_then(|q| q.video_tracks[0].item_mut(b.id)) {
        it.source_in = Tick::ZERO;
    }
    let r = s.execute("sequence.applyVideoTransition", json!({"frames": 10})).unwrap();
    assert_eq!(r["warning"], crate::commands::INSUFFICIENT_MEDIA, "{r}");
    let q = s.active_sequence().unwrap();
    let tr = q.video_tracks[0].transitions.iter().find(|t| t.to == Some(b.id)).unwrap();
    let (head, tail) = crate::commands::transition_shortfall(&s, &q.video_tracks[0], tr);
    assert_eq!(head, b.start - tr.start, "all of B before its In point repeats its first frame");
    if a.item != b.item {
        assert_eq!(tail, tr.end() - a.end());
    }
    assert!(head > Tick::ZERO && head <= Tick(fd.0 * 5) + fd);
    // Apply Default Transitions to Selection (Shift+D) passes the warning on too
    s.execute("edit.undo", json!({})).unwrap();
    // (both clips of the cut: The reference editor skips a cut against an unselected clip)
    s.execute("timeline.select", json!({"clips": [a.id.0, b.id.0], "linked": false})).unwrap();
    let r = s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    assert_eq!(r["warning"], crate::commands::INSUFFICIENT_MEDIA, "{r}");
}

#[test]
fn effects_list_reports_transition_folders() {
    let s = demo();
    let mut s = s;
    let all = s.execute("effects.list", json!({"kind": "VideoTransition"})).unwrap();
    let all = all.as_array().unwrap();
    assert!(all.iter().all(|e| e["kind"] == "VideoTransition" && e["folder"].is_string()));
    let wipes = s.execute("effects.list", json!({"folder": "Video Transitions/Wipe", "detail": true})).unwrap();
    let wipes = wipes.as_array().unwrap();
    assert_eq!(wipes.len(), 9);
    let lw = wipes.iter().find(|e| e["id"] == "linear_wipe").unwrap();
    assert_eq!(lw["folder"], "Wipe");
    assert_eq!(lw["path"], "Video Transitions/Wipe");
    let aa = lw["paramInfo"].as_array().unwrap().iter().find(|p| p["id"] == "antialias").unwrap();
    assert_eq!(aa["type"], "choice");
    assert_eq!(aa["options"].as_array().unwrap().len(), 4);
    let legacy = s.execute("effects.list", json!({"folder": "Legacy/Video Transitions"})).unwrap();
    assert_eq!(legacy.as_array().unwrap().len(), 21);
    // the default transition accepts names shared with video effects
    s.execute("effects.setDefaultTransition", json!({"effect": "Mosaic"})).unwrap();
    assert_eq!(s.state.default_video_transition, "mosaic_transition");
}

#[test]
fn commands_are_unique_and_described() {
    let mut ids = std::collections::HashSet::new();
    for c in command_specs() {
        assert!(ids.insert(c.id), "duplicate {}", c.id);
    }
    assert!(command_specs().len() > 90, "{}", command_specs().len());
    let s = demo();
    let list = commands::inspect_project(&s);
    assert!(list["root"]["children"].as_array().unwrap().len() >= 4);
}

#[test]
fn save_and_open_roundtrip() {
    let dir = std::env::temp_dir().join(format!("fc-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("demo.assembly").to_string_lossy().to_string();
    let mut s = demo();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    assert!(!s.is_dirty());
    let mut t = Session::default();
    t.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(*t.project, *s.project);
    // media re-created from generator refs
    assert!(t.render_program(0.1).is_some());
    std::fs::remove_dir_all(dir).ok();
}

/// Demo project with sync lock off on every track except V1/A1 (the A2 score spans every cut).
fn demo_unlocked() -> Session {
    let mut s = demo();
    for t in ["V2", "V3", "A2", "A3"] {
        let _ = s.execute("timeline.setTrack", json!({"track": t, "syncLock": false}));
    }
    s
}

fn v1(s: &Session) -> Vec<(u64, Tick, Tick)> {
    s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| (i.id.0, i.start, i.end())).collect()
}

#[test]
fn trim_mode_roll_ripple_and_toggle() {
    let mut s = demo_unlocked();
    let rate = s.sequence_rate();
    let clips = v1(&s);
    // park near the first V1 cut and pick it as a roll
    let cut = clips[0].2;
    s.execute("playhead.set", json!({"time": (cut + rate.tick_of(2)).0})).unwrap();
    let r = s.execute("trim.selectNearest", json!({"kind": "roll"})).unwrap();
    assert!(!r["editPoints"].as_array().unwrap().is_empty());
    let dur_before = s.active_sequence().unwrap().duration();
    s.execute("trim.forwardMany", json!({})).unwrap();
    let after = v1(&s);
    let left = after.iter().find(|c| c.0 == clips[0].0).unwrap();
    assert_eq!(left.2, cut + rate.tick_of(5), "roll moved the cut 5 frames later");
    assert_eq!(s.active_sequence().unwrap().duration(), dur_before, "roll keeps the duration");
    // toggle Roll -> Trim -> Ripple; ripple backward shortens the sequence
    s.execute("trim.toggleType", json!({})).unwrap();
    s.execute("trim.toggleType", json!({})).unwrap();
    assert_eq!(s.state.edit_points[0].kind, crate::trim::TrimKind::Ripple);
    let d0 = s.active_sequence().unwrap().duration();
    s.execute("trim.backward", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().duration() <= d0, "ripple trim back must not lengthen");
    s.execute("trim.clear", json!({})).unwrap();
    assert!(s.execute("trim.forward", json!({})).is_err(), "disabled without edit points");
}

#[test]
fn ripple_trim_to_playhead_q_w() {
    let mut s = demo_unlocked();
    let rate = s.sequence_rate();
    let clips = v1(&s);
    let (id, start, end) = clips[1];
    let d0 = s.active_sequence().unwrap().duration();
    // W: ripple trim the end of the clip under the playhead to the playhead
    let ph = start + rate.tick_of(10);
    s.execute("playhead.set", json!({"time": ph.0})).unwrap();
    s.execute("trim.rippleNext", json!({})).unwrap();
    let c = v1(&s).into_iter().find(|c| c.0 == id).unwrap();
    assert_eq!(c.2, ph, "clip now ends at the playhead");
    assert_eq!(s.active_sequence().unwrap().duration(), d0 - (end - ph), "later material rippled left");
    // Q: ripple trim the start of the (new) clip under the playhead to the playhead
    let (_, start2, end2) = v1(&s)[2];
    let d1 = s.active_sequence().unwrap().duration();
    let ph2 = start2 + rate.tick_of(6);
    s.execute("playhead.set", json!({"time": ph2.0})).unwrap();
    s.execute("trim.ripplePrevious", json!({})).unwrap();
    let c2 = v1(&s).into_iter().find(|c| c.1 == start2).expect("a clip still starts at the old edit");
    assert_eq!(c2.2, end2 - rate.tick_of(6), "its head (6 frames) was removed");
    assert_eq!(s.active_sequence().unwrap().duration(), d1 - rate.tick_of(6));
    assert_eq!(s.playhead(), start2, "playhead parks on the new edit");
}

/// W with the playhead in a gap on a targeted track removes only the rest of the gap, not everything up to
/// another track's next edit (product decision 2026-11-30: 28 s of an edit were removed).
#[test]
fn ripple_trim_next_in_a_gap_removes_only_the_rest_of_the_gap() {
    let mut s = demo_unlocked();
    let rate = s.sequence_rate();
    let (id, start, _) = v1(&s)[2];
    // A one-second gap on V1/A1 before clip 2 (its head trimmed, nothing moves).
    s.execute("timeline.trim", json!({"clip": id, "edge": "in", "deltaFrames": 24})).unwrap();
    let gap_end = start + rate.tick_of(24);
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == id).unwrap().1, gap_end);
    // The music on A2 spans the gap and the whole edit: targeted, its far end must not be the next edit.
    s.execute("timeline.setTargeting", json!({"track": "A2", "targeted": true})).unwrap();
    // The V2 overlay's own end is near the playhead: not targeted here, so the gap's end is the next edit.
    s.execute("timeline.setTargeting", json!({"track": "V2", "targeted": false})).unwrap();
    let end0 = v1(&s).last().unwrap().2;
    let ph = start + rate.tick_of(10);
    s.execute("playhead.set", json!({"time": ph.0})).unwrap();
    s.execute("trim.rippleNext", json!({})).unwrap();
    assert_eq!(v1(&s).into_iter().find(|c| c.0 == id).unwrap().1, ph, "the clip after the gap now starts at the playhead");
    assert_eq!(v1(&s).last().unwrap().2, end0 - (gap_end - ph), "only the rest of the gap was removed");
}

#[test]
fn interchange_roundtrip_through_files() {
    let dir = std::env::temp_dir().join(format!("fc-ix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = demo();
    let n0 = clip_ids(&s, 0).len();
    for (cmd, ext) in [("file.exportXmeml", "xml"), ("file.exportOtio", "otio"), ("file.exportFcpxml", "fcpxml"), ("file.exportEdl", "edl")] {
        let path = dir.join(format!("demo.{ext}")).to_string_lossy().to_string();
        s.execute(cmd, json!({"path": path})).unwrap();
        let r = s.execute("file.import", json!({"paths": [path]})).unwrap();
        let seq = r["sequences"][0].as_u64().unwrap_or_else(|| panic!("{ext}: no sequence in {r}"));
        assert_eq!(s.state.active_sequence, Some(ItemId(seq)), "{ext}: imported sequence is opened");
        // FCP7 XML and OTIO carry our generator (synthetic) media; FCPXML/EDL only file media.
        if matches!(ext, "xml" | "otio") {
            assert_eq!(clip_ids(&s, 0).len(), n0, "{ext}: V1 clip count survives the round trip");
        }
        s.execute("sequence.open", json!({"item": s.state.open_sequences[0].0})).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn move_items_to_bin_and_back_with_undo() {
    let mut s = demo();
    let bin = s.execute("file.newBin", json!({"name": "Selects"})).unwrap()["bin"].as_u64().unwrap();
    let mut items = Vec::new();
    s.project.root.all_items(&mut items);
    let item = items[0];
    let home = s.project.root.parent_of(item);
    let r = s.execute("project.moveToBin", json!({"items": [item.0], "bin": bin})).unwrap();
    assert_eq!(r["moved"], 1);
    assert_eq!(s.project.root.parent_of(item), Some(assembly_project::BinId(bin)));
    // the item is in the tree exactly once
    let mut all = Vec::new();
    s.project.root.all_items(&mut all);
    assert_eq!(all.iter().filter(|i| **i == item).count(), 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.root.parent_of(item), home);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(s.project.root.parent_of(item), Some(assembly_project::BinId(bin)));
    // back to the root with `bin: null`
    s.execute("project.moveToBin", json!({"items": [item.0], "bin": null})).unwrap();
    assert_eq!(s.project.root.parent_of(item), Some(s.project.root.id));
    // an unknown bin is an error, and so is no items and no selection
    assert!(s.execute("project.moveToBin", json!({"items": [item.0], "bin": 999_999})).is_err());
    s.state.project_selection.clear();
    assert!(s.execute("project.moveToBin", json!({})).is_err());
}

#[test]
fn fps_validation_keeps_real_rates_and_refuses_degenerate_ones() {
    let mut s = demo();
    // real rates still work, through both commands
    for fps in [23.976, 25.0, 29.97, 59.94, 120.0] {
        s.execute("file.newSequence", json!({"name": format!("r{fps}"), "fps": fps})).unwrap_or_else(|e| panic!("{fps}: {e}"));
        let r = s.sequence_rate();
        assert!((r.as_f64() - fps).abs() < 0.01, "{fps} -> {}", r.as_f64());
        s.execute("sequence.settings", json!({"fps": 24})).unwrap();
        assert!((s.sequence_rate().as_f64() - 24.0).abs() < 1e-9);
    }
    // a rate that rounds to nothing is refused, and nothing changes
    let before = s.sequence_rate();
    let n = s.execute("project.inspect", json!({})).unwrap().to_string().len();
    assert!(s.execute("file.newSequence", json!({"name": "tiny", "fps": 1e-12})).is_err());
    assert!(s.execute("sequence.settings", json!({"fps": -0.0})).is_err());
    assert_eq!(s.sequence_rate(), before);
    assert_eq!(s.execute("project.inspect", json!({})).unwrap().to_string().len(), n, "no sequence was created");
}

/// PRJ-004: importing a folder makes a bin per folder (hierarchy kept) holding its media; other
/// files are skipped.
#[test]
fn import_folder_creates_matching_bins() {
    let dir = std::env::temp_dir().join(format!("fc-import-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Shoot").join("Day 2")).unwrap();
    let wav = assembly_media::wav::write_wav16(&[0.0; 4800], 1, 48_000);
    std::fs::write(dir.join("Shoot").join("a.wav"), &wav).unwrap();
    std::fs::write(dir.join("Shoot").join("Day 2").join("b.wav"), &wav).unwrap();
    std::fs::write(dir.join("Shoot").join("notes.txt"), b"x").unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [dir.join("Shoot").to_string_lossy()]})).unwrap();
    assert_eq!(r["items"].as_array().map(Vec::len), Some(2), "{r}");
    assert_eq!(r["bins"].as_array().map(Vec::len), Some(2), "{r}");
    let shoot = s.project.root.children.iter().find_map(|c| match c {
        assembly_project::BinEntry::Bin(b) if b.name == "Shoot" => Some(b.clone()),
        _ => None,
    });
    let shoot = shoot.expect("Shoot bin at the top level");
    let name = |e: &assembly_project::BinEntry| match e {
        assembly_project::BinEntry::Item(i) => s.project.item(*i).map(|x| x.name.clone()).unwrap_or_default(),
        assembly_project::BinEntry::Bin(b) => format!("bin:{}", b.name),
    };
    let mut names: Vec<String> = shoot.children.iter().map(name).collect();
    names.sort();
    assert_eq!(names, vec!["a.wav".to_string(), "bin:Day 2".to_string()]);
    let day2 = shoot.children.iter().find_map(|c| if let assembly_project::BinEntry::Bin(b) = c { Some(b.clone()) } else { None }).unwrap();
    assert_eq!(day2.children.iter().map(name).collect::<Vec<_>>(), vec!["b.wav".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn effects_remove_takes_several_indices_in_one_step() {
    // FX-061: Delete on a multi-selection; Motion (intrinsic) in the list is kept
    let mut s = demo();
    let a = clip_ids(&s, 0)[0];
    for fx in ["gaussian_blur", "invert", "tint"] {
        s.execute("effects.apply", json!({"clips": [a], "effect": fx})).unwrap();
    }
    let ids = |s: &Session| -> Vec<String> { s.active_sequence().unwrap().find_item(ClipId(a)).unwrap().1.effects.iter().map(|e| e.effect.clone()).collect() };
    let before = ids(&s);
    let at = |n: &str| before.iter().position(|e| e == n).unwrap();
    let motion = at("motion");
    let undo = s.history.undo.len();
    s.execute("effects.remove", json!({"clip": a, "indices": [at("tint"), motion, at("gaussian_blur")]})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    let after = ids(&s);
    assert!(after.contains(&"motion".to_string()) && after.contains(&"invert".to_string()));
    assert!(!after.contains(&"tint".to_string()) && !after.contains(&"gaussian_blur".to_string()));
    assert!(s.execute("effects.remove", json!({"clip": a, "indices": [motion]})).is_err(), "nothing removable");
    assert!(s.execute("effects.remove", json!({"clip": a, "index": motion})).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(ids(&s), before);
}

#[test]
fn spatial_interpolation_and_tangents_on_position_keys() {
    // FX-058: Spatial Interpolation menu + dragging a handle, each one undo step
    use assembly_project::Interpolation as I;
    let mut s = demo();
    let a = clip_ids(&s, 0)[0];
    let src = s.active_sequence().unwrap().find_item(ClipId(a)).unwrap().1.source_in;
    let fd = s.active_sequence().unwrap().settings.frame_rate.frame_duration();
    let ts = [src, src + Tick(fd.0 * 10), src + Tick(fd.0 * 20)];
    for (t, v) in ts.iter().zip([[100.0, 100.0], [500.0, 100.0], [500.0, 400.0]]) {
        s.execute("effects.addKeyframe", json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": t.0})).unwrap();
        s.execute("effects.setKeyframe", json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": t.0, "value": v})).unwrap();
    }
    let keys = |s: &Session| {
        s.active_sequence().unwrap().find_item(ClipId(a)).unwrap().1.effects.iter().find(|e| e.effect == "motion").unwrap().params["position"].keyframes.clone()
    };
    let mid = ts[1].0;
    let n = s.history.undo.len();
    s.execute(
        "effects.setInterpolation",
        json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": mid, "interpolation": "autoBezier", "spatial": true}),
    )
    .unwrap();
    assert_eq!((keys(&s)[1].spatial, keys(&s)[1].interp), (I::AutoBezier, I::Linear), "temporal unchanged");
    // to Bezier: the handles start where Auto had them
    s.execute(
        "effects.setInterpolation",
        json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": mid, "interpolation": "bezier", "spatial": true}),
    )
    .unwrap();
    let k = &keys(&s)[1];
    assert_eq!((k.spatial, k.tan_in, k.tan_out), (I::Bezier, [-400.0 / 6.0, -50.0], [400.0 / 6.0, 50.0]));
    s.execute("effects.setKeyframe", json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": mid, "outTangent": [0.0, 80.0]})).unwrap();
    assert_eq!(keys(&s)[1].tan_in, [-400.0 / 6.0, -50.0], "Bezier: the other handle stays");
    // a Linear key's handle drag makes it Continuous: the in handle turns opposite the out one
    s.execute("effects.setKeyframe", json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": ts[0].0, "outTangent": [30.0, 40.0]})).unwrap();
    let k = &keys(&s)[0];
    assert_eq!((k.spatial, k.tan_out, k.tan_in), (I::ContinuousBezier, [30.0, 40.0], [-30.0, -40.0]));
    assert_eq!(s.history.undo.len(), n + 4);
    assert!(
        s.execute(
            "effects.setInterpolation",
            json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": mid, "interpolation": "hold", "spatial": true})
        )
        .is_err()
    );
    assert!(
        s.execute("effects.setKeyframe", json!({"clip": a, "effect": "motion", "param": "position", "mediaTime": mid, "outTangent": [f64::NAN, 1]})).is_ok()
    );
    while s.history.undo.len() > n {
        s.execute("edit.undo", json!({})).unwrap();
    }
    assert!(keys(&s).iter().all(|k| k.spatial == I::Linear));
}

/// SRC-043: a sequence loaded in the Source monitor is marked with its own In / Out (I / O),
/// and Insert places that range.
#[test]
fn source_sequence_marks_are_its_own_in_out() {
    let mut s = demo();
    let active = s.state.active_sequence.unwrap();
    let other = s.project.sequences().find(|q| q.id != active).map(|q| q.id).expect("a second sequence");
    s.execute("source.open", json!({"item": other.0})).unwrap();
    let r = s.sequence_rate();
    s.execute("markers.markIn", json!({"target": "source", "time": r.tick_of(24).0})).unwrap();
    s.execute("markers.markOut", json!({"target": "source", "time": r.tick_of(47).0})).unwrap();
    let q = s.project.item(other).unwrap().as_sequence().unwrap();
    assert_eq!((q.mark_in, q.mark_out), (Some(r.tick_of(24)), Some(r.tick_of(47))));
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    let dur0 = s.active_sequence().unwrap().duration();
    s.execute("source.insert", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration() - dur0, r.tick_of(24), "the marked second is inserted");
    s.execute("edit.undo", json!({})).unwrap();
    // clearing works too (one undo step each)
    s.execute("project.setMarks", json!({"in": null, "out": null})).unwrap();
    let q = s.project.item(other).unwrap().as_sequence().unwrap();
    assert_eq!((q.mark_in, q.mark_out), (None, None));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.item(other).unwrap().as_sequence().unwrap().mark_in, Some(r.tick_of(24)));
}

/// Nesting stops at the depth the renderer draws (8): a 9th level is refused with the reason, not drawn black.
#[test]
fn nesting_past_the_render_depth_is_refused() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "N", "width": 320, "height": 180, "fps": 30, "video": 2, "audio": 1})).unwrap();
    let m = s.execute("file.newColorMatte", json!({"color": "#ff8800", "seconds": 2})).unwrap();
    s.execute("timeline.place", json!({"item": m["item"], "seconds": 0, "insert": false})).unwrap();
    for n in 1..=8 {
        s.execute("edit.selectAll", json!({})).unwrap();
        s.execute("clip.nest", json!({"name": format!("n{n}")})).unwrap_or_else(|e| panic!("level {n}: {e}"));
    }
    s.execute("edit.selectAll", json!({})).unwrap();
    let e = s.execute("clip.nest", json!({"name": "n9"})).unwrap_err().to_string();
    assert!(e.contains("9 levels deep") && e.contains("at most 8"), "{e}");
}
