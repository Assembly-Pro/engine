//! Wave-3 timeline / trim / multicam parity rows (nle/w3-edit): each edit runs on a plain and on a
//! podcast-episode sequence and undoes in one step.

use assembly_project::{ClipId, TrackItem};
use assembly_time::Tick;
use serde_json::json;

use crate::Session;

/// The demo project; with `podcast` its active sequence is marked as a podcast episode (the
/// panel-media document routes razor/move edits through the podcast wrappers).
fn demo(podcast: bool) -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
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
    s
}

fn v1(s: &Session) -> Vec<TrackItem> {
    s.active_sequence().unwrap().video_tracks[0].items.clone()
}

fn selection(s: &Session) -> Vec<u64> {
    let mut v: Vec<u64> = s.state.selection.iter().map(|c| c.0).collect();
    v.sort();
    v
}

/// TL-088: clicking one member of a group selects the whole group (and its linked partners);
/// Option-click (linked:false) still picks a single clip; Ungroup ends it. Group is one undo step.
#[test]
fn grouped_clips_select_together_and_option_click_picks_one() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let c = v1(&s);
        let (a, b) = (c[0].id.0, c[1].id.0);
        s.execute("timeline.select", json!({"clips": [a, b], "linked": false})).unwrap();
        let before = s.project.clone();
        s.execute("clip.group", json!({})).unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before, "group undoes in one step (podcast {podcast})");
        s.execute("edit.redo", json!({})).unwrap();

        s.execute("timeline.select", json!({"clips": [a]})).unwrap();
        let mut want: Vec<u64> = crate::commands::with_links(&s, &[ClipId(a), ClipId(b)]).iter().map(|c| c.0).collect();
        want.sort();
        assert_eq!(selection(&s), want, "a click selects the group and its links (podcast {podcast})");
        assert!(want.contains(&b));

        s.execute("timeline.select", json!({"clips": [a], "linked": false})).unwrap();
        assert_eq!(selection(&s), vec![a], "Option-click picks one member");

        s.execute("timeline.select", json!({"clips": [a, b], "linked": false})).unwrap();
        s.execute("clip.ungroup", json!({})).unwrap();
        s.execute("timeline.select", json!({"clips": [a]})).unwrap();
        assert!(!selection(&s).contains(&b), "ungrouped clips select alone");
    }
}

fn counts(s: &Session) -> (usize, usize) {
    let q = s.active_sequence().unwrap();
    (q.video_tracks.iter().map(|t| t.items.len()).sum(), q.audio_tracks.iter().map(|t| t.items.len()).sum())
}

/// TRM-006: Add Edit with clips selected cuts only the selected clips under the playhead; with
/// none selected (or none under the playhead) it cuts the targeted tracks. One undo step.
#[test]
fn add_edit_cuts_only_selected_clips_under_the_playhead() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let c = v1(&s)[0].clone();
        let t = c.start + assembly_time::Tick(c.duration.0 / 2);
        s.execute("playhead.set", json!({"time": t.0})).unwrap();
        let (v0, a0) = counts(&s);
        s.execute("timeline.select", json!({"clips": [c.id.0], "linked": false})).unwrap();
        let before = s.project.clone();
        s.execute("sequence.addEdit", json!({})).unwrap();
        assert_eq!(counts(&s), (v0 + 1, a0), "only the selected video clip is cut (podcast {podcast})");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before);

        s.execute("timeline.select", json!({"clips": []})).unwrap();
        s.execute("sequence.addEdit", json!({})).unwrap();
        let (v, a) = counts(&s);
        assert!(v == v0 + 1 && a > a0, "no selection: every targeted track is cut ({v0},{a0}) -> ({v},{a})");
    }
}

/// TL-087: a linked clip moved apart from its partner reports a signed offset; Move into Sync puts
/// it back, Slip into Sync slips its media instead (it stays put). One undo step each.
#[test]
fn out_of_sync_offset_and_move_or_slip_into_sync() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let c = v1(&s).into_iter().find(|i| i.link.is_some()).expect("a linked V1 clip");
        let rate = s.sequence_rate();
        s.state.linked_selection = false;
        s.execute("timeline.select", json!({"clips": [c.id.0], "linked": false})).unwrap();
        s.execute("timeline.nudgeRight5", json!({})).unwrap();
        let off = |s: &Session, id: ClipId| crate::keyboard::sync_offset(s.active_sequence().unwrap(), id, false);
        assert_eq!(off(&s, c.id), Some(rate.tick_of(5)), "podcast {podcast}");
        let partner = s.active_sequence().unwrap().audio_tracks.iter().flat_map(|t| &t.items).find(|i| i.link == c.link).unwrap().id;
        assert_eq!(off(&s, partner), Some(-rate.tick_of(5)));

        let before = s.project.clone();
        s.execute("clip.moveIntoSync", json!({"clip": c.id.0})).unwrap();
        assert_eq!(off(&s, c.id), None);
        assert_eq!(s.active_sequence().unwrap().find_item(c.id).unwrap().1.start, c.start);
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before);

        s.execute("clip.slipIntoSync", json!({"clip": c.id.0})).unwrap();
        let it = s.active_sequence().unwrap().find_item(c.id).unwrap().1.clone();
        assert_eq!(off(&s, c.id), None);
        assert_eq!(it.start, c.start + rate.tick_of(5), "slip keeps the clip where it is");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before);
        assert!(s.execute("clip.moveIntoSync", json!({"clip": partner.0 + 999_999})).is_err());
    }
}

