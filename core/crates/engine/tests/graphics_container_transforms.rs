//! A container transforms the composed result without rewriting its children's animation.
use assembly_engine::{Session, podcast_graphics};
use assembly_motion_engine as ec;
use assembly_project::{ClipId, ItemId};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::sync::Arc;

fn fixture() -> (Session, ItemId, ClipId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":1,"audio":1})).unwrap();
    let v = s
        .execute(
            "podcast.graphic.importScene",
            json!({"scene":{
            "version":1,"width":320,"height":180,"fps":30,"duration":4,
            "source":{"overlay":{"id":"container-test"}},"layers":[
                {"key":"red","name":"Red","kind":"rect","rect":[32,24],"position":[80,90],"fill":[1,0,0,1]},
                {"key":"green","name":"Green","kind":"rect","rect":[32,24],"position":[220,90],"fill":[0,1,0,1]}
            ]}}),
        )
        .unwrap();
    let item = ItemId(v["item"].as_u64().unwrap());
    let clip = ClipId(v["clip"].as_u64().unwrap());
    let layer = podcast_graphics::describe(&s, item).unwrap()["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Red").unwrap()["id"].clone();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.addKey","params":{"layer":layer,"path":"transform/position","time":0,"value":[80,90,0]}},
            {"id":"prop.addKey","params":{"layer":layer,"path":"transform/position","time":1,"value":[100,90,0]}}
        ]}),
    )
    .unwrap();
    s.set_playhead(Tick::from_seconds_f64(1.0));
    (s, item, clip)
}
fn pixels(s: &Session) -> Vec<u8> {
    s.render_program(1.0).unwrap().to_rgba8()
}
fn center(pixels: &[u8], channel: usize) -> (f64, f64) {
    let points: Vec<_> = pixels
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, p)| p[channel] > 40 && p[channel] > p[(channel + 1) % 3].saturating_mul(2))
        .map(|(i, _)| ((i % 320) as f64, (i / 320) as f64))
        .collect();
    assert!(!points.is_empty(), "colored child must remain visible");
    (points.iter().map(|p| p.0).sum::<f64>() / points.len() as f64, points.iter().map(|p| p.1).sum::<f64>() / points.len() as f64)
}
fn native(s: &Session, item: ItemId) -> Value {
    podcast_graphics::describe(s, item).unwrap()["composition"].clone()
}
fn reopen(s: &Session) -> Session {
    let mut reopened = Session::default();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    reopened.state = s.state.clone();
    reopened
}
#[test]
fn root_graphic_transform_moves_both_children_preserves_animation_and_reopens() {
    let (mut s, item, clip) = fixture();
    let native_before = native(&s, item);
    let before = pixels(&s);
    let red = center(&before, 0);
    let green = center(&before, 1);
    for (effect, param, value) in
        [("motion", "position", json!([180, 110])), ("motion", "scale", json!(50)), ("motion", "rotation", json!(90)), ("opacity", "opacity", json!(50))]
    {
        let history = s.history.undo.len();
        s.execute("effects.setParam", json!({"clip":clip.0,"effect":effect,"param":param,"value":value})).unwrap();
        let changed = pixels(&s);
        assert_ne!(changed, before, "{param} must affect composed pixels");
        assert_eq!(native(&s, item), native_before, "{param} must not rewrite children's properties or keys");
        assert_eq!(s.history.undo.len(), history + 1);
        let a = center(&changed, 0);
        let b = center(&changed, 1);
        match param {
            "position" => {
                for (new, old) in [(a, red), (b, green)] {
                    assert!((new.0 - old.0 - 20.0).abs() < 1.5);
                    assert!((new.1 - old.1 - 20.0).abs() < 1.5);
                }
            }
            "scale" => assert!(((b.0 - a.0) / (green.0 - red.0) - 0.5).abs() < 0.03),
            "rotation" => {
                assert!((b.0 - a.0).abs() < 1.5);
                assert!(((b.1 - a.1).abs() - (green.0 - red.0)).abs() < 1.5);
            }
            "opacity" => {
                for channel in [0, 1] {
                    let alpha = |pixels: &[u8]| pixels.chunks_exact(4).filter(|p| p[channel] > 40).map(|p| p[3]).max().unwrap();
                    assert!(alpha(&changed) < alpha(&before), "opacity must reduce each child alpha; straight RGB stays unchanged");
                }
            }
            _ => unreachable!(),
        }
        assert_eq!(pixels(&reopen(&s)), changed, "{param}: saved project must retain composed result");
        s.undo().unwrap();
        assert_eq!(pixels(&s), before);
        assert_eq!(native(&s, item), native_before);
    }
    s.set_playhead(Tick::ZERO);
    assert_ne!(pixels(&s), before, "child animation must still play after parent edits and Undo");
}
#[test]
fn nested_composition_layer_transform_preserves_children_and_undo() {
    let mut e = ec::Session::new();
    e.execute("comp.new", json!({"name":"Child","width":320,"height":180,"frameRate":30,"duration":4})).unwrap();
    let child = e.state.active_comp.unwrap();
    for (x, fill) in [(80, "#FF0000"), (240, "#00FF00")] {
        let layer = e.execute("layer.newShape", json!({"kind":"rect","size":[32,24],"position":[x,90],"fill":fill})).unwrap()["layer"].clone();
        e.execute("prop.addKey", json!({"layer":layer,"path":"transform/rotation","time":1,"value":15})).unwrap();
    }
    let child_before = serde_json::to_value(e.project.comp(child).unwrap()).unwrap();
    e.execute("comp.new", json!({"name":"Parent","width":320,"height":180,"frameRate":30,"duration":4})).unwrap();
    let root = e.state.active_comp.unwrap();
    let parent = e.execute("layer.addItem", json!({"item":child.0})).unwrap()["layer"].clone();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":1,"audio":1})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root.0,"time":0})).unwrap();
    let item = ItemId(v["item"].as_u64().unwrap());
    s.set_playhead(Tick::from_seconds_f64(1.0));
    let before = pixels(&s);
    let a = center(&before, 0);
    let b = center(&before, 1);
    let history = s.history.undo.len();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.set","params":{"layer":parent,"path":"transform/scale","value":[50,50,100]}},
            {"id":"prop.set","params":{"layer":parent,"path":"transform/position","value":[180,100,0]}},
            {"id":"prop.set","params":{"layer":parent,"path":"transform/opacity","value":75}}
        ]}),
    )
    .unwrap();
    let changed = pixels(&s);
    let c = center(&changed, 0);
    let d = center(&changed, 1);
    assert!(((d.0 - c.0) / (b.0 - a.0) - 0.5).abs() < 0.03);
    let project: ec::project::Project = serde_json::from_value(native(&s, item)).unwrap();
    assert_eq!(serde_json::to_value(project.comp(child).unwrap()).unwrap(), child_before);
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(pixels(&reopen(&s)), changed);
    s.undo().unwrap();
    assert_eq!(pixels(&s), before);
}
