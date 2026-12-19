use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use assembly_engine::{Services, Session};
use assembly_project::ClipId;
use assembly_time::Tick;
use serde_json::{Value, json};

#[derive(Default)]
struct Files(Mutex<BTreeMap<String, Vec<u8>>>);

impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.lock().unwrap().get(path).cloned().ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
    fn write_file(&self, path: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.0.lock().unwrap().insert(path.into(), bytes.to_vec());
        Ok(())
    }
}

fn fixture() -> (Session, Arc<Files>, [ClipId; 4]) {
    let files = Arc::new(Files::default());
    let mut s = Session::new(files.clone());
    let item = s.execute("file.newBarsAndTone", json!({"seconds":10})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
    let sequence = s.state.active_sequence.unwrap();
    let q = Arc::make_mut(&mut s.project).sequence_mut(sequence).unwrap();
    q.video_tracks[0].items[0].duration = Tick::from_seconds_f64(4.0);
    q.video_tracks[0].items[0].source_in = Tick::from_seconds_f64(0.5);
    q.audio_tracks[0].items[0].start = Tick::from_seconds_f64(1.0);
    q.audio_tracks[0].items[0].duration = Tick::from_seconds_f64(2.0);
    q.audio_tracks[0].items[0].source_in = Tick::from_seconds_f64(3.0);
    s.execute(
        "timeline.place",
        json!({"item":item,"track":"V1","seconds":6,"sourceIn":Tick::from_seconds_f64(4.0).0,"duration":Tick::from_seconds_f64(2.0).0}),
    )
    .unwrap();
    let q = s.active_sequence().unwrap();
    let ids = [q.video_tracks[0].items[0].id, q.audio_tracks[0].items[0].id, q.video_tracks[0].items[1].id, q.audio_tracks[0].items[1].id];
    s.execute("effects.setParam", json!({"clip":ids[0].0,"effect":"opacity","param":"opacity","value":70.0})).unwrap();
    s.execute("effects.setParam", json!({"clip":ids[1].0,"effect":"volume","param":"level","value":-6.0})).unwrap();
    s.saved_revision = s.revision;
    (s, files, ids)
}

fn select_case(s: &mut Session, ids: [ClipId; 4], case: &str) -> Vec<ClipId> {
    let clips = match case {
        "audio" => vec![ids[1].0],
        "video" => vec![ids[0].0],
        "mixed" => vec![ids[1].0, ids[2].0],
        "linked" => vec![ids[0].0],
        _ => panic!("unknown fixture selection"),
    };
    let params = if case == "linked" { json!({"clips":clips}) } else { json!({"clips":clips,"linked":false}) };
    s.execute("timeline.select", params).unwrap();
    s.state.selection.clone()
}

fn assert_exact_clipboard(s: &Session, selected: &[ClipId], original: &assembly_project::Sequence) {
    let mut copied: Vec<_> = s.state.clipboard.iter().map(|(_, _, item)| item.id).collect();
    let mut selected_ids = selected.to_vec();
    copied.sort();
    selected_ids.sort();
    assert_eq!(copied, selected_ids);
    let first = selected.iter().map(|clip| original.find_item(*clip).unwrap().1.start).min().unwrap();
    for (_, _, copied) in &s.state.clipboard {
        let mut expected = original.find_item(copied.id).unwrap().1.clone();
        expected.start -= first;
        assert_eq!(serde_json::to_value(copied).unwrap(), serde_json::to_value(expected).unwrap(), "source offsets, effects and link identity survive copying");
    }
}

#[test]
fn copy_keeps_exact_component_or_mixed_selection_without_editing_project() {
    for case in ["audio", "video", "mixed", "linked"] {
        let (mut s, _, ids) = fixture();
        let selected = select_case(&mut s, ids, case);
        let original = s.active_sequence().unwrap().clone();
        let project = serde_json::to_value(&s.project).unwrap();
        let history = (s.history.undo.len(), s.history.redo.len());
        let revision = s.revision;
        let result = s.execute("edit.copy", json!({})).unwrap();
        assert_eq!(result["copied"], selected.len());
        assert_exact_clipboard(&s, &selected, &original);
        assert_eq!(s.state.selection, selected);
        assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
        assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
        assert_eq!(s.revision, revision);
        assert!(!s.is_dirty());
    }
}

#[test]
fn cut_removes_only_selected_components_and_is_one_undoable_edit() {
    for case in ["audio", "video", "mixed", "linked"] {
        let (mut s, _, ids) = fixture();
        let selected = select_case(&mut s, ids, case);
        let original = s.active_sequence().unwrap().clone();
        let project = serde_json::to_value(&s.project).unwrap();
        let history = s.history.undo.len();
        s.execute("edit.cut", json!({})).unwrap();
        assert_exact_clipboard(&s, &selected, &original);
        for clip in ids {
            assert_eq!(s.active_sequence().unwrap().find_item(clip).is_none(), selected.contains(&clip), "{case}: {clip:?}");
        }
        assert_eq!(s.history.undo.len(), history + 1);
        assert!(s.is_dirty());
        let cut = serde_json::to_value(&s.project).unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
        s.execute("edit.redo", json!({})).unwrap();
        assert_eq!(serde_json::to_value(&s.project).unwrap(), cut);
    }
}

#[test]
fn copied_marker_span_follows_selected_audio_instead_of_its_longer_video_partner() {
    for command in ["edit.copy", "edit.cut"] {
        let (mut s, _, ids) = fixture();
        for (seconds, name) in [(0.5, "before"), (1.0, "start"), (1.5, "inside"), (3.0, "end"), (3.5, "after")] {
            s.execute("markers.add", json!({"time":Tick::from_seconds_f64(seconds).0,"name":name})).unwrap();
        }
        s.execute("markers.copyPasteIncludesSequenceMarkers", json!({"on":true})).unwrap();
        select_case(&mut s, ids, "audio");
        s.execute(command, json!({})).unwrap();
        assert_eq!(s.state.clipboard_markers.iter().map(|marker| marker.name.as_str()).collect::<Vec<_>>(), vec!["start", "inside"]);
        assert_eq!(s.state.clipboard_markers[0].start, Tick::ZERO);
        assert_eq!(s.state.clipboard_markers[1].start, Tick::from_seconds_f64(0.5));
        assert_eq!(s.active_sequence().unwrap().markers.len(), 5, "Cut does not ripple or remove sequence markers");
    }
}

#[test]
fn exact_cut_and_copy_preserve_existing_track_lock_rules() {
    for selected_locked in [false, true] {
        for command in ["edit.copy", "edit.cut"] {
            let (mut s, _, ids) = fixture();
            let track = if selected_locked { "A1" } else { "V1" };
            // TL-028: clips on a locked track can't be selected, so lock after selecting
            let selected = select_case(&mut s, ids, "audio");
            s.execute("timeline.setTrack", json!({"track":track,"locked":true})).unwrap();
            let original = s.active_sequence().unwrap().clone();
            s.execute(command, json!({})).unwrap();
            assert_exact_clipboard(&s, &selected, &original);
            assert!(s.active_sequence().unwrap().find_item(ids[0]).is_some(), "the unselected video survives");
            assert_eq!(s.active_sequence().unwrap().find_item(ids[1]).is_some(), command == "edit.copy" || selected_locked);
        }
    }
}

#[test]
fn pasted_component_stays_independent_and_survives_save_reopen() {
    let (mut s, files, ids) = fixture();
    select_case(&mut s, ids, "audio");
    s.execute("edit.copy", json!({})).unwrap();
    let original = s.state.clipboard[0].2.clone();
    s.execute("playhead.set", json!({"seconds":12})).unwrap();
    s.execute("edit.paste", json!({})).unwrap();
    assert_eq!(s.state.selection.len(), 1);
    let pasted = s.active_sequence().unwrap().find_item(s.state.selection[0]).unwrap().1;
    assert_eq!(pasted.source_in, original.source_in);
    assert_eq!(pasted.duration, original.duration);
    assert_eq!(serde_json::to_value(&pasted.effects).unwrap(), serde_json::to_value(&original.effects).unwrap());
    assert_ne!(pasted.link, original.link, "existing Paste assigns a fresh link identity");
    s.execute("file.saveAs", json!({"path":"/fixture/clipboard.assembly"})).unwrap();
    let saved: Value = serde_json::to_value(&s.project).unwrap();
    let mut reopened = Session::new(files);
    reopened.execute("file.open", json!({"path":"/fixture/clipboard.assembly"})).unwrap();
    assert_eq!(serde_json::to_value(&reopened.project).unwrap(), saved);
    assert!(!reopened.is_dirty());
}