/// TRM-041: a ripple trim closes the gap after material that ends at the edit on a sync-locked
/// track and stops when that gap is used up (one undo step).
#[test]
fn ripple_trim_closes_the_gap_on_a_sync_locked_track() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let rate = s.sequence_rate();
        let c = v1(&s)[0].clone();
        s.execute("sequence.addTracks", json!({"video": 1})).unwrap();
        // only V1 and the new top track take part
        let seq_id = s.state.active_sequence.unwrap();
        let mut p = (*s.project).clone();
        let seq = p.sequence_mut(seq_id).unwrap();
        let top = seq.video_tracks.len() - 1;
        for (i, t) in seq.video_tracks.iter_mut().enumerate() {
            t.sync_lock = i == 0 || i == top;
        }
        for t in &mut seq.audio_tracks {
            t.sync_lock = false;
        }
        let top = seq.video_tracks[top].id.0;
        s.project = std::sync::Arc::new(p);
        let place = |s: &mut Session, at: assembly_time::Tick, dur: assembly_time::Tick| {
            s.execute("timeline.place", json!({"item": c.item.0, "track": top, "time": at.0, "duration": dur.0, "audio": false})).unwrap();
        };
        place(&mut s, assembly_time::Tick::ZERO, c.end());
        place(&mut s, c.end() + rate.tick_of(10), rate.tick_of(10));
        let before = s.project.clone();
        s.execute("timeline.trim", json!({"clip": c.id.0, "edge": "out", "mode": "ripple", "delta": -rate.tick_of(30).0, "linked": false})).unwrap();
        assert_eq!(v1(&s)[0].end(), c.end() - rate.tick_of(10), "limited to the 10-frame gap (podcast {podcast})");
        let top_starts: Vec<_> = s.active_sequence().unwrap().video_tracks.last().unwrap().items.iter().map(|i| i.start).collect();
        assert_eq!(top_starts, vec![assembly_time::Tick::ZERO, c.end()]);
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before, "one undo step (podcast {podcast})");
    }
}

/// SRC-045: a timeline clip opened in Source shows its own In/Out; marking there trims that clip
/// (one undo step), the master clip's marks stay; opening the master again shows its marks.
#[test]
fn open_clip_in_source_marks_trim_the_clip() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let c = v1(&s).into_iter().find(|c| s.project.item(c.item).is_some_and(|i| i.as_media().is_some())).unwrap();
        let master = |s: &Session| s.project.item(c.item).and_then(|i| i.as_media()).map(|m| (m.mark_in, m.mark_out)).unwrap();
        let marks = master(&s);
        s.execute("source.openClip", json!({"clip": c.id.0})).unwrap();
        assert_eq!(s.state.source_item, Some(c.item));
        let view = crate::clip_ops::source_view(&s, c.item).unwrap();
        let fd = view.rate.frame_duration();
        assert_eq!((view.mark_in, view.mark_out), (Some(c.source_in), Some(c.source_out() - fd)), "podcast {podcast}");
        let before = s.project.clone();
        s.execute("markers.markIn", json!({"target": "source", "time": (c.source_in + Tick(fd.0 * 5)).0})).unwrap();
        let now = v1(&s).into_iter().find(|x| x.id == c.id).unwrap();
        assert_eq!(now.source_in, c.source_in + Tick(fd.0 * 5), "podcast {podcast}");
        assert_eq!(now.end(), c.end(), "a regular trim: the Out stays");
        assert_eq!(master(&s), marks, "the master's marks are untouched");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before, "one undo step (podcast {podcast})");
        s.execute("markers.markOut", json!({"target": "source", "time": (c.source_out() - Tick(fd.0 * 4)).0})).unwrap();
        let now = v1(&s).into_iter().find(|x| x.id == c.id).unwrap();
        assert_eq!(now.source_out(), c.source_out() - Tick(fd.0 * 3), "the Out frame is the last one shown");
        s.execute("source.open", json!({"item": c.item.0})).unwrap();
        let view = crate::clip_ops::source_view(&s, c.item).unwrap();
        assert_eq!((view.mark_in, view.mark_out), marks, "the master again");
    }
}

