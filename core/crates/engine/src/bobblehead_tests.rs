use std::sync::{Arc, Mutex};

use assembly_media::DemoScene;
use assembly_project::{ClipId, ParamValue};
use serde_json::json;

use super::*;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

fn shape(n: usize, runs: &[(usize, usize)]) -> Shape {
    Shape { n, ramp: RAMP, runs: runs.to_vec() }
}

#[test]
fn shape_keys_ramp_into_and_out_of_gaps_but_not_at_clip_ends() {
    // head from the first frame to 39, gap 40..59, head 60 to the last frame
    let s = shape(100, &[(0, 39), (60, 99)]);
    assert_eq!(s.keys(), vec![(0, 1.0), (33, 1.0), (40, 0.0), (60, 0.0), (66, 1.0), (99, 1.0)]);
    assert_eq!(s.gaps(), vec![(40, 59)]);
    assert_eq!(s.frames_with_head(), 80);
    // scale = 100 + shape * (size - 100): natural size in the gap, full size in the runs
    assert_eq!(scale_keys(&s, 200.0), vec![(0, 200.0), (33, 200.0), (40, 100.0), (60, 100.0), (66, 200.0), (99, 200.0)]);
    assert_eq!(scale_keys(&s, 100.0).iter().map(|k| k.1).collect::<Vec<_>>(), vec![100.0; 6], "100 = no bobblehead");
}

#[test]
fn short_runs_ramp_to_their_middle_and_gaps_cover_both_ends() {
    let s = shape(30, &[(10, 13)]);
    assert_eq!(s.keys(), vec![(10, 0.0), (11, 1.0), (12, 1.0), (14, 0.0)]);
    assert_eq!(s.gaps(), vec![(0, 9), (14, 29)]);
    let one = shape(30, &[(5, 5)]);
    assert_eq!(one.keys(), vec![(5, 0.0), (6, 0.0)], "a one-frame run never pops");
    assert_eq!(shape(10, &[]).keys(), vec![(0, 0.0)]);
}

