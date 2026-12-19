//! Contracts for 3D Scene layers in compositions.

#[test]
fn compose3d_commands_are_registered_and_pass_through() {
    let ids: Vec<&str> = crate::commands::command_specs().iter().map(|c| c.id).collect();
    for id in [super::layer::ADD, super::shorthand::CONVERT] {
        assert!(ids.contains(&id), "{id} not registered");
    }
    assert!(crate::podcast_composition::is_motion_command("layer.scene3d.useCompCamera"));
    // Removed with the editable 3D editor (V2).
    for id in ["layer.attachToPart", "layer.detachFromPart", "layer.attachOptions", "layer.scene3d.setTexture"] {
        assert!(!crate::podcast_composition::is_motion_command(id), "{id} still runnable inside a graphic");
    }
    for id in ["compose3d.addLabel", "compose3d.openSceneLayer", "compose3d.guide", "compose3d.validate"] {
        assert!(!ids.contains(&id), "{id} still registered");
    }
    // The raw scene document is validated by the host wrapper, never passed straight through.
    assert!(!crate::podcast_composition::is_motion_command("layer.newScene3d"));
}

// ---------------------------------------------------------------- layer-model

use serde_json::{Value, json};

use crate::Session;

/// A sequence with a motion graphic; returns the session and the graphic item.
fn graphic() -> (Session, u64) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Seq", "fps": 30.0, "width": 640, "height": 360})).unwrap();
    let item = s.execute("podcast.graphic.add", json!({"title": "Title", "subtitle": "Sub", "duration": 4})).unwrap()["item"].as_u64().unwrap();
    (s, item)
}

/// The graphic's root comp layers (the motion engine project).
fn layers(s: &Session, item: u64) -> Vec<assembly_motion_engine::project::Layer> {
    let g = &s.project.podcast_graphics[&assembly_project::ItemId(item)];
    let p = crate::podcast_composition::decode(&g.project, g.comp).unwrap();
    p.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap().layers.clone()
}

fn layer_scene(s: &Session, item: u64, layer: u64) -> assembly_project::Scene3d {
    let r = super::layer::SceneLayer { graphic: assembly_project::ItemId(item), comp_path: vec![], layer };
    super::layer::open(&s.project, &r, "t").unwrap().scene
}

#[test]
fn add_scene_layer_makes_a_comp_sized_scene_layer_in_one_undo() {
    let (mut s, item) = graphic();
    let before = layers(&s, item).len();
    let r = s.execute("compose3d.addSceneLayer", json!({"item": item})).unwrap();
    let id = r["layer"].as_u64().unwrap();
    let ls = layers(&s, item);
    assert_eq!(ls.len(), before + 1);
    assert_eq!(ls[0].id.0, id, "new layers go on top");
    assert_eq!(ls[0].source.type_name(), "3D Scene");
    let sc = layer_scene(&s, item, id);
    // Comp-sized, the comp's rate and length; the bundled code template by default.
    assert_eq!((sc.width, sc.height, sc.duration_frames), (640, 360, 120));
    assert!(matches!(&sc.source, assembly_project::SceneSource::Embedded { code } if code.contains("export function render")));
    assert_eq!(ls[0].name, "flythrough");
    assert!(s.undo().is_some());
    assert_eq!(layers(&s, item).len(), before);
}

#[test]
fn a_scene_layer_can_copy_a_project_3d_scene() {
    let (mut s, item) = graphic();
    let scene = s.execute("scene3d.add", json!({"example": "turntable", "name": "Phone", "frames": 60})).unwrap()["item"].as_u64().unwrap();
    let id = s.execute("compose3d.addSceneLayer", json!({"item": item, "scene": scene})).unwrap()["layer"].as_u64().unwrap();
    let l = layers(&s, item).into_iter().find(|l| l.id.0 == id).unwrap();
    assert_eq!(l.name, "Phone");
    // Keeps its own length (2 s at 30 fps); fills the comp.
    assert!((l.out_point.seconds() - 2.0).abs() < 1e-6, "{}", l.out_point.seconds());
    let sc = layer_scene(&s, item, id);
    assert_eq!((sc.width, sc.height, sc.duration_frames), (640, 360, 60));
    // A copy: changing the layer's script leaves the project scene alone.
    let original = crate::scene3d::scene_of(&s.project, assembly_project::ItemId(scene)).unwrap().clone();
    s.execute("code.setCode", json!({"item": item, "layer": id, "code": "export function render() {}"})).unwrap();
    assert_eq!(layer_scene(&s, item, id).source, assembly_project::SceneSource::Embedded { code: "export function render() {}".into() });
    assert_eq!(crate::scene3d::scene_of(&s.project, assembly_project::ItemId(scene)).unwrap(), &original);
    // Bad sources are refused.
    for bad in [
        json!({"item": item, "scene": item}),
        json!({"item": item, "scene": 9999}),
        json!({"item": item, "example": "nope"}),
        json!({"item": item, "example": "turntable", "code": "x"}),
    ] {
        assert!(s.execute("compose3d.addSceneLayer", bad.clone()).is_err(), "{bad}");
    }
}

