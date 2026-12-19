//! Marker dialog, clip markers, marker export / import (`marker_tools`).

use super::*;
use assembly_project::{Label, MarkerId, MarkerKind};
use serde_json::json;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn f(s: &Session, frames: i64) -> Tick {
    s.sequence_rate().tick_of(frames)
}

fn seq_marker(s: &Session, id: u64) -> assembly_project::Marker {
    s.active_sequence().unwrap().markers.iter().find(|m| m.id.0 == id).unwrap().clone()
}

#[test]
fn marker_edit_sets_every_dialog_field_in_one_undo_step() {
    let mut s = demo();
    s.execute("playhead.set", json!({"frame": 24})).unwrap();
    let id = s.execute("markers.add", json!({})).unwrap()["marker"].as_u64().unwrap();
    let undo = s.history.undo.len();
    s.execute(
        "markers.edit",
        json!({"marker": id, "name": "Intro", "comment": "tighten", "color": "Rose", "kind": "chapter", "durationTimecode": "00:00:02:00"}),
    )
    .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let m = seq_marker(&s, id);
    assert_eq!((m.name.as_str(), m.comment.as_str(), m.color, m.kind), ("Intro", "tighten", Label::Rose, MarkerKind::Chapter));
    assert_eq!(m.duration, f(&s, 48));
    s.undo();
    assert_eq!(seq_marker(&s, id).name, "");
    assert!(s.execute("markers.edit", json!({"marker": id, "kind": "nope"})).is_err());
    assert!(s.execute("markers.edit", json!({"marker": 999_999_999})).is_err());
    // delete by id
    s.execute("markers.clearCurrent", json!({"marker": id})).unwrap();
    assert!(s.active_sequence().unwrap().markers.iter().all(|m| m.id.0 != id));
}

#[test]
fn clip_markers_land_on_the_master_clip_and_show_on_the_timeline_clip() {
    let mut s = demo();
    let at = f(&s, 30);
    s.execute("playhead.set", json!({"time": at.0})).unwrap();
    let ti = s.active_sequence().unwrap().video_tracks[0].items.iter().find(|c| c.start <= at && at < c.end()).unwrap().clone();
    let media = crate::clip_ops::media_root(&s.project, ti.item).unwrap().0;
    let seq_before = s.active_sequence().unwrap().markers.len();
    let undo = s.history.undo.len();
    let id = s.execute("markers.add", json!({"clip": ti.id.0, "name": "Clap"})).unwrap()["marker"].as_u64().unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(s.active_sequence().unwrap().markers.len(), seq_before, "not a sequence marker");
    let m = s.project.item(media).unwrap().as_media().unwrap().markers.iter().find(|m| m.id.0 == id).unwrap().clone();
    assert_eq!(m.start, ti.source_time_at(at), "media time");
    let ti = s.active_sequence().unwrap().find_item(ti.id).unwrap().1.clone();
    let shown = crate::marker_tools::clip_markers(&s.project, &ti);
    assert!(shown.iter().any(|(k, t)| k.id.0 == id && *t == at), "shown on the clip at the playhead: {shown:?}");
    // the dialog's edit and delete find clip markers too
    s.execute("markers.edit", json!({"marker": id, "comment": "sync"})).unwrap();
    assert_eq!(crate::marker_tools::find(&s.project, MarkerId(id)).unwrap().comment, "sync");
    // a clip marker from the Source monitor, at the source playhead
    s.state.source_item = Some(media);
    s.state.source_playhead = f(&s, 5);
    let id2 = s.execute("markers.add", json!({"target": "source"})).unwrap()["marker"].as_u64().unwrap();
    assert_eq!(crate::marker_tools::find(&s.project, MarkerId(id2)).unwrap().start, f(&s, 5));
    // off the clip is refused
    assert!(s.execute("markers.add", json!({"clip": ti.id.0, "time": (ti.end() + f(&s, 10)).0})).is_err());
    s.execute("markers.clearCurrent", json!({"marker": id})).unwrap();
    assert!(crate::marker_tools::find(&s.project, MarkerId(id)).is_none());
}

