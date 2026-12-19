use assembly_project::{ItemId, Sequence, SequenceSettings, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::Session;

fn t(s: f64) -> Tick {
    Tick::from_seconds_f64(s)
}

fn seq(s: &mut Session, name: &str, number: u32, parent: Option<u32>, option: &str) -> ItemId {
    let id = std::sync::Arc::make_mut(&mut s.project).new_sequence(name, SequenceSettings::default(), 1, 1, None);
    let mut fields = json!({"appa.edit": "Soup", "appa.version": number.to_string(), "appa.stage": "Graphics", "appa.versionName": format!("Name {number}"), "appa.option": option});
    if let Some(p) = parent {
        fields["appa.versionParent"] = json!(p.to_string());
    }
    s.execute("metadata.set", json!({"item": id.0, "fields": fields})).unwrap();
    id
}

/// A clip on `track` (0 = V1) at `start` for `dur` seconds of footage item `media` from `src`.
fn clip(s: &mut Session, seq: ItemId, track: usize, name: &str, media: u64, start: f64, src: f64, dur: f64) {
    let mut c: TrackItem = serde_json::from_value(json!({
        "id": 0, "item": media, "name": name, "label": "Iris", "start": 0, "duration": 0, "source_in": 0,
        "speed": 1.0, "reverse": false, "maintain_pitch": true, "enabled": true, "effects": [], "markers": []
    }))
    .unwrap();
    let p = std::sync::Arc::make_mut(&mut s.project);
    c.id = assembly_project::ClipId(p.alloc_id());
    (c.start, c.source_in, c.duration) = (t(start), t(src), t(dur));
    let q = p.sequence_mut(seq).unwrap();
    while q.video_tracks.len() <= track {
        let mut tr = q.video_tracks[0].clone();
        tr.items.clear();
        q.video_tracks.push(tr);
    }
    q.video_tracks[track].items.push(c);
}

fn names(q: &Sequence, tracks: std::ops::RangeFrom<usize>) -> Vec<String> {
    q.video_tracks.get(tracks).unwrap_or_default().iter().flat_map(|t| t.items.iter().map(|c| c.name.clone())).collect()
}

fn meta(s: &Session, id: ItemId, k: &str) -> String {
    s.project.item(id).unwrap().metadata.get(k).cloned().unwrap_or_default()
}

/// v10 A: a 10 s cut of two shots. v10 C: a longer cut with three graphics, one past A's end.
fn demo() -> (Session, ItemId, ItemId) {
    let mut s = Session::default();
    let root = seq(&mut s, "v9", 9, None, "");
    clip(&mut s, root, 0, "IMG_1", 7, 0.0, 0.0, 4.0);
    let a = seq(&mut s, "v10 A", 10, Some(9), "A");
    clip(&mut s, a, 0, "IMG_1", 7, 0.0, 0.0, 4.0);
    clip(&mut s, a, 0, "IMG_2", 8, 4.0, 10.0, 6.0);
    clip(&mut s, a, 1, "old title", 20, 0.0, 0.0, 2.0);
    let c = seq(&mut s, "v10 C", 11, Some(9), "C");
    clip(&mut s, c, 0, "IMG_1", 7, 0.0, 0.0, 4.0);
    clip(&mut s, c, 0, "IMG_3", 9, 4.0, 0.0, 12.0);
    clip(&mut s, c, 1, "new title", 21, 0.0, 0.0, 2.0);
    clip(&mut s, c, 1, "step label", 22, 5.0, 0.0, 2.0);
    clip(&mut s, c, 2, "end card", 23, 12.0, 0.0, 3.0);
    (s, a, c)
}

#[test]
fn a_mix_has_one_cut_and_the_other_graphics_as_the_next_version() {
    let (mut s, a, c) = demo();
    let undo = s.history.undo.len();
    let r = s.execute("version.mix", json!({"cut": a.0, "graphics": c.0, "cutLabel": "v10 A", "graphicsLabel": "v10 C"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let m = ItemId(r["sequence"].as_u64().unwrap());
    let q = s.project.sequence(m).unwrap();
    let v1: Vec<_> = q.video_tracks[0].items.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(v1, ["IMG_1", "IMG_2"], "v10 A's shots");
    assert_eq!(names(q, 1..), ["new title", "step label", "end card"], "v10 C's graphics, not A's");
    let starts: Vec<Tick> = q.video_tracks.iter().skip(1).flat_map(|t| t.items.iter().map(|c| c.start)).collect();
    assert_eq!(starts, [t(0.0), t(5.0), t(12.0)], "graphics keep their times");
    // fresh ids: no clip in the mix shares an id with another clip in it, or with v10 C's graphics
    let ids: Vec<_> = q.all_tracks().flat_map(|t| t.items.iter().map(|c| c.id)).collect();
    let src = s.project.sequence(c).unwrap();
    assert!(ids.iter().enumerate().all(|(i, x)| !ids[i + 1..].contains(x)));
    assert!(src.video_tracks.iter().skip(1).flat_map(|t| &t.items).all(|g| !ids.contains(&g.id)));
    // tagged as the next version of the same edit, made from v10 A
    assert_eq!((r["version"].as_u64(), r["parent"].as_u64()), (Some(12), Some(10)));
    let fields = ["appa.edit", "appa.version", "appa.versionParent", "appa.option", "appa.mixCut", "appa.mixGraphics"].map(|k| meta(&s, m, k));
    assert_eq!(fields, ["Soup", "12", "10", "", "10", "11"].map(String::from));
    assert_eq!(meta(&s, m, "appa.versionName"), "v10 A cut + v10 C graphics");
    assert_eq!(meta(&s, m, "appa.versionGoal"), "Use the cut from v10 A with the graphics from v10 C");
    assert_eq!(s.project.item(m).unwrap().name, "Soup \u{2014} v10 A cut + v10 C graphics");
    let note = meta(&s, m, "appa.versionNote");
    assert!(note.starts_with("Mix: the cut from v10 A, the graphics from v10 C (3 graphics, same times)."), "{note}");
    // the end card starts after A's 10 s cut: flagged, kept
    assert!(note.contains("1 run past the end of the cut (0:10): end card (0:12)"), "{note}");
    assert_eq!(r["pastEnd"], json!(["end card (0:12)"]));
    // the step label sat over IMG_3 in v10 C and sits over IMG_2 here
    assert_eq!(r["overDifferentShot"], json!(["step label (0:05)"]));
    // the two sources are unchanged
    assert_eq!(names(s.project.sequence(a).unwrap(), 1..), ["old title"]);
    assert_eq!(names(src, 1..), ["new title", "step label", "end card"]);
    // Undo removes the mix
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.item(m).is_none());
}

#[test]
fn labels_default_to_the_number_and_letter() {
    let (mut s, a, c) = demo();
    let r = s.execute("version.mix", json!({"cut": c.0, "graphics": a.0})).unwrap();
    assert_eq!(r["name"], "v11 C cut + v10 A graphics");
    assert_eq!(r["parent"], 11);
    assert_eq!(r["pastEnd"], json!([]));
}

#[test]
fn empty_tracks_never_crash() {
    let mut s = Session::default();
    let a = seq(&mut s, "empty cut", 1, None, "");
    let b = seq(&mut s, "no graphics", 2, Some(1), "");
    // A has an empty V1, B has no tracks above V1
    let r = s.execute("version.mix", json!({"cut": a.0, "graphics": b.0})).unwrap();
    assert_eq!(r["graphics"], 0);
    assert!(r["note"].as_str().unwrap().contains("v2 has no graphics"));
    // graphics over an empty cut are all past its end, and still there
    clip(&mut s, b, 2, "badge", 5, 1.0, 0.0, 1.0);
    let r = s.execute("version.mix", json!({"cut": a.0, "graphics": b.0})).unwrap();
    assert_eq!(r["pastEnd"], json!(["badge (0:01)"]));
    let q = s.project.sequence(ItemId(r["sequence"].as_u64().unwrap())).unwrap();
    assert_eq!(names(q, 1..), ["badge"]);
    // no video tracks at all
    std::sync::Arc::make_mut(&mut s.project).sequence_mut(a).unwrap().video_tracks.clear();
    std::sync::Arc::make_mut(&mut s.project).sequence_mut(b).unwrap().video_tracks.clear();
    let r = s.execute("version.mix", json!({"cut": a.0, "graphics": b.0})).unwrap();
    assert_eq!(r["graphics"], 0);
}

#[test]
fn hostile_parameters_are_errors() {
    let (mut s, a, c) = demo();
    let other = std::sync::Arc::make_mut(&mut s.project).new_sequence("loose", SequenceSettings::default(), 1, 1, None);
    let elsewhere = seq(&mut s, "other edit", 1, None, "");
    s.execute("metadata.set", json!({"item": elsewhere.0, "field": "appa.edit", "value": "Tacos"})).unwrap();
    let bad: [Value; 8] = [
        json!({}),
        json!({"cut": a.0}),
        json!({"cut": a.0, "graphics": a.0}),
        json!({"cut": a.0, "graphics": 999_999}),
        json!({"cut": "x", "graphics": c.0}),
        json!({"cut": a.0, "graphics": other.0}),
        json!({"cut": a.0, "graphics": elsewhere.0}),
        json!({"cut": a.0, "graphics": -1}),
    ];
    let before = s.project.items.len();
    for p in bad {
        assert!(s.execute("version.mix", p.clone()).is_err(), "{p}");
    }
    assert_eq!(s.project.items.len(), before, "nothing was made");
    let long = "x".repeat(10_000);
    let r = s.execute("version.mix", json!({"cut": a.0, "graphics": c.0, "cutLabel": long, "graphicsLabel": "  "})).unwrap();
    assert!(r["name"].as_str().unwrap().len() < 100, "labels are capped; a blank one falls back");
}
