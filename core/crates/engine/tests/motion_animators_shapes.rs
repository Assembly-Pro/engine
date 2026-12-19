//! Text animators / selectors and shape items are product commands: allowed in the embedded
//! composition batch, validated, layer-type checked, and one undo per batch.
use assembly_engine::{Session, podcast_graphics};
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

fn graphic() -> (Session, ItemId, u64, u64) {
    let mut native = ec::Session::new();
    native.execute("comp.new", json!({"width":320,"height":180,"duration":4,"frameRate":30})).unwrap();
    let comp = native.state.active_comp.unwrap();
    let shape =
        native.execute("layer.newShape", json!({"kind":"rect","size":[120,80],"fill":"#FF0000","position":[160,90]})).unwrap()["layer"].as_u64().unwrap();
    let text = native.execute("layer.newText", json!({"text":"Hello","size":40})).unwrap()["layer"].as_u64().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let result = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*native.project,"comp":comp.0})).unwrap();
    (s, ItemId(result["item"].as_u64().unwrap()), shape, text)
}

fn run(s: &mut Session, item: ItemId, commands: Value) -> assembly_engine::Result<Value> {
    let snapshot = podcast_graphics::motion_properties(s, item, Tick::ZERO).unwrap();
    s.execute("podcast.graphic.command", json!({"item":item.0,"comp":snapshot["comp"],"commands":commands}))
}

fn match_paths(s: &Session, item: ItemId, layer: u64) -> Vec<String> {
    let snapshot = podcast_graphics::motion_properties(s, item, Tick::ZERO).unwrap();
    let layer = snapshot["layers"].as_array().unwrap().iter().find(|l| l["id"] == layer).unwrap().clone();
    layer["properties"].as_array().unwrap().iter().filter_map(|p| p["matchPath"].as_str().map(str::to_owned)).collect()
}

#[test]
fn text_animator_and_selector_are_one_undo_each() {
    let (mut s, item, _, text) = graphic();
    let history = s.history.undo.len();
    run(&mut s, item, json!([{"id":"layer.addTextAnimator","params":{"layer":text,"property":"position"}}])).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let paths = match_paths(&s, item, text);
    assert!(paths.iter().any(|p| p == "text/animators/animator/properties/position"), "{paths:?}");
    assert!(paths.iter().any(|p| p.starts_with("text/animators/animator/selectors/rangeSelector/")), "{paths:?}");
    // The snapshot names each group's native match id (the UI picks menus from it).
    let snapshot = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = snapshot["layers"].as_array().unwrap().iter().find(|l| l["id"] == text).unwrap().clone();
    let position = layer["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "text/animators/animator/properties/position").unwrap().clone();
    let ids: Vec<&str> = position["groups"].as_array().unwrap().iter().map(|g| g["matchId"].as_str().unwrap()).collect();
    assert_eq!(ids, ["text", "animators", "animator", "properties"]);
    let animator = position["groups"][2]["id"].as_u64().unwrap();
    run(&mut s, item, json!([{"id":"layer.addTextSelector","params":{"layer":text,"animator":animator,"kind":"wiggly"}}])).unwrap();
    run(&mut s, item, json!([{"id":"layer.addTextAnimatorProperty","params":{"layer":text,"animator":animator,"property":"fillHue"}}])).unwrap();
    assert_eq!(s.history.undo.len(), history + 3);
    let paths = match_paths(&s, item, text);
    assert!(paths.iter().any(|p| p.starts_with("text/animators/animator/selectors/wigglySelector/")), "{paths:?}");
    assert!(paths.iter().any(|p| p == "text/animators/animator/properties/fillHue"), "{paths:?}");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    let paths = match_paths(&s, item, text);
    assert!(!paths.iter().any(|p| p.contains("wigglySelector") || p.ends_with("fillHue")), "{paths:?}");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!match_paths(&s, item, text).iter().any(|p| p.starts_with("text/animators/animator")));
}

#[test]
fn animator_commands_are_validated() {
    let (mut s, item, shape, text) = graphic();
    let before = s.project.clone();
    for (commands, message) in [
        (json!([{"id":"layer.addTextAnimator","params":{"layer":text,"property":"bogus"}}]), "Unknown text animator property"),
        (json!([{"id":"layer.addTextAnimator","params":{"layer":text,"properties":[]}}]), "1–32"),
        (json!([{"id":"layer.addTextAnimator","params":{"layer":text,"property":"-"}}]), "Unknown text animator property"),
        (json!([{"id":"layer.addTextAnimatorProperty","params":{"layer":text,"property":"perChar3d"}}]), "Unknown text animator property"),
        (json!([{"id":"layer.addTextAnimator","params":{"layer":text,"property":"opacity","name":""}}]), "name"),
        (json!([{"id":"layer.addTextSelector","params":{"layer":text,"kind":"other"}}]), "range, wiggly or expression"),
        (json!([{"id":"layer.addTextAnimator","params":{"layer":shape,"property":"opacity"}}]), "no effect on this composition layer"),
        (json!([{"id":"layer.addShapeItem","params":{"layer":text,"kind":"trim"}}]), "no effect on this composition layer"),
    ] {
        let error = run(&mut s, item, commands.clone()).unwrap_err().to_string();
        assert!(error.contains(message), "{commands}: {error}");
        assert_eq!(s.project, before, "{commands} changed the project");
    }
    // Enable Per-character 3D through the same batch.
    run(&mut s, item, json!([{"id":"layer.enablePerChar3D","params":{"layer":text,"enabled":true}}])).unwrap();
    let snapshot = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = snapshot["layers"].as_array().unwrap().iter().find(|l| l["id"] == text).unwrap().clone();
    assert_eq!(layer["layerState"]["switches"]["threeD"], true);
}

#[test]
fn shape_items_land_inside_the_chosen_group() {
    let (mut s, item, shape, _) = graphic();
    let history = s.history.undo.len();
    let snapshot = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = snapshot["layers"].as_array().unwrap().iter().find(|l| l["id"] == shape).unwrap().clone();
    let group = layer["properties"].as_array().unwrap().iter().flat_map(|p| p["groups"].as_array().unwrap().clone()).find(|g| g["matchId"] == "group").unwrap();
    for kind in ["trim", "repeater"] {
        run(&mut s, item, json!([{"id":"layer.addShapeItem","params":{"layer":shape,"kind":kind,"group":group["id"]}}])).unwrap();
    }
    assert_eq!(s.history.undo.len(), history + 2);
    let paths = match_paths(&s, item, shape);
    assert!(paths.iter().any(|p| p == "contents/group/contents/trim/end"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "contents/group/contents/repeater/copies"), "{paths:?}");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!match_paths(&s, item, shape).iter().any(|p| p.contains("repeater")));
}