/// Hostile project files: a 3D Scene layer whose scene is not a valid the editing engine scene is refused
/// when the graphic is decoded (never reaches the helper).
#[test]
fn damaged_layer_scenes_are_refused_on_decode() {
    let (mut s, item) = graphic();
    s.execute("compose3d.addSceneLayer", json!({"item": item})).unwrap();
    let g = s.project.podcast_graphics[&assembly_project::ItemId(item)].clone();
    let raw: Value = serde_json::from_str(&g.project).unwrap();
    // Change the scene document of every 3D Scene layer source.
    fn damage(v: &mut Value, f: &dyn Fn(&mut serde_json::Map<String, Value>)) {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("Scene3d")
                    && let Some(Value::Object(scene)) = m.get_mut("scene")
                {
                    f(scene);
                }
                m.values_mut().for_each(|v| damage(v, f));
            }
            Value::Array(a) => a.iter_mut().for_each(|v| damage(v, f)),
            _ => {}
        }
    }
    let damages: [&dyn Fn(&mut serde_json::Map<String, Value>); 3] =
        [&|m| drop(m.insert("version".into(), json!(99))), &|m| drop(m.insert("width".into(), json!("wide"))), &|m| {
            drop(m.insert("assets_dir".into(), json!("/")))
        }];
    for (i, f) in damages.iter().enumerate() {
        let mut bad = raw.clone();
        damage(&mut bad, *f);
        assert_ne!(bad, raw, "damage {i} applied");
        assert!(crate::podcast_composition::decode(&bad.to_string(), g.comp).is_err(), "damage {i}");
    }
    assert!(crate::podcast_composition::decode(&raw.to_string(), g.comp).is_ok());
}

