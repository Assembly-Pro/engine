//! Tests of the M3.11 Sequence / Markers commands (`sequence_extras`).

use assembly_project::{ItemKind, MarkerKind};
use assembly_time::Tick;
use serde_json::json;

use crate::Session;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn menu_ids(path: &[&str]) -> Vec<&'static str> {
    crate::commands::command_specs().iter().filter(|c| c.menu == path).map(|c| c.id).collect()
}

fn pos(ids: &[&str], id: &str) -> usize {
    ids.iter().position(|x| *x == id).unwrap_or_else(|| panic!("{id} not in {ids:?}"))
}

#[test]
fn sequence_and_markers_menu_order_matches_premiere() {
    let seq = menu_ids(&["Sequence"]);
    let order = [
        "sequence.settings",
        "sequence.deleteRenderFilesInToOut",
        "sequence.matchFrame",
        "sequence.addEdit",
        "trim.edit",
        "sequence.applyVideoTransition",
        "sequence.applyAudioTransition",
        "trim.applyDefaultTransition",
        "sequence.lift",
        "sequence.showThroughEdits",
        "sequence.normalizeMixTrack",
        "sequence.makeSubsequence",
        "sequence.simplify",
        "sequence.addTracks",
    ];
    for w in order.windows(2) {
        assert!(pos(&seq, w[0]) < pos(&seq, w[1]), "{} before {}: {seq:?}", w[0], w[1]);
    }
    assert_eq!(pos(&seq, "trim.applyDefaultTransition"), pos(&seq, "sequence.applyAudioTransition") + 1);
    let spec = crate::commands::find("trim.applyDefaultTransition").unwrap();
    assert_eq!(spec.label, "Apply Default Transitions to Selection");
    assert_eq!(Session::default().shortcuts.primary("trim.applyDefaultTransition").as_deref(), Some("Shift+D"));
    assert_eq!(crate::commands::find("sequence.normalizeMixTrack").unwrap().label, "Normalize Mix Track…");
    let caps = menu_ids(&["Sequence", "Captions"]);
    assert_eq!(pos(&caps, "captions.showActiveOnly"), pos(&caps, "captions.showAll") + 1);
    let markers = menu_ids(&["Markers"]);
    assert_eq!(pos(&markers, "markers.addFlashCue"), pos(&markers, "markers.addChapter") + 1);
}

/// The reference editor: Shift+D puts transitions where selected clips meet each other or a gap; a cut
/// against an unselected clip gets none.
#[test]
fn apply_default_transitions_to_selected_clips() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30, "video": 1, "audio": 1})).unwrap();
    let item = s.execute("file.newColorMatte", json!({"color": "#20cc40", "seconds": 2})).unwrap()["item"].as_u64().unwrap();
    // four butted clips, 0-2-4-6-8 s
    let c: Vec<u64> =
        (0..4).map(|i| s.execute("timeline.place", json!({"item": item, "track": "V1", "seconds": i * 2})).unwrap()["clips"][0].as_u64().unwrap()).collect();
    s.execute("timeline.select", json!({"clips": []})).unwrap();
    assert!(s.execute("trim.applyDefaultTransition", json!({})).is_err(), "nothing selected");
    s.execute("timeline.select", json!({"clips": [c[1], c[2]]})).unwrap();
    assert!(s.is_enabled("trim.applyDefaultTransition"));
    let n_undo = s.history.undo.len();
    s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    let vt = s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    assert_eq!(vt.len(), 1, "only the cut between the two selected clips: {vt:?}");
    assert_eq!((vt[0].from.map(|x| x.0), vt[0].to.map(|x| x.0)), (Some(c[1]), Some(c[2])));
    assert_eq!(vt[0].effect.effect, "cross_dissolve");
    assert_eq!(vt[0].start + Tick(vt[0].duration.0 / 2), Tick::from_seconds_f64(4.0), "centred on the cut");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().video_tracks[0].transitions.is_empty());
    // the last clip: its free end gets one, its cut against the unselected clip does not
    s.execute("timeline.select", json!({"clips": [c[3]]})).unwrap();
    s.execute("trim.applyDefaultTransition", json!({})).unwrap();
    let vt = s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    assert_eq!(vt.len(), 1, "{vt:?}");
    assert_eq!((vt[0].from.map(|x| x.0), vt[0].to), (Some(c[3]), None), "the tail into the gap");
    // a clip between two unselected neighbours: nothing to apply
    s.execute("timeline.select", json!({"clips": [c[1]]})).unwrap();
    assert!(s.execute("trim.applyDefaultTransition", json!({})).is_err());
}

