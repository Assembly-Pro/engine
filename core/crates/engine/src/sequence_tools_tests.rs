//! Sequence / Markers menu commands (`sequence_tools`).

use super::*;
use assembly_project::{Label, MarkerKind, ParamValue};
use serde_json::json;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

/// An empty 23.976 sequence and a 20 s Bars and Tone item (video + audio).
fn fresh() -> (Session, u64) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Test"})).unwrap();
    let item = s.execute("file.newBarsAndTone", json!({"seconds": 20.0})).unwrap()["item"].as_u64().unwrap();
    (s, item)
}

fn f(s: &Session, frames: i64) -> Tick {
    s.sequence_rate().tick_of(frames)
}

fn place(s: &mut Session, item: u64, track: &str, at: i64, source_in: i64, frames: i64) -> Vec<u64> {
    let (sin, dur) = (f(s, source_in), f(s, frames));
    let at = f(s, at);
    let audio = track.replace('V', "A");
    let r =
        s.execute("timeline.place", json!({"item": item, "track": track, "audioTrack": audio, "time": at.0, "sourceIn": sin.0, "duration": dur.0})).unwrap();
    r["clips"].as_array().unwrap().iter().map(|c| c.as_u64().unwrap()).collect()
}

fn ids() -> Vec<&'static str> {
    command_specs().iter().map(|c| c.id).collect()
}

#[test]
fn commands_are_registered_in_premiere_menu_order() {
    let s = Session::default();
    let all = ids();
    let after = |a: &str, b: &str| all.iter().position(|x| *x == a).unwrap() + 1 == all.iter().position(|x| *x == b).unwrap();
    assert!(after("sequence.matchFrame", "sequence.reverseMatchFrame"));
    assert!(after("sequence.closeGap", "sequence.goToNextGap"));
    assert!(after("sequence.addTracks", "sequence.deleteTracks"));
    assert!(after("markers.markSelection", "markers.markSplitVideoIn"));
    assert!(after("markers.goToOut", "markers.goToSplitVideoIn"));
    assert!(after("markers.add", "markers.addRange"));
    let gap = find_command("sequence.goToPrevGap").unwrap();
    assert_eq!(gap.menu, &["Sequence", "Go to Gap"]);
    assert_eq!(gap.label, "Previous in Sequence");
    assert_eq!(find_command("markers.clearAll").unwrap().label, "Clear Markers");
    assert_eq!(s.shortcuts.primary("sequence.reverseMatchFrame").as_deref(), Some("Shift+R"));
    assert_eq!(s.shortcuts.primary("sequence.goToNextGap").as_deref(), Some("Shift+;"));
    assert_eq!(s.shortcuts.primary("sequence.makeSubsequence").as_deref(), Some("Shift+U"));
    assert_eq!(s.shortcuts.primary("markers.addRangeInOut").as_deref(), Some("Ctrl+M"));
    // every id is unique
    let mut sorted = all.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), all.len());
}

#[test]
fn go_to_gap_in_sequence_and_in_track() {
    let (mut s, bars) = fresh();
    let matte = s.execute("file.newColorMatte", json!({"seconds": 20.0})).unwrap()["item"].as_u64().unwrap();
    place(&mut s, bars, "V1", 0, 0, 48); // V1/A1 0–48
    place(&mut s, bars, "V1", 96, 0, 48); // V1/A1 96–144
    s.execute("timeline.place", json!({"item": matte, "track": "V2", "frame": 48, "duration": f(&s, 24).0})).unwrap(); // V2 48–72
    // sequence: empty everywhere only in 72–96; V1: 48–96
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    let r = s.execute("sequence.goToNextGap", json!({})).unwrap();
    assert_eq!(r["time"], json!(f(&s, 72).0));
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    s.execute("sequence.goToNextGapInTrack", json!({"track": "V1"})).unwrap();
    assert_eq!(s.playhead(), f(&s, 48));
    // V2 has a leading gap from 0 and nothing after its clip
    s.execute("playhead.set", json!({"frame": 100})).unwrap();
    s.execute("sequence.goToPrevGapInTrack", json!({"track": "V2"})).unwrap();
    assert_eq!(s.playhead(), Tick::ZERO);
    s.execute("playhead.set", json!({"frame": 120})).unwrap();
    s.execute("sequence.goToPrevGap", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 72));
    // no further gap: the playhead stays
    let r = s.execute("sequence.goToNextGap", json!({})).unwrap();
    assert!(r["time"].is_null());
    assert_eq!(s.playhead(), f(&s, 72));
    // in track defaults to the targeted tracks
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    s.execute("sequence.goToNextGapInTrack", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 48));
}

