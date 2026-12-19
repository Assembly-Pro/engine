//! Track Motion on embedded motion graphics through `podcast.graphic.command`: a point tracker on
//! a precomp layer, analysed synchronously and applied to a follower layer, checked against the
//! known keyframed motion (tracker accuracy itself is covered in assembly-motion-track /
//! assembly-motion-engine `tests_track`).
use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

/// Root comp (2 s, 30 fps) holding a precomp in which a white 24 px square on black moves
/// linearly from (60, 60) to (260, 120); a 6 px red solid above it is the Motion Target.
fn graphic() -> (Session, ItemId, u64, u64) {
    let mut e = ec::Session::new();
    e.execute("comp.new", json!({"name":"Plate","width":320,"height":180,"frameRate":30,"duration":2})).unwrap();
    e.execute("layer.newSolid", json!({"color":"#000000","width":320,"height":180})).unwrap();
    let sq = e.execute("layer.newSolid", json!({"color":"#ffffff","width":24,"height":24})).unwrap()["layer"].as_u64().unwrap();
    for (t, v) in [(0.0, [60.0, 60.0]), (2.0, [260.0, 120.0])] {
        e.execute("prop.addKey", json!({"layer":sq,"path":"transform/position","time":t,"value":v})).unwrap();
    }
    let root = e.execute("comp.new", json!({"name":"Root","width":320,"height":180,"frameRate":30,"duration":2})).unwrap()["comp"].as_u64().unwrap();
    let plate = e.execute("layer.addItem", json!({"item":"Plate","time":0.0})).unwrap()["layer"].as_u64().unwrap();
    let dot = e.execute("layer.newSolid", json!({"color":"#ff0000","width":6,"height":6})).unwrap()["layer"].as_u64().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root,"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()), plate, dot)
}
fn batch(s: &mut Session, item: ItemId, ops: Value) -> Result<Value, String> {
    s.execute("podcast.graphic.command", json!({"item":item.0,"timeTicks":0,"commands":ops})).map_err(|e| e.to_string())
}
/// Centroid of the red pixels at sequence time `t`.
fn red_at(s: &Session, item: ItemId, t: f64) -> [f64; 2] {
    let img = s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap().to_rgba8();
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
    assert_eq!(img.len(), 320 * 180 * 4);
    for (i, p) in img.chunks_exact(4).enumerate() {
        if p[0] > 200 && p[1] < 60 && p[2] < 60 {
            sx += (i % 320) as f64 + 0.5;
            sy += (i / 320) as f64 + 0.5;
            n += 1.0;
        }
    }
    assert!(n > 0.0, "no red pixels at {t}s");
    [sx / n, sy / n]
}

#[test]
fn embedded_point_track_drives_the_target_layer() {
    let (mut s, item, plate, dot) = graphic();
    let listed = s.execute("podcast.graphic.commands", json!({})).unwrap();
    for id in ["track.new", "track.setPoint", "track.analyze", "track.apply"] {
        assert!(listed.as_array().unwrap().iter().any(|c| c["id"] == id), "{id} listed");
    }
    batch(
        &mut s,
        item,
        json!([
            {"id":"layer.select","params":{"layers":[plate]}},
            {"id":"track.new","params":{"layer":plate,"kind":"transform","target":dot}},
            {"id":"track.setPoint","params":{"layer":plate,"point":1,"center":[60,60],"featureSize":[40,40],"searchSize":[90,90],"time":0}},
            {"id":"track.analyze","params":{"layer":plate,"direction":"forward","wait":true}},
            {"id":"track.apply","params":{"layer":plate,"dimensions":"xy"}},
        ]),
    )
    .unwrap();
    for t in [0.0, 1.0, 1.9] {
        let want = [60.0 + 100.0 * t, 60.0 + 30.0 * t];
        let got = red_at(&s, item, t);
        assert!((got[0] - want[0]).abs() < 1.0 && (got[1] - want[1]).abs() < 1.0, "{t}s: target at {got:?}, square at {want:?}");
    }
    s.execute("edit.undo", json!({})).unwrap();
    // The follower was centred before tracking; at 0 s the track had moved it to (60, 60).
    let back = red_at(&s, item, 0.0);
    assert!((back[0] - 160.0).abs() < 1.0 && (back[1] - 90.0).abs() < 1.0, "one undo removes the whole tracking batch: {back:?}");
}

#[test]
fn embedded_tracking_guards() {
    let (mut s, item, plate, dot) = graphic();
    let new = json!({"id":"track.new","params":{"layer":plate,"target":dot}});
    let sel = json!({"id":"layer.select","params":{"layers":[plate]}});
    // Background analysis would outlive the embedded session.
    let e = batch(&mut s, item, json!([sel, new, {"id":"track.analyze","params":{"layer":plate}}])).unwrap_err();
    assert!(e.contains("wait: true"), "{e}");
    // The tracked layer is explicit.
    let e = batch(&mut s, item, json!([sel, new, {"id":"track.analyze","params":{"wait":true}}])).unwrap_err();
    assert!(e.contains("explicit tracked layer"), "{e}");
    // A locked target is never written.
    batch(&mut s, item, json!([{"id":"layer.setSwitch","params":{"layer":dot,"switch":"lock","value":true}}])).unwrap();
    let e = batch(&mut s, item, json!([sel, new])).unwrap_err();
    assert!(e.contains("unlocked"), "{e}");
    // Status/dialog commands stay outside the embedded surface.
    let e = batch(&mut s, item, json!([{"id":"track.optionsDialog","params":{}}])).unwrap_err();
    assert!(e.contains("not an embedded composition command"), "{e}");
}

#[test]
fn embedded_stabilize_holds_the_feature_still() {
    let (mut s, item, plate, _) = graphic();
    batch(
        &mut s,
        item,
        json!([
            {"id":"layer.select","params":{"layers":[plate]}},
            {"id":"track.new","params":{"layer":plate,"kind":"stabilize"}},
            {"id":"track.setPoint","params":{"layer":plate,"point":1,"center":[60,60],"featureSize":[40,40],"searchSize":[90,90],"time":0}},
            {"id":"track.analyze","params":{"layer":plate,"direction":"forward","wait":true}},
            {"id":"track.apply","params":{"layer":plate}},
        ]),
    )
    .unwrap();
    // Stabilize moves the plate so the square stays where it was on the first frame.
    let img = |t: f64| s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap().to_rgba8();
    for t in [0.5, 1.0, 1.9] {
        let f = img(t);
        let white = |x: usize, y: usize| f.get((y * 320 + x) * 4).is_some_and(|v| *v > 200);
        assert!(white(60, 60) && white(50, 50) && white(70, 70) && !white(80, 60), "{t}s: square not held at (60, 60)");
    }
}