#[test]
fn normalize_mix_track_hits_the_target_peak() {
    let mut s = demo();
    let before = crate::sequence_extras::mix_peak_db(&s).unwrap();
    assert!(before.is_finite());
    let r = s.execute("sequence.normalizeMixTrack", json!({"db": -3.0})).unwrap();
    let after = crate::sequence_extras::mix_peak_db(&s).unwrap();
    assert!((after + 3.0).abs() < 0.05, "peak {after} dB ({r})");
    assert!((r["peakBeforeDb"].as_f64().unwrap() - before).abs() < 1e-9);
    assert!((s.active_sequence().unwrap().master_volume_db - r["masterVolumeDb"].as_f64().unwrap()).abs() < 1e-9);
    assert_eq!(s.history.undo.last().unwrap().0, "Normalize Mix Track");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().master_volume_db, 0.0);
    assert!(s.execute("sequence.normalizeMixTrack", json!({"db": 40.0})).is_err());
    // the default leaves 1 dB of headroom (0 dBFS overshoots once encoded)
    s.execute("sequence.normalizeMixTrack", json!({})).unwrap();
    let p = crate::sequence_extras::mix_peak_db(&s).unwrap();
    assert!((p + 1.0).abs() < 0.05, "default target -1 dB, got {p}");
    s.execute("edit.undo", json!({})).unwrap();
    // no audio: disabled
    s.execute("file.newSequence", json!({"name": "Empty"})).unwrap();
    assert!(!s.is_enabled("sequence.normalizeMixTrack"));
}

#[test]
fn simplify_sequence_makes_a_clean_copy() {
    let mut s = demo();
    let orig_id = s.state.active_sequence.unwrap();
    let orig = s.active_sequence().unwrap().clone();
    // remove the V2 overlay and the A2 score, disable shot 2 (video + linked audio), blur shot 1
    let overlay = orig.video_tracks[1].items[0].id;
    let score = orig.audio_tracks[1].items[0].id;
    s.execute("timeline.select", json!({"clips": [overlay.0, score.0]})).unwrap();
    s.execute("edit.clear", json!({"clips": [overlay.0, score.0]})).unwrap();
    let c2 = orig.video_tracks[0].items[1].id;
    s.execute("timeline.select", json!({"clips": [c2.0]})).unwrap();
    s.execute("clip.enable", json!({})).unwrap();
    let blur = orig.video_tracks[0].items[0].id;
    s.execute("effects.apply", json!({"clips": [blur.0], "effect": "gaussian_blur"})).unwrap();
    let n_items = s.project.items.len();
    let r = s.execute("sequence.simplify", json!({"removeDisabled": true, "removeEmptyTracks": true, "closeGaps": true, "removeVideoEffects": true})).unwrap();
    assert_eq!(s.project.items.len(), n_items + 1);
    let new_id = assembly_project::ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!(s.state.active_sequence, Some(new_id), "the copy opens");
    assert_eq!(s.project.item(new_id).unwrap().name, "Main Edit (Simplified)");
    let q = s.project.sequence(new_id).unwrap();
    q.check().unwrap();
    assert!(q.find_item(c2).is_none());
    assert!(q.all_tracks().all(|t| t.items.iter().all(|i| i.enabled)));
    assert_eq!(r["removedClips"], 2, "{r}");
    // V2 / V3 / A2 / A3 were empty
    assert_eq!((q.video_tracks.len(), q.audio_tracks.len()), (1, 1), "{r}");
    // the gap left by shot 2 is closed: V1 is continuous from 0
    let v1 = &q.video_tracks[0].items;
    assert_eq!(v1[0].start, Tick::ZERO);
    for w in v1.windows(2) {
        assert_eq!(w[0].end(), w[1].start);
    }
    assert_eq!(r["closedGaps"].as_i64().unwrap(), orig.video_tracks[0].items[1].duration.0);
    // effects: Gaussian Blur and the demo's colour grade gone, Motion & Opacity kept
    assert!(q.video_tracks.iter().flat_map(|t| &t.items).all(|i| i.effects.iter().all(|e| e.def().is_some_and(|d| d.intrinsic))));
    assert!(q.video_tracks[0].items[0].effect("motion").is_some());
    // the original is untouched
    let o = s.project.sequence(orig_id).unwrap();
    assert!(o.find_item(c2).is_some() && o.video_tracks.len() == 3);
    // keep audio only
    s.execute("sequence.open", json!({"item": orig_id.0})).unwrap();
    let r2 = s.execute("sequence.simplify", json!({"keep": "audio", "name": "Audio Only"})).unwrap();
    let q2 = s.project.sequence(assembly_project::ItemId(r2["sequence"].as_u64().unwrap())).unwrap();
    assert!(q2.video_tracks.is_empty() && !q2.audio_tracks.is_empty());
    assert!(q2.all_tracks().flat_map(|t| &t.items).all(|i| i.link.is_none()), "links to removed video are dropped");
    assert!(s.execute("sequence.simplify", json!({"keep": "nope"})).is_err());
    // undo removes the copy
    let n = s.project.items.len();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.items.len(), n - 1);
    assert!(matches!(s.project.item(orig_id).unwrap().kind, ItemKind::Sequence(_)));
}