#[test]
fn shape_round_trips_as_compact_json_and_rejects_damage() {
    let s = shape(899, &[(0, 614), (755, 790)]);
    let text = s.to_json();
    assert_eq!(text, r#"{"n":899,"ramp":6,"runs":[[0,614],[755,790]],"v":1}"#);
    assert_eq!(Shape::parse(&text), Some(s));
    assert_eq!(Shape::parse(r#"{"n":10,"runs":[[5,20]]}"#), None, "a run past the end");
    assert_eq!(Shape::parse(r#"{"n":10,"runs":[[7,3]]}"#), None, "a backwards run");
    assert_eq!(Shape::parse("not json"), None);
}

#[test]
fn neck_keys_every_second_frame_plus_run_edges() {
    assert_eq!(neck_frames(&shape(20, &[(3, 8), (11, 11)])), vec![3, 4, 6, 8, 11]);
}

/// A 12-frame clip on V1 and a finished job folder with head frames + track, as the helper leaves them.
fn fixture() -> (Session, ClipId, PendingBobblehead, Value) {
    let dir = tmp_dir("bobblehead");
    let movie = dir.join("clip.mov");
    make_movie(&movie, DemoScene::Aurora, 64, 36, 12);
    let (s, _, seq) = session_with(&[&movie]);
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    let job = dir.join("job");
    std::fs::create_dir_all(job.join("head")).unwrap();
    for k in 0..12 {
        let png = assembly_export::encode_png(vec![200u8; 64 * 36 * 4], 64, 36).unwrap();
        std::fs::write(job.join(format!("head/frame-{k:06}.png")), png).unwrap();
    }
    let track = json!({"frames": 12, "runs": [[0, 4], [8, 11]], "edges": "vision", "warnings": [],
        "neck": (0..12).map(|k| [10.0 + k as f64, 20.0]).collect::<Vec<_>>()});
    let pj = PendingBobblehead { job: 1, seq, clip, size: 160.0, dir: job, result: Arc::new(Mutex::new(None)) };
    (s, clip, pj, track)
}

fn head_scale(s: &Session, head: u64) -> Vec<(i64, f64)> {
    let (_, it) = s.active_sequence().unwrap().find_item(ClipId(head)).unwrap();
    let m = it.effects.iter().find(|e| e.effect == "motion").unwrap();
    m.params["scale"].keyframes.iter().map(|k| (k.time.0, k.value.as_f64().unwrap())).collect()
}

#[test]
fn make_builds_the_big_head_layer_in_one_undo_and_set_size_survives_reopen() {
    let (mut s, clip, pj, track) = fixture();
    let rate = s.sequence_rate();
    let undo_before = s.history.undo.len();
    let r = apply(&mut s, &pj, &track).unwrap();
    assert_eq!(s.history.undo.len(), undo_before + 1, "one Undo step");
    assert_eq!((r["framesWithHead"].as_u64(), r["framesTotal"].as_u64()), (Some(9), Some(12)));
    assert_eq!(r["gaps"], json!([[5, 7]]));
    let head = r["headClip"].as_u64().unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[1].name, TRACK_NAME, "right above the clip");
    let (_, it) = q.find_item(ClipId(head)).unwrap();
    let (_, src) = q.find_item(clip).unwrap();
    assert_eq!((it.start, it.duration), (src.start, src.duration), "same frames as the picture");
    let item = s.project.item(it.item).unwrap();
    assert_eq!(item.metadata[META_EFFECT], EFFECT);
    assert_eq!(item.metadata[META_SIZE], "160");
    assert_eq!(item.as_media().unwrap().interpret.frame_rate, Some(rate), "imported at the sequence rate");
    let m = it.effects.iter().find(|e| e.effect == "motion").unwrap();
    let anchor = &m.params["anchor"].keyframes;
    assert_eq!(anchor.len(), neck_frames(&shape(12, &[(0, 4), (8, 11)])).len());
    assert_eq!(anchor[1].value, ParamValue::Vec2(assembly_geom::Vec2::new(12.0, 20.0)));
    assert_eq!(m.params["position"].keyframes.len(), anchor.len());
    let t = |f: i64| rate.tick_of(f).0;
    assert_eq!(head_scale(&s, head), vec![(t(0), 160.0), (t(2), 160.0), (t(5), 100.0), (t(8), 100.0), (t(9), 160.0), (t(11), 160.0)]);

    // setSize: a live drag (same merge key) is one Undo step; the keys follow the stored shape
    let before = s.history.undo.len();
    for v in [170, 190, 250] {
        s.execute("bobblehead.setSize", json!({"size": v, "merge": "drag"})).unwrap();
    }
    assert_eq!(s.history.undo.len(), before + 1);
    assert_eq!(head_scale(&s, head)[0].1, 250.0);
    assert_eq!(s.execute("bobblehead.setSize", json!({"size": 900})).unwrap()["size"], json!(250.0), "clamped");
    assert!(s.execute("bobblehead.setSize", json!({})).is_err(), "size is required");
    s.execute("bobblehead.setSize", json!({"clip": head, "size": 120})).unwrap();
    let i = s.execute("bobblehead.inspect", json!({})).unwrap();
    assert_eq!((i["headClip"].as_u64(), i["size"].as_f64(), i["framesWithHead"].as_u64()), (Some(head), Some(120.0), Some(9)));
    assert!(s.execute("bobblehead.setSize", json!({"clip": clip.0, "size": 120})).is_err(), "only a bobblehead layer");

    // save, reopen, change the size again
    let path = pj.dir.join("project.assembly");
    s.execute("file.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
    let mut b = Session::default();
    b.execute("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    b.state.active_sequence = Some(ItemId(r["sequence"].as_u64().unwrap()));
    assert_eq!(b.execute("bobblehead.inspect", json!({})).unwrap()["size"], json!(120.0));
    b.execute("bobblehead.setSize", json!({"size": 200})).unwrap();
    assert_eq!(head_scale(&b, head)[0], (t(0), 200.0));

    // undo the whole make: no head layer, no track (the clamped setSize changed nothing: no step)
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.iter().filter(|t| t.name == TRACK_NAME).count(), 0);
}

#[test]
fn make_lands_as_the_next_version_of_the_edit_in_its_one_tab_and_undo_returns_to_the_source() {
    let (mut s, clip, pj, track) = fixture();
    let src = pj.seq;
    s.execute("metadata.set", json!({"item": src.0, "fields": {"appa.edit": "Goat", "appa.version": "1", "appa.versionName": "Original"}})).unwrap();
    s.edit("Rename", |p, _| {
        p.item_mut(src).unwrap().name = "Goat v1".into();
        Ok(())
    })
    .unwrap();
    // an older version of the same edit open in a second tab: it closes, one tab per edit
    let older = s.edit("Duplicate", |p, _| Ok(crate::commands::duplicate_item(p, src, "Goat v0").unwrap())).unwrap();
    s.execute("metadata.set", json!({"item": older.0, "fields": {"appa.edit": "Goat", "appa.version": "0"}})).unwrap();
    s.state.open_sequences = vec![src, older];
    s.state.active_sequence = Some(src);
    let src_tracks = s.project.sequence(src).unwrap().video_tracks.len();
    let undo = s.history.undo.len();
    let r = apply(&mut s, &pj, &track).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo step");
    let v2 = ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!((r["version"].as_u64(), r["parent"].as_u64(), r["replaces"].as_u64()), (Some(2), Some(1), Some(src.0)));
    assert_eq!(s.project.item(v2).unwrap().name, "Goat v2", "not \"Goat v1 v2\"");
    let meta = &s.project.item(v2).unwrap().metadata;
    for (k, v) in [
        ("appa.edit", "Goat"),
        ("appa.version", "2"),
        ("appa.versionParent", "1"),
        ("appa.stage", "effect"),
        ("appa.versionName", "Bobblehead"),
        ("appa.versionNote", "Big head 160%"),
    ] {
        assert_eq!(meta[k], v, "{k}");
    }
    assert_eq!((s.state.active_sequence, s.state.open_sequences.clone()), (Some(v2), vec![v2]), "the new version in the edit's one tab");
    assert_eq!(s.project.sequence(src).unwrap().video_tracks.len(), src_tracks, "v1 is untouched");
    assert!(s.project.sequence(v2).unwrap().find_item(clip).is_some(), "same clip ids in the copy");
    assert_eq!(s.execute("bobblehead.inspect", json!({})).unwrap()["headClip"], r["headClip"], "inspect reads the active version");

    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.item(v2).is_none(), "undo removes the new version");
    assert_eq!(s.state.active_sequence, Some(src), "and returns to the source");
    assert!(s.state.open_sequences.contains(&src));
    assert!(s.execute("bobblehead.inspect", json!({})).is_err(), "no bobblehead on v1");
}

#[test]
fn make_on_an_untagged_sequence_tags_it_v1_and_makes_v2() {
    let (mut s, _, pj, track) = fixture();
    let name = s.project.item(pj.seq).unwrap().name.clone();
    s.state.open_sequences = vec![pj.seq];
    let r = apply(&mut s, &pj, &track).unwrap();
    let v2 = ItemId(r["sequence"].as_u64().unwrap());
    let src = &s.project.item(pj.seq).unwrap().metadata;
    assert_eq!((src["appa.edit"].as_str(), src["appa.version"].as_str()), (name.as_str(), "1"));
    let meta = &s.project.item(v2).unwrap().metadata;
    assert_eq!((meta["appa.edit"].as_str(), meta["appa.version"].as_str(), meta["appa.versionParent"].as_str()), (name.as_str(), "2", "1"));
    assert_eq!(s.state.open_sequences, vec![v2]);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!s.project.item(pj.seq).unwrap().metadata.contains_key("appa.version"), "undo also takes the v1 tag back");
    assert_eq!((s.state.active_sequence, s.state.open_sequences.clone()), (Some(pj.seq), vec![pj.seq]));
}

#[test]
fn make_from_an_option_is_the_next_version_not_another_option() {
    // v2 A (picked) and v2 B made from v1 (ui-egui edit_versions.rs options): a bobblehead made on v2 A is version 4
    let (mut s, _, pj, track) = fixture();
    let src = pj.seq;
    s.execute(
        "metadata.set",
        json!({"item": src.0, "fields": {"appa.edit": "Goat", "appa.version": "2", "appa.versionParent": "1", "appa.option": "A", "appa.optionPicked": "1"}}),
    )
    .unwrap();
    let b = s.edit("Duplicate", |p, _| Ok(crate::commands::duplicate_item(p, src, "Goat v3").unwrap())).unwrap();
    s.execute("metadata.set", json!({"item": b.0, "fields": {"appa.edit": "Goat", "appa.version": "3", "appa.versionParent": "1", "appa.option": "B"}}))
        .unwrap();
    s.state.open_sequences = vec![src];
    let r = apply(&mut s, &pj, &track).unwrap();
    let meta = &s.project.item(ItemId(r["sequence"].as_u64().unwrap())).unwrap().metadata;
    assert_eq!((meta["appa.version"].as_str(), meta["appa.versionParent"].as_str()), ("4", "2"));
    assert!(!meta.contains_key("appa.option") && !meta.contains_key("appa.optionPicked"), "not another option");
}

#[test]
fn make_refuses_bad_input_before_starting_a_job() {
    let (mut s, clip, pj, track) = fixture();
    assert!(s.execute("bobblehead.make", json!({"clip": clip.0, "subject": "face:2,0.5"})).is_err());
    assert!(s.execute("bobblehead.make", json!({"clip": 999_999})).is_err());
    let r = apply(&mut s, &pj, &track).unwrap();
    let head = r["headClip"].as_u64().unwrap();
    let e = s.execute("bobblehead.make", json!({"clip": head})).unwrap_err().to_string();
    assert!(e.contains("already a bobblehead"), "{e}");
    assert!(s.jobs.is_empty(), "no job was started");
    let mut empty = track.clone();
    empty["runs"] = json!([]);
    assert!(apply(&mut s, &pj, &empty).is_err(), "no head found = nothing to add");
}

#[test]
fn a_cancelled_job_is_settled_by_the_next_command_even_without_ui_frames() {
    let (mut s, clip, mut pj, _) = fixture();
    let job = crate::Job { id: 7, label: "Bobblehead (x)".into(), progress: Default::default(), result: Default::default() };
    job.progress.cancel.store(true, Ordering::Relaxed);
    job.progress.finished.store(true, Ordering::Relaxed);
    s.jobs.push(job);
    pj.job = 7;
    s.bobblehead_jobs.push(pj);
    // no UI frame polled it; inspect / make settle it first and nothing was added
    assert!(s.execute("bobblehead.inspect", json!({})).is_err());
    assert!(s.bobblehead_jobs.is_empty());
    let e = s.execute("bobblehead.make", json!({"clip": clip.0})).unwrap_err().to_string();
    assert!(!e.contains("already being made"), "{e}");
}
