//! Layer ▸ Time on embedded motion graphics: Time Stretch, Time-Reverse Layer, Enable Time
//! Remapping, Freeze Frame and Freeze On Last Frame run through `podcast.graphic.command`
//! (the reference motion graphics app semantics are verified in assembly-motion-engine `tests_ae_timing` against the reference motion graphics app).
use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

/// Root comp (4 s, 60 fps) holding a precomp whose white solid fades in over 4 s; the alpha of a
/// pixel tells which inner time is shown.
fn graphic() -> (Session, ItemId, u64, u64) {
    let mut e = ec::Session::new();
    e.execute("comp.new", json!({"name":"Inner","width":320,"height":180,"frameRate":60,"duration":4})).unwrap();
    let sl = e.execute("layer.newSolid", json!({"color":"#ffffff","width":320,"height":180})).unwrap()["layer"].as_u64().unwrap();
    for (t, v) in [(0.0, 0.0), (4.0, 100.0)] {
        e.execute("prop.addKey", json!({"layer":sl,"path":"transform/opacity","time":t,"value":v})).unwrap();
    }
    let root = e.execute("comp.new", json!({"name":"Root","width":320,"height":180,"frameRate":60,"duration":4})).unwrap()["comp"].as_u64().unwrap();
    let pre = e.execute("layer.addItem", json!({"item":"Inner","time":0.0})).unwrap()["layer"].as_u64().unwrap();
    let solid = e.execute("layer.newSolid", json!({"color":"#ff0000","width":10,"height":10})).unwrap()["layer"].as_u64().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":60})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root,"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()), pre, solid)
}
fn op(s: &mut Session, item: ItemId, id: &str, p: Value, at: f64) -> Result<Value, String> {
    let ticks = ec::time::Tick::from_seconds_f64(at).0;
    s.execute("podcast.graphic.command", json!({"item":item.0,"timeTicks":ticks,"commands":[{"id":id,"params":p}]})).map_err(|e| e.to_string())
}
/// Alpha of a pixel away from the red solid at sequence time `t`.
fn alpha(s: &Session, item: ItemId, t: f64) -> u8 {
    s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap().to_rgba8()[3]
}

#[test]
fn embedded_graphics_retime_precomp_layers() {
    let (mut s, item, pre, solid) = graphic();
    let (a1, a2) = (alpha(&s, item, 1.0), alpha(&s, item, 2.0));
    assert!(a2 > a1 + 40, "the inner fade plays: {a1} -> {a2}");
    let listed = s.execute("podcast.graphic.commands", json!({})).unwrap();
    for id in ["layer.timeStretch", "layer.timeReverse", "layer.enableTimeRemap", "layer.freezeFrame", "layer.freezeOnLastFrame"] {
        assert!(listed.as_array().unwrap().iter().any(|c| c["id"] == id), "{id} listed");
    }
    // Time Stretch 50 %: comp 1 s shows inner 2 s.
    op(&mut s, item, "layer.timeStretch", json!({"layers":[pre],"percent":50}), 0.0).unwrap();
    assert!(alpha(&s, item, 1.0).abs_diff(a2) <= 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(alpha(&s, item, 1.0).abs_diff(a1) <= 1, "one undo step restores the timing");
    // Time-Reverse Layer: 4 s layer, comp 2 s mirrors to inner 2 s, comp 3 s shows inner 1 s.
    op(&mut s, item, "layer.timeReverse", json!({"layers":[pre]}), 0.0).unwrap();
    assert!(alpha(&s, item, 3.0).abs_diff(a1) <= 1);
    s.execute("edit.undo", json!({})).unwrap();
    // Freeze Frame at 1 s holds inner 1 s everywhere.
    op(&mut s, item, "layer.freezeFrame", json!({"layers":[pre]}), 1.0).unwrap();
    assert!(alpha(&s, item, 2.0).abs_diff(a1) <= 1 && alpha(&s, item, 3.5).abs_diff(a1) <= 1);
    s.execute("edit.undo", json!({})).unwrap();
    // Enable Time Remapping keeps the picture; toggling again removes it.
    op(&mut s, item, "layer.enableTimeRemap", json!({"layers":[pre]}), 0.0).unwrap();
    assert!(alpha(&s, item, 2.0).abs_diff(a2) <= 1);
    op(&mut s, item, "layer.freezeOnLastFrame", json!({"layers":[pre]}), 0.0).unwrap();
    // Solids have no source time to remap.
    assert!(op(&mut s, item, "layer.enableTimeRemap", json!({"layers":[solid]}), 0.0).is_err());
}

#[test]
fn embedded_graphics_author_comp_and_layer_markers() {
    let (mut s, item, pre, _) = graphic();
    op(&mut s, item, "markers.set", json!({"layer":pre,"new":true,"time":1.0,"duration":0.5,"comment":"beat"}), 0.0).unwrap();
    op(&mut s, item, "markers.set", json!({"new":true,"time":2.0,"comment":"drop"}), 0.0).unwrap();
    let snap = assembly_engine::podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    assert_eq!(snap["markers"].as_array().unwrap().len(), 1, "{}", snap["markers"]);
    let layer = snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == pre).unwrap();
    assert_eq!(layer["markers"][0]["comment"], "beat");
    op(&mut s, item, "markers.delete", json!({"layer":pre,"index":0}), 0.0).unwrap();
    let snap = assembly_engine::podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == pre).unwrap();
    assert!(layer["markers"].as_array().unwrap().is_empty());
}