/// TL-087: reversed linked clips get an offset (and Slip into Sync fixes it); unlinked clips get one
/// only with Settings ▸ Timeline ▸ "Display out of sync indicators for unlinked clips".
#[test]
fn out_of_sync_for_reversed_and_unlinked_clips() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let c = v1(&s).into_iter().find(|i| i.link.is_some()).expect("a linked V1 clip");
        let rate = s.sequence_rate();
        let off = |s: &Session, id: ClipId, unlinked: bool| crate::keyboard::sync_offset(s.active_sequence().unwrap(), id, unlinked);
        s.state.linked_selection = true;
        s.execute("timeline.select", json!({"clips": [c.id.0]})).unwrap();
        s.execute("clip.speedDuration", json!({"speed": 100, "reverse": true})).unwrap();
        assert!(s.active_sequence().unwrap().find_item(c.id).unwrap().1.reverse);
        assert_eq!(off(&s, c.id, false), None, "reversed together: in sync (podcast {podcast})");
        s.state.linked_selection = false;
        s.execute("timeline.select", json!({"clips": [c.id.0], "linked": false})).unwrap();
        s.execute("timeline.nudgeRight5", json!({})).unwrap();
        assert_eq!(off(&s, c.id, false), Some(rate.tick_of(5)), "podcast {podcast}");
        s.execute("clip.slipIntoSync", json!({"clip": c.id.0})).unwrap();
        assert_eq!(off(&s, c.id, false), None, "slipped back into sync while reversed");

        // unlink the pair, then nudge the video: only the preference shows the offset
        s.execute("timeline.select", json!({"clips": [c.id.0]})).unwrap();
        s.state.linked_selection = true;
        let pair = crate::commands::with_links(&s, &[c.id]);
        s.execute("clip.link", json!({"clips": pair.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
        assert!(s.active_sequence().unwrap().find_item(c.id).unwrap().1.link.is_none());
        s.execute("timeline.select", json!({"clips": [c.id.0], "linked": false})).unwrap();
        s.execute("timeline.nudgeRight5", json!({})).unwrap();
        assert_eq!(off(&s, c.id, false), None);
        assert_eq!(off(&s, c.id, true), Some(rate.tick_of(5)), "podcast {podcast}");
        s.execute("prefs.set", json!({"key": "timeline.outOfSyncUnlinked", "value": true})).unwrap();
        s.execute("clip.moveIntoSync", json!({"clip": c.id.0})).unwrap();
        assert_eq!(off(&s, c.id, true), None);
    }
}

/// TL-072: `markers.setInOut` moves both sequence marks in one undo step; an In after the Out is
/// refused.
#[test]
fn set_in_out_moves_both_marks_in_one_step() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let r = s.sequence_rate();
        s.execute("markers.markIn", json!({"time": r.tick_of(10).0})).unwrap();
        s.execute("markers.markOut", json!({"time": r.tick_of(20).0})).unwrap();
        s.execute("markers.setInOut", json!({"in": r.tick_of(30).0, "out": r.tick_of(40).0})).unwrap();
        let marks = |s: &Session| s.active_sequence().map(|q| (q.mark_in, q.mark_out)).unwrap();
        assert_eq!(marks(&s), (Some(r.tick_of(30)), Some(r.tick_of(40))), "podcast={podcast}");
        s.undo();
        assert_eq!(marks(&s), (Some(r.tick_of(10)), Some(r.tick_of(20))), "one undo step");
        assert!(s.execute("markers.setInOut", json!({"in": r.tick_of(5).0, "out": r.tick_of(4).0})).is_err());
        assert_eq!(marks(&s), (Some(r.tick_of(10)), Some(r.tick_of(20))));
    }
}

/// SRC-052: marking a Source In after its Out clears the Out, and an Out before the In clears the In.
#[test]
fn source_in_after_out_clears_the_other_mark() {
    let mut s = demo(false);
    let item = v1(&s)[0].item;
    let r = s.sequence_rate();
    s.execute("source.open", json!({"item": item.0})).unwrap();
    let marks = |s: &Session| s.project.item(item).and_then(|i| i.as_media()).map(|m| (m.mark_in, m.mark_out)).unwrap();
    s.execute("project.setMarks", json!({"in": r.tick_of(10).0, "out": r.tick_of(20).0})).unwrap();
    s.execute("markers.markIn", json!({"target": "source", "time": r.tick_of(30).0})).unwrap();
    assert_eq!(marks(&s), (Some(r.tick_of(30)), None));
    s.execute("markers.markOut", json!({"target": "source", "time": r.tick_of(40).0})).unwrap();
    s.execute("markers.markOut", json!({"target": "source", "time": r.tick_of(5).0})).unwrap();
    assert_eq!(marks(&s), (None, Some(r.tick_of(5))));
}