#[test]
fn reverse_match_frame_finds_the_source_frame() {
    let (mut s, bars) = fresh();
    place(&mut s, bars, "V1", 0, 0, 48); // media 0–48
    place(&mut s, bars, "V1", 96, 72, 48); // media 72–120 at 96
    assert!(s.execute("sequence.reverseMatchFrame", json!({})).is_err(), "needs a source clip");
    s.execute("source.open", json!({"item": bars})).unwrap();
    s.execute("source.setPlayhead", json!({"frame": 84})).unwrap();
    let r = s.execute("sequence.reverseMatchFrame", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 108), "{r}");
    s.execute("source.setPlayhead", json!({"frame": 10})).unwrap();
    s.execute("sequence.reverseMatchFrame", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 10));
    s.execute("source.setPlayhead", json!({"frame": 60})).unwrap();
    assert!(s.execute("sequence.reverseMatchFrame", json!({})).is_err(), "frame 60 is not in the sequence");
    // match frame (F) and reverse match frame (Shift+R) are inverses
    s.execute("playhead.set", json!({"frame": 130})).unwrap();
    s.execute("sequence.matchFrame", json!({})).unwrap();
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    s.execute("sequence.reverseMatchFrame", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 130));
}

#[test]
fn through_edits_show_and_join() {
    let mut s = demo();
    let before = s.active_sequence().unwrap().clone();
    assert!(s.execute("sequence.throughEdits", json!({})).unwrap().as_array().unwrap().is_empty());
    s.execute("playhead.set", json!({"frame": 30})).unwrap();
    s.execute("sequence.addEditAllTracks", json!({})).unwrap();
    let te = s.execute("sequence.throughEdits", json!({})).unwrap();
    let n = te.as_array().unwrap().len();
    assert!(n >= 2, "V1 and A1 (and the music) get through edits: {te}");
    assert!(te.as_array().unwrap().iter().all(|e| e["time"] == json!(f(&s, 30).0)));
    assert_eq!(s.execute("sequence.showThroughEdits", json!({})).unwrap()["showThroughEdits"], json!(true));
    // join only the V1 one (and its linked audio)
    let v1 = te.as_array().unwrap().iter().find(|e| e["track"] == json!(before.video_tracks[0].id.0)).unwrap()["right"].as_u64().unwrap();
    let r = s.execute("sequence.joinThroughEdits", json!({"clips": [v1]})).unwrap();
    assert_eq!(r["joined"], json!(2), "V1 + linked A1");
    assert_eq!(s.execute("sequence.throughEdits", json!({})).unwrap().as_array().unwrap().len(), n - 2);
    s.execute("sequence.joinThroughEdits", json!({"all": true})).unwrap();
    let q = s.active_sequence().unwrap();
    for (a, b) in q.all_tracks().zip(before.all_tracks()) {
        assert_eq!(a.items, b.items, "{}", a.name);
    }
    assert!(s.execute("sequence.joinThroughEdits", json!({"all": true})).is_err(), "nothing left to join");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.execute("sequence.throughEdits", json!({})).unwrap().as_array().unwrap().len(), n - 2);
}

#[test]
fn make_subsequence_from_in_out_and_from_selection() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    let orig = s.active_sequence().unwrap().clone();
    assert!(s.execute("sequence.makeSubsequence", json!({})).is_err(), "needs In/Out or a selection");
    s.execute("markers.markIn", json!({"frame": 30})).unwrap();
    s.execute("markers.markOut", json!({"frame": 77})).unwrap();
    let r = s.execute("sequence.makeSubsequence", json!({})).unwrap();
    let sub = ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!(r["name"], json!("Main Edit_Sub_01"));
    assert_eq!(s.state.active_sequence, Some(seq), "the original stays open");
    assert_eq!(s.state.project_selection, vec![sub]);
    let q = s.project.sequence(sub).unwrap();
    q.check().unwrap();
    assert_eq!(q.duration(), f(&s, 48));
    assert_eq!(q.video_tracks.len(), orig.video_tracks.len());
    // same frames at the same relative times
    for (nt, ot) in q.all_tracks().zip(orig.all_tracks()) {
        for it in &nt.items {
            let t = it.start + Tick(1);
            let o = ot.item_at(t + f(&s, 30)).expect("source clip");
            assert_eq!(it.item, o.item);
            assert_eq!(it.source_time_at(t), o.source_time_at(t + f(&s, 30)));
        }
    }
    // ids are fresh, links stay pairwise
    let all: Vec<_> = q.all_tracks().flat_map(|t| t.items.iter().map(|i| i.id)).collect();
    assert!(all.iter().all(|c| orig.find_item(*c).is_none()));
    for (a, b) in s.active_sequence().unwrap().all_tracks().zip(orig.all_tracks()) {
        assert_eq!(a, b, "source sequence untouched");
    }
    // from a selection (no In/Out): the clips, starting at 0
    s.execute("markers.clearInOut", json!({})).unwrap();
    let c = orig.video_tracks[0].items[2].clone();
    s.execute("timeline.select", json!({"clips": [c.id.0]})).unwrap();
    let r = s.execute("sequence.makeSubsequence", json!({"name": "Shot 3"})).unwrap();
    let q = s.project.sequence(ItemId(r["sequence"].as_u64().unwrap())).unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 1);
    assert_eq!(q.video_tracks[0].items[0].start, Tick::ZERO);
    assert_eq!(q.video_tracks[0].items[0].duration, c.duration);
    assert_eq!(q.audio_tracks[0].items.len(), 1, "linked audio comes along");
    assert_eq!(s.project.item(ItemId(r["sequence"].as_u64().unwrap())).unwrap().name, "Shot 3");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.items.values().all(|i| i.name != "Shot 3"));
}