#[test]
fn simplify_moves_clips_down_where_they_fit() {
    let s = demo();
    let mut q = s.active_sequence().unwrap().clone();
    // the V2 overlay sits over V1 shots: it can't move; delete V1 under it and it can
    let ov = q.video_tracks[1].items[0].clone();
    let o = crate::sequence_extras::SimplifyOptions::from_params(&json!({"moveClipsDown": true, "removeEmptyTracks": false})).unwrap();
    let mut a = q.clone();
    crate::sequence_extras::simplify_sequence(&s.project, &mut a, &o);
    assert!(a.video_tracks[1].item(ov.id).is_some());
    let under: Vec<_> = q.video_tracks[0].items.iter().filter(|i| i.range().overlaps(&ov.range())).map(|i| i.id).collect();
    assembly_edit::delete_items(&mut q, &under);
    for t in &mut q.video_tracks {
        t.transitions.clear();
    }
    let r = crate::sequence_extras::simplify_sequence(&s.project, &mut q, &o);
    assert_eq!(r["movedClips"], 1);
    assert!(q.video_tracks[0].item(ov.id).is_some() && q.video_tracks[1].items.is_empty());
    q.check().unwrap();
}

#[test]
fn show_active_caption_track_only() {
    let mut s = demo();
    assert!(!s.is_enabled("captions.showActiveOnly"), "no caption tracks");
    let a = s.execute("captions.newTrack", json!({"name": "English"})).unwrap();
    let b = s.execute("captions.newTrack", json!({"name": "French"})).unwrap();
    let id_of = |v: &serde_json::Value| v["track"].as_u64().or_else(|| v.as_u64()).unwrap();
    let (ta, tb) = (id_of(&a), id_of(&b));
    s.execute("captions.showActiveOnly", json!({"track": tb})).unwrap();
    let on: Vec<(u64, bool)> = s.active_sequence().unwrap().caption_tracks.iter().map(|t| (t.id.0, t.enabled)).collect();
    assert!(on.contains(&(tb, true)) && on.contains(&(ta, false)), "{on:?}");
    s.execute("captions.showActiveOnly", json!({"track": "C1"})).unwrap();
    let first = s.active_sequence().unwrap().caption_tracks[0].id.0;
    assert!(s.active_sequence().unwrap().caption_tracks.iter().all(|t| t.enabled == (t.id.0 == first)));
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().caption_tracks.iter().any(|t| t.id.0 == tb && t.enabled));
    assert!(s.execute("captions.showActiveOnly", json!({"track": "C9"})).is_err());
}

#[test]
fn flash_cue_markers_round_trip() {
    let mut s = demo();
    let r = s.execute("markers.addFlashCue", json!({"seconds": 2.0, "comment": "cue"})).unwrap();
    let id = r["marker"].as_u64().unwrap();
    let q = s.active_sequence().unwrap();
    let m = q.markers.iter().find(|m| m.id.0 == id).unwrap();
    assert_eq!((m.kind, m.name.as_str(), m.comment.as_str()), (MarkerKind::FlashCue, "Cue Point 1", "cue"));
    assert_eq!(m.start, s.sequence_rate().snap(Tick::from_seconds_f64(2.0)));
    let back = assembly_format::decode(&assembly_format::encode(&s.project, false).unwrap()).unwrap().project;
    assert_eq!(back, *s.project);
    let r2 = s.execute("markers.addFlashCue", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.markers.iter().find(|m| m.id.0 == r2["marker"].as_u64().unwrap()).unwrap().name, "Cue Point 2");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().markers.iter().all(|m| m.kind != MarkerKind::FlashCue));
}

/// `sequence.settings` takes the sizes and rates `file.newSequence` takes, so a saved project always opens again.
#[test]
fn sequence_settings_refuses_sizes_a_saved_project_could_not_open_with() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    for bad in [json!({"width": 70000}), json!({"width": 0}), json!({"height": 4294967295u64}), json!({"sampleRate": 4294967295u64}), json!({"width": -5})] {
        assert!(s.execute("sequence.settings", bad.clone()).is_err(), "{bad}");
    }
    let st = &s.active_sequence().unwrap().settings;
    assert_eq!((st.width, st.height), (320, 180), "nothing changed by a refused call");
    s.execute("sequence.settings", json!({"width": 16384, "height": 16384, "sampleRate": 96000})).unwrap();
    let st = &s.active_sequence().unwrap().settings;
    assert_eq!((st.width, st.height, st.sample_rate), (16384, 16384, 96000));
    let bytes = assembly_format::encode(&s.project, false).unwrap();
    assert!(assembly_format::decode(&bytes).is_ok(), "the largest size saves and opens again");
}