/// V1 removed the editable 3D editor: a graphic saved with it (a 3D Scene layer holding editable
/// scene data, a label attached to one of its parts, a comp texture) still opens, keeps that data
/// and draws the failure placeholder where the scene was, so the rest of the comp still renders.
#[test]
fn a_graphic_from_the_3d_editor_opens_with_a_placeholder() {
    use assembly_motion_engine::project::{ItemId as EcItem, LayerId, LayerSource};
    let (mut s, item) = graphic();
    let id = s.execute("compose3d.addSceneLayer", json!({"item": item})).unwrap()["layer"].as_u64().unwrap();
    let text = layers(&s, item).iter().find(|l| l.source.type_name() == "Text").unwrap().id.0;
    let g = s.project.podcast_graphics[&assembly_project::ItemId(item)].clone();
    let mut raw: Value = serde_json::from_str(&g.project).unwrap();
    let ls = raw["items"][g.comp.to_string()]["kind"]["layers"].as_array_mut().unwrap();
    for l in ls.iter_mut() {
        if l["id"] == json!(id) {
            l["source"]["scene"]["source"] = json!({"structured": {"version": 1, "scene": {"object": {"type": "Scene", "uuid": "scene", "children": [{"type": "Mesh", "uuid": "phone", "name": "Phone"}]}}}});
            l["source"]["textures"] = json!([{"material": "screen", "comp": g.comp, "width": 64, "height": 64}]);
        }
        if l["id"] == json!(text) {
            l["attach"] = json!({"layer": id, "part": "phone", "offset": [10, 0], "leader": {"color": [1, 1, 1, 1], "width": 2}, "when_hidden": "Fade"});
        }
    }
    let old = raw.to_string();
    // Opens (no refusal) and keeps the editable scene data.
    let p = crate::podcast_composition::decode(&old, g.comp).unwrap();
    let scene = p.comp(EcItem(g.comp)).unwrap().layer(LayerId(id)).unwrap();
    let LayerSource::Scene3d(sl) = &scene.source else { panic!("not a scene layer") };
    assert_eq!(sl.scene["source"]["structured"]["scene"]["object"]["children"][0]["name"], "Phone");
    // Commands that read the scene say why it does not play; the layer draws the kept-not-shown card.
    let mut old_graphic = g.clone();
    old_graphic.project = old.into();
    std::sync::Arc::make_mut(&mut s.project).podcast_graphics.insert(assembly_project::ItemId(item), old_graphic);
    let r = super::layer::SceneLayer { graphic: assembly_project::ItemId(item), comp_path: vec![], layer: id };
    let err = super::layer::open(&s.project, &r, "t").unwrap_err().to_string();
    assert!(err.contains("editable 3D editor"), "{err}");
    let sc: assembly_project::Scene3d = serde_json::from_value((*sl.scene).clone()).unwrap();
    let f = assembly_render::scene3d::layer_frame(assembly_render::scene3d::layer_key(g.comp, id), &sc, assembly_time::Tick::ZERO, (64, 36));
    // The calm grey "3D scene from an older version" card (2026-11-28; was the dark red failure card), not an empty layer.
    assert!(f.to_rgba8().chunks(4).all(|p| p[3] == 255 && p[0].abs_diff(p[2]) < 12), "an opaque neutral card, not an empty layer");
    // Other edits on the graphic still work.
    s.execute("podcast.graphic.command", json!({"item": item, "commands": [{"id": "layer.timing", "params": {"layers": [text], "start": 1}}]})).unwrap();
    // ...and saving keeps the old attach link and comp texture unchanged for V2.
    let saved: Value = serde_json::from_str(&s.project.podcast_graphics[&assembly_project::ItemId(item)].project).unwrap();
    let ls = saved["items"][g.comp.to_string()]["kind"]["layers"].as_array().unwrap();
    assert!(ls.iter().any(|l| l["attach"]["part"] == "phone"), "attach kept");
    assert!(ls.iter().any(|l| l["source"]["textures"][0]["material"] == "screen"), "textures kept");
}

/// Layer time: start offset and stretch map comp time to scene time.
#[test]
fn layer_time_follows_offset_and_stretch() {
    let (mut s, item) = graphic();
    let id = s.execute("compose3d.addSceneLayer", json!({"item": item})).unwrap()["layer"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item": item, "commands": [
            {"id": "layer.timing", "params": {"layers": [id], "start": 1}},
            {"id": "layer.timeStretch", "params": {"layers": [id], "percent": 200}}
        ]}),
    )
    .unwrap();
    let r = super::layer::SceneLayer { graphic: assembly_project::ItemId(item), comp_path: vec![], layer: id };
    let o = super::layer::open(&s.project, &r, "t").unwrap();
    let start = layers(&s, item).into_iter().find(|l| l.id.0 == id).unwrap().start_time.0;
    let t = assembly_time::Tick(start + assembly_time::Tick::from_seconds_f64(2.0).0);
    assert_eq!(o.layer_time(t), assembly_time::Tick::from_seconds_f64(1.0));
}

/// Finish (lane finishing): one adjustment layer on top of the graphic's comp, through the
/// graphic command, with the grade, bloom and grain effects.
#[test]
fn finish_runs_inside_a_graphic() {
    use serde_json::json;
    let mut s = crate::Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
    let item = s.execute("graphics.newText", json!({"text": "Label"})).unwrap()["item"].as_u64().unwrap();
    let r = s.execute("podcast.graphic.command", json!({"item": item, "commands": [{"id": "layer.newFinish"}]})).unwrap();
    let g = s.project.podcast_graphics.get(&assembly_project::ItemId(item)).unwrap();
    let work = crate::podcast_graphics::load(g).unwrap();
    let comp = work.project.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap();
    let top = &comp.layers[0];
    assert!(top.switches.adjustment && top.name == "Finish", "{r}");
    assert_eq!(top.effects().unwrap().groups().count(), 3);
    assert_eq!(comp.layers.len(), 2);
}