#[test]
fn delete_tracks_empty_and_specific() {
    let mut s = demo();
    let q = s.active_sequence().unwrap().clone();
    let empty_v = q.video_tracks.iter().filter(|t| t.items.is_empty()).count();
    let empty_a = q.audio_tracks.iter().filter(|t| t.items.is_empty()).count();
    assert!(empty_v > 0 && empty_a > 0, "demo has empty tracks");
    let r = s.execute("sequence.deleteTracks", json!({"video": "empty", "audio": "empty"})).unwrap();
    assert_eq!(r["deleted"], json!(empty_v + empty_a));
    let q2 = s.active_sequence().unwrap();
    assert!(q2.all_tracks().all(|t| !t.items.is_empty()));
    assert!(s.execute("sequence.deleteTracks", json!({"video": "empty"})).is_err(), "nothing left to delete");
    // a specific track; its clips go with it
    s.execute("sequence.deleteTracks", json!({"video": "V2"})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), q.video_tracks.len() - empty_v - 1);
    assert!(s.execute("sequence.deleteTracks", json!({"video": "A1"})).is_err(), "kind must match");
    // the last track of a kind stays
    let r = s.execute("sequence.deleteTracks", json!({"video": "V1"}));
    assert!(r.is_err(), "{r:?}");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &q);
}

#[test]
fn split_points_on_the_sequence() {
    let (mut s, bars) = fresh();
    place(&mut s, bars, "V1", 0, 0, 240);
    s.execute("markers.markIn", json!({"frame": 10})).unwrap();
    s.execute("markers.markOut", json!({"frame": 100})).unwrap();
    assert!(!s.is_enabled("markers.goToSplitVideoIn"), "no split yet");
    s.execute("markers.markSplitAudioIn", json!({"frame": 20})).unwrap();
    s.execute("markers.markSplitVideoOut", json!({"frame": 90})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.split.audio_in, Some(f(&s, 20)));
    assert_eq!(q.split.video_out, Some(f(&s, 90)));
    // go to: split points, or the ordinary In/Out for the other channel
    s.execute("markers.goToSplitAudioIn", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 20));
    s.execute("markers.goToSplitVideoIn", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 10));
    s.execute("markers.goToSplitVideoOut", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 90));
    s.execute("markers.goToSplitAudioOut", json!({})).unwrap();
    assert_eq!(s.playhead(), f(&s, 100));
    // a split Out before a split In clears the In of that channel
    s.execute("markers.markSplitAudioOut", json!({"frame": 15})).unwrap();
    assert_eq!(s.active_sequence().unwrap().split.audio_in, None);
    // Mark In replaces the In splits; Clear In and Out clears everything
    s.execute("markers.markSplitAudioIn", json!({"frame": 5})).unwrap();
    s.execute("markers.markIn", json!({"frame": 12})).unwrap();
    let sp = s.active_sequence().unwrap().split;
    assert_eq!((sp.video_in, sp.audio_in), (None, None));
    assert!(sp.video_out.is_some());
    s.execute("markers.clearInOut", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().split.is_empty());
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!s.active_sequence().unwrap().split.is_empty(), "split points are undoable");
}

