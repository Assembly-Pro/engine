//! Layer and composition operations on embedded motion graphics: Replace Source, Solid
//! Settings, Sequence Layers, Lift / Extract Work Area and Trim Comp to Work Area through
//! `podcast.graphic.command` (the reference motion graphics app semantics are verified in assembly-motion-engine
//! `tests_ae_complyr` against the reference motion graphics app 22.6).
use assembly_engine::Session;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

/// Root (40x30, 3 s) with red and blue solids and a precomp "Inner" (40x30, 3 s).
fn graphic() -> (Session, ItemId, u64, u64, u64, u64) {
    let mut e = ec::Session::new();
    let inner = e.execute("comp.new", json!({"name":"Inner","width":40,"height":30,"frameRate":30,"duration":3})).unwrap()["comp"].as_u64().unwrap();
    e.execute("layer.newSolid", json!({"name":"White","color":"#ffffff","width":10,"height":10})).unwrap();
    let root = e.execute("comp.new", json!({"name":"Root","width":40,"height":30,"frameRate":30,"duration":3})).unwrap()["comp"].as_u64().unwrap();
    let pre = e.execute("layer.addItem", json!({"item":"Inner","time":0.0})).unwrap()["layer"].as_u64().unwrap();
    let blue = e.execute("layer.newSolid", json!({"name":"Blue","color":"#0000ff","width":20,"height":6})).unwrap()["layer"].as_u64().unwrap();
    let red = e.execute("layer.newSolid", json!({"name":"Red","color":"#ff0000","width":10,"height":10})).unwrap()["layer"].as_u64().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":40,"height":30,"fps":30})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root,"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()), inner, pre, blue, red)
}
fn run(s: &mut Session, item: ItemId, extra: Value, ops: Value) -> Result<Value, String> {
    let mut p = json!({"item":item.0,"commands":ops});
    if let (Some(p), Some(x)) = (p.as_object_mut(), extra.as_object()) {
        p.extend(x.clone());
    }
    s.execute("podcast.graphic.command", p).map_err(|e| e.to_string())
}
fn layers(s: &Session, item: ItemId) -> Vec<Value> {
    assembly_engine::podcast_graphics::motion_properties(s, item, Tick::ZERO).unwrap()["layers"].as_array().unwrap().clone()
}
fn layer(s: &Session, item: ItemId, id: u64) -> Value {
    layers(s, item).into_iter().find(|l| l["id"] == id).unwrap()
}

#[test]
fn embedded_graphics_replace_source_and_solid_settings() {
    let (mut s, item, _, _, blue, red) = graphic();
    let listed = s.execute("podcast.graphic.commands", json!({})).unwrap();
    for id in ["layer.replaceSource", "layer.settings", "layer.sequence", "edit.liftWorkArea", "edit.extractWorkArea", "comp.trimToWorkArea"] {
        assert!(listed.as_array().unwrap().iter().any(|c| c["id"] == id), "{id} listed");
    }
    // Replace Red's source with Blue's solid: the never-renamed layer takes the source name.
    run(&mut s, item, json!({}), json!([{"id":"layer.replaceSource","params":{"layers":[red],"item":"Blue"}}])).unwrap();
    assert_eq!(layer(&s, item, red)["name"], "Blue");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(layer(&s, item, red)["name"], "Red", "one undo step");
    // Solid Settings: resize; a locked layer refuses.
    run(&mut s, item, json!({}), json!([{"id":"layer.settings","params":{"layer":blue,"width":40,"height":12}}])).unwrap();
    run(&mut s, item, json!({}), json!([{"id":"layer.setSwitch","params":{"layers":[blue],"switch":"lock","value":true}}])).unwrap();
    assert!(run(&mut s, item, json!({}), json!([{"id":"layer.settings","params":{"layer":blue,"width":8}}])).is_err());
}

#[test]
fn embedded_graphics_sequence_lift_extract_and_trim() {
    let (mut s, item, inner, pre, blue, red) = graphic();
    let tick = |t: f64| ec::time::Tick::from_seconds_f64(t).0;
    // Sequence Layers: Red then Blue, end to end (Blue starts where Red ends).
    run(&mut s, item, json!({}), json!([{"id":"layer.timing","params":{"layers":[red],"out":1.0}},{"id":"layer.sequence","params":{"layers":[red,blue]}}]))
        .unwrap();
    assert_eq!(layer(&s, item, blue)["in"].as_i64(), Some(tick(1.0)), "{}", layer(&s, item, blue));
    s.execute("edit.undo", json!({})).unwrap();
    // Lift Work Area 1..2 s on the precomp layer leaves two pieces with a gap.
    let before = layers(&s, item).len();
    run(&mut s, item, json!({}), json!([{"id":"comp.workArea","params":{"start":1.0,"end":2.0}},{"id":"edit.liftWorkArea","params":{"layers":[pre]}}]))
        .unwrap();
    assert_eq!(layers(&s, item).len(), before + 1);
    s.execute("edit.undo", json!({})).unwrap();
    run(&mut s, item, json!({}), json!([{"id":"comp.workArea","params":{"start":1.0,"end":2.0}},{"id":"edit.extractWorkArea","params":{"layers":[pre]}}]))
        .unwrap();
    assert_eq!(layers(&s, item).len(), before + 1);
    s.execute("edit.undo", json!({})).unwrap();
    // Trim Comp to Work Area: refused on the root, allowed inside the precomp.
    assert!(run(&mut s, item, json!({}), json!([{"id":"comp.workArea","params":{"start":1.0,"end":2.0}},{"id":"comp.trimToWorkArea","params":{}}])).is_err());
    run(
        &mut s,
        item,
        json!({"comp":inner,"compPath":[pre]}),
        json!([{"id":"comp.workArea","params":{"start":1.0,"end":2.0}},{"id":"comp.trimToWorkArea","params":{}}]),
    )
    .unwrap();
}