/// TL-097: Sequence Settings' Start Time; typed timecodes count from it (one undo step).
#[test]
fn sequence_start_time_offsets_typed_timecode() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let r = s.sequence_rate();
        let base = r.timecode_base();
        s.execute("sequence.settings", json!({"startTime": "01:00:00:00"})).unwrap();
        assert_eq!(s.active_sequence().unwrap().start_timecode, base * 3600, "podcast={podcast}");
        s.execute("playhead.set", json!({"timecode": "01:00:02:00"})).unwrap();
        assert_eq!(r.frame_at(s.playhead()), base * 2);
        s.execute("playhead.set", json!({"timecode": "+10"})).unwrap();
        assert_eq!(r.frame_at(s.playhead()), base * 2 + 10, "relative entry unchanged");
        for bad in ["-00:00:01:00", "+5", "soon"] {
            assert!(s.execute("sequence.settings", json!({"startTime": bad})).is_err(), "{bad}");
        }
        assert_eq!(s.active_sequence().unwrap().start_timecode, base * 3600);
        s.undo();
        assert_eq!(s.active_sequence().unwrap().start_timecode, 0);
    }
}

/// SRC-017: Mark Clip (X) on the timeline marks the clip on the topmost targeted track; with
/// that track untargeted it falls to the next one down (one undo step).
#[test]
fn mark_clip_uses_the_topmost_targeted_track() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let r = s.sequence_rate();
        let base = v1(&s)[0].clone();
        s.execute("sequence.addTracks", json!({"video": 1, "audio": 0})).unwrap();
        let top = s.active_sequence().unwrap().video_tracks.len();
        let at = base.start + r.tick_of(5);
        s.execute("timeline.place", json!({"item": base.item.0, "track": format!("V{top}"), "time": at.0})).unwrap();
        let upper = s.active_sequence().unwrap().video_tracks[top - 1].items[0].range();
        assert_ne!(upper, base.range());
        s.set_playhead(at + r.tick_of(1));
        let marks = |s: &Session| s.active_sequence().map(|q| (q.mark_in, q.mark_out)).unwrap();
        s.execute("markers.markClip", json!({})).unwrap();
        assert_eq!(marks(&s), (Some(upper.start), Some(upper.end() - r.frame_duration())), "podcast={podcast}");
        s.execute(&format!("timeline.toggleTargetV{top}"), json!({})).unwrap();
        s.execute("markers.markClip", json!({})).unwrap();
        let below = s
            .active_sequence()
            .unwrap()
            .video_tracks
            .iter()
            .rev()
            .filter(|t| s.targeting().targeted.contains(&t.id))
            .find_map(|t| t.item_at(s.playhead()).map(|i| i.range()))
            .unwrap();
        assert_eq!(marks(&s), (Some(below.start), Some(below.end() - r.frame_duration())));
        s.undo();
        assert_eq!(marks(&s), (Some(upper.start), Some(upper.end() - r.frame_duration())), "one undo step");
    }
}

/// SRC-029: Insert / Overwrite with the Project panel's selection (`items`) edit the items one
/// after another at the playhead, leaving the Source monitor alone.
#[test]
fn insert_and_overwrite_project_items_in_order() {
    for podcast in [false, true] {
        let mut s = demo(podcast);
        let mut media: Vec<assembly_project::ItemId> =
            s.project.items.values().filter(|i| i.as_media().is_some_and(|m| m.info.has_video())).map(|i| i.id).collect();
        media.sort();
        let (a, b) = (media[0], media[1]);
        let src = s.state.source_item;
        let t0 = s.playhead();
        let n0 = v1(&s).len();
        s.execute("project.select", json!({"items": [b.0, a.0]})).unwrap();
        let r = s.execute("source.insert", json!({"items": [b.0, a.0]})).unwrap();
        assert!(!r["clips"].as_array().unwrap().is_empty(), "podcast={podcast}");
        let placed: Vec<TrackItem> = v1(&s).into_iter().filter(|c| c.start >= t0 && (c.item == a || c.item == b)).collect();
        assert_eq!(placed.first().map(|c| (c.item, c.start)), Some((b, t0)), "first item at the playhead");
        let first_end = placed[0].end();
        assert!(placed.iter().any(|c| c.item == a && c.start == first_end), "the next follows it");
        assert_eq!(s.state.source_item, src, "Source unchanged");
        s.undo();
        s.undo();
        assert_eq!(v1(&s).len(), n0, "one undo step per item");
        assert!(s.execute("source.overwrite", json!({"items": [s.state.active_sequence.unwrap().0]})).is_err(), "not into itself");
        assert!(s.execute("source.overwrite", json!({"items": [999_999]})).is_err());
    }
}