#[test]
fn source_split_points_make_l_and_j_cuts() {
    let (mut s, bars) = fresh();
    s.execute("source.open", json!({"item": bars})).unwrap();
    let r = s.sequence_rate();
    s.execute("project.setMarks", json!({"item": bars, "in": r.tick_of(48).0, "out": r.tick_of(95).0})).unwrap();
    // J-cut: audio starts 12 frames before the picture
    s.execute("markers.markSplitAudioIn", json!({"target": "source", "time": r.tick_of(36).0})).unwrap();
    assert_eq!(s.project.item(ItemId(bars)).unwrap().split.audio_in, Some(r.tick_of(36)));
    s.execute("markers.goToSplitAudioIn", json!({"target": "source"})).unwrap();
    assert_eq!(s.state.source_playhead, r.tick_of(36));
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    s.execute("source.overwrite", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let v = &q.video_tracks[0].items[0];
    let a = &q.audio_tracks[0].items[0];
    assert_eq!((v.start, v.duration, v.source_in), (r.tick_of(12), r.tick_of(48), r.tick_of(48)));
    assert_eq!((a.start, a.duration, a.source_in), (Tick::ZERO, r.tick_of(60), r.tick_of(36)));
    assert_eq!(v.link, a.link, "still linked");
    assert_eq!(v.source_time_at(r.tick_of(30)), a.source_time_at(r.tick_of(30)), "in sync");
    assert_eq!(s.playhead(), r.tick_of(60));
    // an ordinary In clears the source split In
    s.execute("markers.markIn", json!({"target": "source", "time": r.tick_of(40).0})).unwrap();
    assert!(s.project.item(ItemId(bars)).unwrap().split.audio_in.is_none());
}

#[test]
fn range_and_chapter_markers() {
    let mut s = demo();
    s.execute("playhead.set", json!({"frame": 24})).unwrap();
    let id = s.execute("markers.addRange", json!({})).unwrap()["marker"].as_u64().unwrap();
    let m = s.active_sequence().unwrap().markers.iter().find(|m| m.id.0 == id).unwrap().clone();
    assert_eq!((m.start, m.duration), (f(&s, 24), f(&s, 24)), "one second");
    s.execute("markers.addRange", json!({"durationFrames": 10, "color": "Rose"})).unwrap();
    assert!(!s.is_enabled("markers.addRangeInOut"));
    s.execute("markers.markIn", json!({"frame": 48})).unwrap();
    s.execute("markers.markOut", json!({"frame": 71})).unwrap();
    let id = s.execute("markers.addRangeInOut", json!({"name": "Scene"})).unwrap()["marker"].as_u64().unwrap();
    let m = s.active_sequence().unwrap().markers.iter().find(|m| m.id.0 == id).unwrap().clone();
    assert_eq!((m.start, m.duration, m.name.as_str()), (f(&s, 48), f(&s, 24), "Scene"));
    let id = s.execute("markers.addChapter", json!({"frame": 100})).unwrap()["marker"].as_u64().unwrap();
    let m = s.active_sequence().unwrap().markers.iter().find(|m| m.id.0 == id).unwrap().clone();
    assert_eq!((m.kind, m.name.as_str(), m.start), (MarkerKind::Chapter, "Chapter 1", f(&s, 100)));
    // colour filter + Show All Marker Colors
    assert!(!s.is_enabled("markers.showAllMarkerColors"));
    s.execute("markers.filterColors", json!({"color": "Rose", "visible": false})).unwrap();
    assert_eq!(s.state.hidden_marker_colors, vec![Label::Rose]);
    s.execute("markers.showAllMarkerColors", json!({})).unwrap();
    assert!(s.state.hidden_marker_colors.is_empty());
    assert!(s.execute("markers.filterColors", json!({"hidden": ["Nope"]})).is_err());
    s.execute("markers.clearAll", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().markers.is_empty());
}

#[test]
fn ripple_sequence_markers_follow_ripple_edits() {
    let mut s = demo();
    s.execute("markers.clearAll", json!({})).unwrap();
    let mk = |s: &mut Session, frame: i64| {
        s.execute("markers.add", json!({"frame": frame})).unwrap()["marker"].as_u64().unwrap();
    };
    mk(&mut s, 30);
    mk(&mut s, 200);
    let starts = |s: &Session| s.active_sequence().unwrap().markers.iter().map(|m| m.start).collect::<Vec<_>>();
    // off: extract leaves markers alone
    s.execute("markers.markIn", json!({"frame": 24})).unwrap();
    s.execute("markers.markOut", json!({"frame": 47})).unwrap();
    s.execute("sequence.extract", json!({})).unwrap();
    assert_eq!(starts(&s), vec![f(&s, 30), f(&s, 200)]);
    s.execute("edit.undo", json!({})).unwrap();
    // on: the marker inside goes, the later one moves left
    assert_eq!(s.execute("markers.rippleSequenceMarkers", json!({})).unwrap()["rippleSequenceMarkers"], json!(true));
    s.execute("sequence.extract", json!({})).unwrap();
    assert_eq!(starts(&s), vec![f(&s, 176)]);
    s.execute("edit.undo", json!({})).unwrap();
    // insert from the source pushes later markers right
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item;
    s.execute("source.open", json!({"item": item.0})).unwrap();
    let r = s.sequence_rate();
    s.execute("project.setMarks", json!({"item": item.0, "in": r.tick_of(0).0, "out": r.tick_of(11).0})).unwrap();
    s.execute("markers.clearInOut", json!({})).unwrap();
    s.execute("playhead.set", json!({"frame": 100})).unwrap();
    s.execute("source.insert", json!({})).unwrap();
    assert_eq!(starts(&s), vec![f(&s, 30), f(&s, 212)]);
    // ripple trim of the first clip's out point moves the later markers
    let first = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    s.execute("timeline.setTrack", json!({"track": "A2", "syncLock": false})).unwrap();
    s.execute("timeline.trim", json!({"clip": first.id.0, "edge": "out", "mode": "ripple", "deltaFrames": -6})).unwrap();
    let st = starts(&s);
    assert_eq!(st.last(), Some(&f(&s, 206)), "{st:?}");
}

#[test]
fn copy_paste_includes_sequence_markers() {
    let mut s = demo();
    s.execute("markers.clearAll", json!({})).unwrap();
    let first = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    s.execute("markers.add", json!({"frame": 10, "name": "a"})).unwrap();
    s.execute("timeline.select", json!({"clips": [first.id.0]})).unwrap();
    s.execute("edit.copy", json!({})).unwrap();
    s.execute("playhead.set", json!({"frame": 500})).unwrap();
    s.execute("edit.paste", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().markers.len(), 1, "off: markers stay behind");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("markers.copyPasteIncludesSequenceMarkers", json!({"on": true})).unwrap();
    s.execute("timeline.select", json!({"clips": [first.id.0]})).unwrap();
    s.execute("edit.copy", json!({})).unwrap();
    s.execute("playhead.set", json!({"frame": 500})).unwrap();
    s.execute("edit.paste", json!({})).unwrap();
    let ms = &s.active_sequence().unwrap().markers;
    assert_eq!(ms.len(), 2);
    assert_eq!(ms[1].start, f(&s, 510));
    assert_eq!(ms[1].name, "a");
    assert_ne!(ms[0].id, ms[1].id);
}

#[test]
fn selection_follows_playhead() {
    let mut s = demo();
    s.execute("sequence.selectionFollowsPlayhead", json!({"on": true})).unwrap();
    s.execute("playhead.set", json!({"frame": 10})).unwrap();
    let q = s.active_sequence().unwrap();
    let v = q.video_tracks[0].item_at(f(&s, 10)).unwrap().id;
    let a = q.audio_tracks[0].item_at(f(&s, 10)).unwrap().id;
    assert!(s.state.selection.contains(&v) && s.state.selection.contains(&a), "{:?}", s.state.selection);
    s.execute("playhead.nextEdit", json!({})).unwrap();
    assert!(!s.state.selection.contains(&v), "moves on with the playhead");
    s.execute("sequence.selectionFollowsPlayhead", json!({})).unwrap();
    let sel = s.state.selection.clone();
    s.execute("playhead.set", json!({"frame": 10})).unwrap();
    assert_eq!(s.state.selection, sel, "off again");
}

#[test]
fn suspended_marker_commands_preserve_saved_data_and_range_controls() {
    let (mut s, _) = fresh();
    s.execute("markers.add", json!({"name":"Keep this", "seconds":2})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    s.markers_enabled = false;
    for command in command_specs().iter().filter(|c| commands::is_annotation_marker_command(c.id)) {
        assert!(!s.is_enabled(command.id), "{}", command.id);
        assert!(matches!(s.execute(command.id, json!({})), Err(EngineError::Disabled(_, _))), "{}", command.id);
    }
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project, *before);
    s.execute("markers.markIn", json!({"time":0})).unwrap();
    s.execute("markers.markOut", json!({"time":100})).unwrap();
    assert_eq!(s.active_sequence().unwrap().markers, before.sequence(s.state.active_sequence.unwrap()).unwrap().markers);
}

/// (track index, start frame, end frame, item) of every clip of the active sequence.
fn layout(s: &Session, kind: TrackKind) -> Vec<(usize, i64, i64, u64)> {
    let q = s.active_sequence().unwrap();
    let r = q.settings.frame_rate;
    let mut v: Vec<_> =
        q.tracks(kind).iter().enumerate().flat_map(|(k, t)| t.items.iter().map(move |i| (k, r.frame_at(i.start), r.frame_at(i.end()), i.item.0))).collect();
    v.sort();
    v
}

/// MC-019: with "Insert and overwrite sequences as nests or individual clips" off, editing a
/// sequence in places its clips (gaps, tracks and links kept; tracks added when needed), as one
/// undo step, on a plain and on a podcast-episode sequence. On (the default) still nests.
#[test]
fn sequences_edit_in_as_nests_or_individual_clips() {
    for podcast in [false, true] {
        let (mut s, bars) = fresh();
        let outer = s.state.active_sequence.unwrap();
        // the inner sequence: bars 0–24 on V1/A1, bars 48–72 on V2/A2
        let inner = s.execute("file.newSequence", json!({"name": "Inner"})).unwrap()["sequence"].as_u64().unwrap();
        place(&mut s, bars, "V1", 0, 0, 24);
        place(&mut s, bars, "V2", 48, 100, 24);
        s.execute("sequence.open", json!({"item": outer.0})).unwrap();
        place(&mut s, bars, "V1", 0, 0, 96);
        if podcast {
            let mut p = (*s.project).clone();
            p.podcast_episodes.insert(
                outer,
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
        let before = layout(&s, TrackKind::Video);
        // default: one nested clip
        assert_eq!(s.execute("sequence.insertSequencesAsNests", json!({})).unwrap()["nests"], false, "toggles");
        s.execute("sequence.insertSequencesAsNests", json!({"on": true})).unwrap();
        s.execute("source.open", json!({"item": inner})).unwrap();
        s.set_playhead(f(&s, 12));
        s.execute("source.insert", json!({})).unwrap();
        assert!(layout(&s, TrackKind::Video).iter().any(|c| c.3 == inner), "nest");
        s.execute("edit.undo", json!({})).unwrap();
        // off: the inner clips, the full 72 frames opened at the playhead
        s.execute("sequence.insertSequencesAsNests", json!({"on": false})).unwrap();
        s.set_playhead(f(&s, 12));
        s.execute("source.insert", json!({})).unwrap();
        let want = vec![(0, 0, 12, bars), (0, 12, 36, bars), (0, 84, 168, bars), (1, 60, 84, bars)];
        assert_eq!(layout(&s, TrackKind::Video), want, "podcast {podcast}");
        assert_eq!(layout(&s, TrackKind::Audio), want, "podcast {podcast}");
        let q = s.active_sequence().unwrap();
        let link = |k: TrackKind, t: usize, at: i64| q.tracks(k)[t].items.iter().find(|i| q.settings.frame_rate.frame_at(i.start) == at).unwrap().link;
        assert!(link(TrackKind::Video, 0, 12).is_some());
        assert_eq!(link(TrackKind::Video, 0, 12), link(TrackKind::Audio, 0, 12), "pairs stay linked");
        assert_ne!(link(TrackKind::Video, 0, 12), link(TrackKind::Video, 1, 60));
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(layout(&s, TrackKind::Video), before, "one undo step");
        // overwrite onto V3/A3: the inner V2 needs a fourth track, which is added
        s.execute("timeline.place", json!({"item": inner, "track": "V3", "audioTrack": "A3", "time": 0})).unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!((q.video_tracks.len(), q.audio_tracks.len()), (4, 4));
        assert_eq!(layout(&s, TrackKind::Video), vec![(0, 0, 96, bars), (2, 0, 24, bars), (3, 48, 72, bars)]);
    }
}

/// EXP-013 / EXP-087: New Sequence and Sequence Settings store pixel aspect, fields, preview
/// format and the bit-depth / render-quality switches; user presets save, replace and delete.
#[test]
fn sequence_video_settings_and_user_presets() {
    let mut s = Session::default();
    let extras = json!({"par": [10, 11], "fields": "upper", "previewCodec": "ProRes 422 HQ", "maxBitDepth": true, "maxRenderQuality": true});
    let mut p = extras.clone();
    p["name"] = json!("NTSC");
    s.execute("file.newSequence", p).unwrap();
    let st = s.active_sequence().unwrap().settings.clone();
    assert_eq!(
        (st.par, st.fields, st.preview_codec.as_str(), st.max_bit_depth, st.max_render_quality),
        ((10, 11), assembly_project::FieldOrder::UpperFirst, "ProRes 422 HQ", true, true)
    );
    s.execute("sequence.settings", json!({"par": [1, 1], "fields": "progressive", "maxBitDepth": false})).unwrap();
    let st = s.active_sequence().unwrap().settings.clone();
    assert_eq!(
        (st.par, st.fields, st.max_bit_depth, st.max_render_quality),
        ((1, 1), assembly_project::FieldOrder::Progressive, false, true),
        "untouched keys kept"
    );
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().settings.par, (10, 11));
    // EXP-057: Composite in Linear Color (on by default), undoable
    assert!(s.active_sequence().unwrap().settings.composite_linear);
    s.execute("sequence.settings", json!({"compositeLinear": false})).unwrap();
    assert!(!s.active_sequence().unwrap().settings.composite_linear);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().settings.composite_linear);
    // CLR-076: File ▸ New ▸ Sequence makes a float SDR sequence; Sequence Settings leaves it alone
    assert!(s.active_sequence().unwrap().settings.unclamped_sdr);
    s.execute("sequence.settings", json!({"par": [1, 1]})).unwrap();
    assert!(s.active_sequence().unwrap().settings.unclamped_sdr);
    s.execute("edit.undo", json!({})).unwrap();
    for bad in [json!({"par": [1, 0]}), json!({"par": [100, 1]}), json!({"fields": "both"}), json!({"previewCodec": ""})] {
        assert!(s.execute("sequence.settings", bad.clone()).is_err(), "{bad}");
    }
    // user presets
    let mut p = extras.clone();
    for (k, v) in [
        ("name", json!("My 4K")),
        ("description", json!("client spec")),
        ("width", json!(3840)),
        ("height", json!(2160)),
        ("fps", json!(25.0)),
        ("video", json!(2)),
        ("audio", json!(6)),
    ] {
        p[k] = v;
    }
    s.execute("sequence.savePreset", p.clone()).unwrap();
    s.execute("sequence.savePreset", p).unwrap();
    assert_eq!(s.prefs.sequence_presets.len(), 1, "same name replaces");
    let u = &s.prefs.sequence_presets[0];
    assert_eq!(
        (u.settings.width, u.settings.frame_rate, u.settings.par, u.video, u.audio, u.description.as_str()),
        (3840, assembly_time::FrameRate::FPS_25, (10, 11), 2, 6, "client spec")
    );
    assert!(s.execute("sequence.savePreset", json!({"name": " "})).is_err());
    s.execute("sequence.deletePreset", json!({"name": "My 4K"})).unwrap();
    assert!(s.prefs.sequence_presets.is_empty());
    assert!(s.execute("sequence.deletePreset", json!({"name": "My 4K"})).is_err());
}

/// MC-058: Reframe Sequence copies the sequence at the target aspect (shorter side kept),
/// adds Reframe to footage clips, keeps Motion centred, opens the copy; one undo step.
#[test]
fn auto_reframe_sequence_makes_a_reframed_copy() {
    let (mut s, item) = fresh();
    let seq = s.state.active_sequence.unwrap();
    place(&mut s, item, "V1", 0, 0, 48);
    let before = s.active_sequence().unwrap().clone();
    assert_eq!((before.settings.width, before.settings.height), (1920, 1080));
    let p0 = before.video_tracks[0].items[0].effect("motion").unwrap().param("position").unwrap().value.clone();
    assert!(s.execute("sequence.reframe", json!({"aspect": "3:7"})).is_err(), "unknown aspect refused");
    let undo = s.history.undo.len();
    let r = s.execute("sequence.reframe", json!({"aspect": "9:16", "motion": "faster"})).unwrap();
    let id = ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!(s.state.active_sequence, Some(id), "the copy opens");
    assert_eq!(s.project.item(id).unwrap().name, "Test - 9:16");
    let q = s.project.sequence(id).unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1080, 1920));
    let v = &q.video_tracks[0].items[0];
    let e = v.effect("reframe").expect("Reframe on the clip");
    assert_eq!(e.param("preset").unwrap().value, ParamValue::Choice(2));
    assert_eq!(v.effect("motion").unwrap().param("position").unwrap().value, ParamValue::Vec2(assembly_geom::Vec2::new(540.0, 960.0)));
    assert!(q.audio_tracks[0].items[0].effect("reframe").is_none(), "audio untouched");
    assert_eq!(s.project.sequence(seq).unwrap(), &before, "the original is unchanged");
    assert_eq!(p0, ParamValue::Vec2(assembly_geom::Vec2::new(960.0, 540.0)));
    assert_eq!(s.history.undo.len(), undo + 1);
    for (aspect, size) in [("1:1", (1080, 1080)), ("4:5", (1080, 1350)), ("16:9", (1920, 1080))] {
        s.execute("sequence.open", json!({"item": seq.0})).unwrap();
        let r = s.execute("sequence.reframe", json!({"aspect": aspect})).unwrap();
        assert_eq!((r["width"].as_u64().unwrap() as u32, r["height"].as_u64().unwrap() as u32), size, "{aspect}");
    }
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(id).is_some());
}