#[test]
fn markers_export_to_csv_and_html_and_the_csv_imports_back() {
    let mut s = demo();
    s.execute("markers.clearAll", json!({})).unwrap();
    s.execute("markers.add", json!({"frame": 24, "name": "Intro, part \"one\"", "comment": "open\nstrong", "color": "Rose"})).unwrap();
    let id = s.execute("markers.addRange", json!({"frame": 48, "durationFrames": 12, "name": "Ad"})).unwrap()["marker"].as_u64().unwrap();
    s.execute("markers.edit", json!({"marker": id, "kind": "chapter"})).unwrap();
    let dir = std::env::temp_dir().join(format!("fc-markers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("m.csv");
    let r = s.execute("markers.export", json!({"path": csv.to_str().unwrap()})).unwrap();
    assert_eq!((r["markers"].as_u64(), r["format"].as_str()), (Some(2), Some("csv")));
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.starts_with("Marker Name,Description,In,Out,Duration,Marker Type,Color\n"), "{text}");
    assert!(text.contains("\"Intro, part \"\"one\"\"\""), "quoted: {text}");
    let html = dir.join("m.html");
    s.execute("markers.export", json!({"path": html.to_str().unwrap()})).unwrap();
    let h = std::fs::read_to_string(&html).unwrap();
    assert!(h.contains("<table") && h.contains("<td>Ad</td>") && h.contains("<td>Chapter</td>"), "{h}");
    assert!(s.execute("markers.export", json!({"path": csv.to_str().unwrap(), "format": "pdf"})).is_err());
    // import back: the same markers again, one undo step
    let before: Vec<_> = s.active_sequence().unwrap().markers.clone();
    s.execute("markers.clearAll", json!({})).unwrap();
    let undo = s.history.undo.len();
    let r = s.execute("markers.import", json!({"path": csv.to_str().unwrap()})).unwrap();
    assert_eq!(r["markers"], 2);
    assert_eq!(s.history.undo.len(), undo + 1);
    let after = s.active_sequence().unwrap().markers.clone();
    let key = |m: &assembly_project::Marker| (m.start, m.duration, m.name.clone(), m.comment.clone(), m.kind, m.color);
    assert_eq!(after.iter().map(key).collect::<Vec<_>>(), before.iter().map(key).collect::<Vec<_>>());
    // bad files are refused without a change
    let bad = dir.join("bad.csv");
    std::fs::write(&bad, "Name\nx\n").unwrap();
    assert!(s.execute("markers.import", json!({"path": bad.to_str().unwrap()})).is_err());
    std::fs::write(&bad, "In\nnot a time\n").unwrap();
    assert!(s.execute("markers.import", json!({"path": bad.to_str().unwrap()})).is_err());
    assert_eq!(s.active_sequence().unwrap().markers.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn synchronize_by_clip_marker_uses_markers_added_with_m() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Sync"})).unwrap();
    let a = s.execute("file.newBarsAndTone", json!({"seconds": 20.0})).unwrap()["item"].as_u64().unwrap();
    let b = s.execute("file.newBarsAndTone", json!({"seconds": 20.0})).unwrap()["item"].as_u64().unwrap();
    let place = |s: &mut Session, item: u64, track: &str| -> u64 {
        let d = f(s, 240);
        let r = s
            .execute("timeline.place", json!({"item": item, "track": track, "audioTrack": track.replace('V', "A"), "time": 0, "sourceIn": 0, "duration": d.0}))
            .unwrap();
        r["clips"][0].as_u64().unwrap()
    };
    let (ca, cb) = (place(&mut s, a, "V1"), place(&mut s, b, "V2"));
    // a clap at frame 70 of camera A and frame 40 of camera B, marked with M on each clip
    s.execute("markers.add", json!({"clip": ca, "time": f(&s, 70).0})).unwrap();
    s.execute("markers.add", json!({"clip": cb, "time": f(&s, 40).0})).unwrap();
    s.execute("clip.synchronize", json!({"method": "marker", "clips": [ca, cb], "track": "V1"})).unwrap();
    let q = s.active_sequence().unwrap();
    let shown = |c: u64| {
        let ti = q.find_item(assembly_project::ClipId(c)).unwrap().1;
        crate::marker_tools::clip_markers(&s.project, ti).first().map(|(_, t)| *t)
    };
    assert!(shown(ca).is_some());
    assert_eq!(shown(ca), shown(cb), "the claps line up");
}

#[test]
fn an_unknown_marker_colour_is_an_error_naming_the_colours() {
    let mut s = demo();
    let e = s.execute("markers.add", json!({"seconds": 1.0, "color": "Red"})).unwrap_err().to_string();
    assert!(e.contains("Red") && e.contains("Rose") && e.contains("Green"), "{e}");
    let n = s.active_sequence().unwrap().markers.len();
    // names are matched in any case; no colour is Green
    let id = s.execute("markers.add", json!({"seconds": 1.0, "color": "rose"})).unwrap()["marker"].as_u64().unwrap();
    assert_eq!(seq_marker(&s, id).color, Label::Rose);
    let id = s.execute("markers.add", json!({"seconds": 2.0})).unwrap()["marker"].as_u64().unwrap();
    assert_eq!(seq_marker(&s, id).color, Label::Green);
    assert_eq!(s.active_sequence().unwrap().markers.len(), n + 2);
}
