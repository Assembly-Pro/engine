//! 3D Scene layers in comps: commands (Assembly Pro Engine `docs/compose-3d.md`).

use assembly_motion_project::LayerSource;
use serde_json::json;

use crate::Session;

fn session() -> (Session, u64, u64) {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "C", "width": 640, "height": 360, "duration": 2})).unwrap();
    let scene = s.execute("layer.newScene3d", json!({"scene": {"version": 2, "source": {"embedded": {"code": "x"}}}})).unwrap()["layer"].as_u64().unwrap();
    let text = s.execute("layer.newText", json!({"text": "Label"})).unwrap()["layer"].as_u64().unwrap();
    (s, scene, text)
}

#[test]
fn scene_layer_camera_round_trips() {
    let (mut s, scene, _) = session();
    let cid = s.active_comp_id().unwrap();
    s.execute("layer.scene3d.useCompCamera", json!({"layer": scene, "on": true})).unwrap();
    let c = s.project.comp(cid).unwrap();
    let LayerSource::Scene3d(sc) = &c.layers.iter().find(|l| l.id.0 == scene).unwrap().source else { panic!("not a scene") };
    assert!(sc.use_comp_camera);
    let back = assembly_motion_project::Project::from_json(&s.project.to_file_json().unwrap()).unwrap();
    assert!(back.same_content(&s.project));
}

/// V1 removed attach to 3D part and comp textures: their commands are gone.
#[test]
fn removed_3d_editor_commands_are_unknown() {
    let (mut s, scene, text) = session();
    for (id, p) in [
        ("layer.attachToPart", json!({"layer": text, "target": scene, "part": "a"})),
        ("layer.attachOptions", json!({"layer": text})),
        ("layer.detachFromPart", json!({"layer": text})),
        ("layer.scene3d.setTexture", json!({"layer": scene, "material": "m", "source": null})),
    ] {
        assert!(s.execute(id, p).is_err(), "{id}");
    }
    assert!(s.execute("layer.scene3d.useCompCamera", json!({"layer": text, "on": true})).is_err(), "not a scene layer");
    assert!(s.execute("layer.newScene3d", json!({"scene": "not an object"})).is_err());
}

/// layer-model: a 3D Scene layer edits like any layer: its own length, time offset, trim,
/// stretch, duplicate (with its scene), delete and undo.
#[test]
fn scene_layer_times_duplicates_and_deletes_like_any_layer() {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "C", "width": 640, "height": 360, "duration": 4})).unwrap();
    let cid = s.active_comp_id().unwrap();
    let doc = json!({"version": 2, "source": {"embedded": {"code": "x"}}});
    // Its own length (a copied 3D clip), capped at the comp's; bad lengths are refused.
    let id = s.execute("layer.newScene3d", json!({"scene": doc, "duration": 2})).unwrap()["layer"].as_u64().unwrap();
    let layer = |s: &Session, id: u64| s.project.comp(cid).unwrap().layers.iter().find(|l| l.id.0 == id).cloned();
    let l = layer(&s, id).unwrap();
    assert_eq!((l.in_point.seconds(), l.out_point.seconds(), l.name.as_str()), (0.0, 2.0, "3D Scene"));
    for bad in [json!(0), json!(-1), json!(5), json!("x"), json!(f64::MAX)] {
        assert!(s.execute("layer.newScene3d", json!({"scene": doc, "duration": bad})).is_err(), "{bad}");
    }
    // Time offset, trim and stretch are the layer's own (the reference motion graphics app).
    s.execute("layer.timing", json!({"layers": [id], "start": 1})).unwrap();
    s.execute("layer.timeStretch", json!({"layers": [id], "percent": 200})).unwrap();
    let l = layer(&s, id).unwrap();
    assert!((l.start_time.seconds() - 1.0).abs() < 0.01, "start snaps to a comp frame");
    assert_eq!(l.stretch, 200.0);
    // Duplicate copies the scene; delete and undo.
    let n = s.project.comp(cid).unwrap().layers.len();
    s.execute("layer.select", json!({"layers": [id]})).unwrap();
    s.execute("edit.duplicate", json!({})).unwrap();
    let c = s.project.comp(cid).unwrap();
    assert_eq!(c.layers.len(), n + 1);
    let scenes: Vec<_> = c.layers.iter().filter_map(|l| if let LayerSource::Scene3d(sc) = &l.source { Some(sc.scene.clone()) } else { None }).collect();
    assert_eq!(scenes.len(), 2);
    assert_eq!(scenes[0], scenes[1]);
    s.execute("edit.clear", json!({"layers": [id]})).unwrap();
    assert!(layer(&s, id).is_none());
    assert!(s.undo());
    assert!(layer(&s, id).is_some());
}