#[test]
fn auto_reframe_clip_nesting_nests_clips_with_motion_changes() {
    // MC-058 Clip Nesting: a scaled clip is nested (its Motion kept inside, at the old size) and the
    // nest gets Reframe; an untouched clip is reframed directly; audio stays linked
    let (mut s, item) = fresh();
    let a = place(&mut s, item, "V1", 0, 0, 48);
    place(&mut s, item, "V1", 48, 48, 48);
    s.execute("effects.setParam", json!({"clip": a[0], "effect": "motion", "param": "scale", "value": 150.0})).unwrap();
    let before = s.active_sequence().unwrap().clone();
    let link = before.video_tracks[0].items[0].link;
    let r = s.execute("sequence.reframe", json!({"aspect": "9:16", "nest": true})).unwrap();
    let q = s.project.sequence(ItemId(r["sequence"].as_u64().unwrap())).unwrap().clone();
    let (nested, plain) = (&q.video_tracks[0].items[0], &q.video_tracks[0].items[1]);
    let inner = s.project.sequence(nested.item).expect("the scaled clip became a nest");
    assert_eq!((inner.settings.width, inner.settings.height), (1920, 1080), "nest at the old frame size");
    let kept = &inner.video_tracks[0].items[0];
    assert_eq!(kept.effect("motion").unwrap().param("scale").unwrap().value, ParamValue::Float(150.0), "Motion kept inside");
    assert_eq!(kept.start, Tick::ZERO);
    assert!(nested.effect("reframe").is_some() && nested.effect("motion").unwrap().param("scale").unwrap().value == ParamValue::Float(100.0));
    assert_eq!(nested.effect("motion").unwrap().param("position").unwrap().value, ParamValue::Vec2(assembly_geom::Vec2::new(540.0, 960.0)));
    assert_eq!((nested.start, nested.duration, nested.link), (before.video_tracks[0].items[0].start, before.video_tracks[0].items[0].duration, link));
    assert_eq!(plain.item, ItemId(item), "an untouched clip is not nested");
    assert!(plain.effect("reframe").is_some());
    // without the option nothing is nested
    s.execute("edit.undo", json!({})).unwrap();
    let n = s.project.items.len();
    s.execute("sequence.reframe", json!({"aspect": "9:16"})).unwrap();
    assert_eq!(s.project.items.len(), n + 1, "only the new sequence");
}

/// w12-prj: Display Format is per sequence (the reference editor): `sequence.settings {videoDisplay}` sets
/// the active sequence's own, undoable; others and the project default are untouched; sequences
/// from older files (no field) follow the project's Video Display Format.
#[test]
fn display_format_is_per_sequence() {
    use assembly_time::TimeDisplay;
    let mut s = demo();
    let a = s.state.active_sequence;
    s.execute("sequence.settings", json!({"videoDisplay": "feet35"})).unwrap();
    assert_eq!(s.project.video_display(a), TimeDisplay::Feet35);
    assert_eq!(s.project.settings.video_display, TimeDisplay::Timecode);
    s.execute("file.newSequence", json!({"name": "B", "videoDisplay": "Frames"})).unwrap();
    let b = s.state.active_sequence;
    assert_ne!(a, b);
    assert_eq!(s.project.video_display(b), TimeDisplay::Frames);
    assert_eq!(s.project.video_display(a), TimeDisplay::Feet35, "A keeps its own");
    assert!(s.execute("sequence.settings", json!({"videoDisplay": "parsecs"})).is_err());
    // undo the new sequence and A's change
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.sequence(a.unwrap()).unwrap().settings.video_display, None);
    // no field (older files) = follow the project
    let old: assembly_project::SequenceSettings = serde_json::from_value(json!({
        "width": 1920, "height": 1080, "frame_rate": {"num": 24, "den": 1}, "par": [1, 1], "sample_rate": 48000,
        "drop_frame": false, "preset": "", "audio_master": "Stereo", "preview_codec": "ProRes 422",
        "max_bit_depth": false, "max_render_quality": false, "working_space": "Rec. 709"
    }))
    .unwrap();
    assert_eq!(old.video_display, None);
    s.execute("file.projectSettings.general", json!({"videoDisplay": "frames"})).unwrap();
    assert_eq!(s.project.video_display(a), TimeDisplay::Frames);
}

/// A sequence made from anamorphic interlaced footage (DVD 16:9) takes its pixel aspect and field
/// order; it used to be square-pixel progressive, so the picture showed squeezed.
#[test]
fn sequence_from_clip_keeps_pixel_aspect_and_fields() {
    let mut info = assembly_media::MediaInfo {
        name: "dvd.mpg".into(),
        kind: assembly_media::MediaKind::Movie,
        duration: Tick::from_units(10, 1),
        video: Some(assembly_media::VideoStreamInfo {
            width: 720,
            height: 480,
            frame_rate: assembly_time::FrameRate::FPS_29_97,
            par: (32, 27),
            codec: "MPEG-2".into(),
            pixel_format: "YUV 4:2:0 8-bit, interlaced (lower field first)".into(),
            color: assembly_color::ColorInfo::REC709,
            has_alpha: false,
            bitrate: None,
            hdr: None,
        }),
        audio: None,
        container: "MPEG-PS".into(),
        start_timecode: None,
        file_size: None,
    };
    let st = crate::commands::default_seq_settings_for(&info);
    assert_eq!((st.width, st.height, st.par, st.fields), (720, 480, (32, 27), assembly_project::FieldOrder::LowerFirst));
    if let Some(v) = &mut info.video {
        v.par = (1, 1);
        v.pixel_format = "YUV 4:2:0 8-bit, progressive".into();
    }
    let st = crate::commands::default_seq_settings_for(&info);
    assert_eq!((st.par, st.fields), ((1, 1), assembly_project::FieldOrder::Progressive));
}

/// Anamorphic footage (DVD 16:9, 32:27 pixels) placed in a sequence: Motion's anchor is the
/// picture's centre in that sequence's pixels: 360 in a DVD sequence (the footage is used pixel
/// for pixel; 426.5 there shifted the picture 66 pixels left), 426.5 (853 / 2) in a square-pixel
/// sequence, where the picture shows 853 pixels wide.
#[test]
fn anamorphic_clip_anchor_is_in_sequence_pixels() {
    let mut s = Session::default();
    let g = assembly_media::generators::GeneratorSource::new(
        assembly_media::Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] },
        720,
        480,
        assembly_time::FrameRate::FPS_29_97,
        Tick::from_units(10, 1),
    );
    let p = std::sync::Arc::make_mut(&mut s.project);
    let item = crate::demo::add_generator(p, &s.media, g, "dvd", Label::Iris, None);
    // as imported: the file's pixel aspect, taken into Interpret Footage when added to the project
    if let Some(m) = p.item_mut(item).and_then(|i| i.as_media_mut()) {
        if let Some(v) = m.info.video.as_mut() {
            v.par = (32, 27);
        }
        let info = m.info.clone();
        m.interpret.adopt_file(&info);
    }
    let anchor = |s: &Session| {
        let q = s.active_sequence().unwrap();
        let it = q.video_tracks.iter().flat_map(|t| &t.items).next().unwrap();
        match it.effect("motion").unwrap().param("anchor").unwrap().value {
            ParamValue::Vec2(v) => (v.x, v.y),
            _ => panic!("anchor"),
        }
    };
    s.execute("file.newSequence", json!({"name": "dvd", "fromItem": item.0})).unwrap();
    assert_eq!(s.active_sequence().unwrap().settings.par, (32, 27));
    assert_eq!(anchor(&s), (360.0, 240.0));
    s.execute("file.newSequence", json!({"name": "hd", "fromItem": item.0, "width": 1920, "height": 1080, "par": [1, 1]})).unwrap();
    assert_eq!(anchor(&s), (426.5, 240.0));
}
