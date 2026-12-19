use assembly_motion_keyframe::{Keyframe, ShapePath, Value};
use assembly_motion_time::{FrameRate, Tick};

use crate::build::{self, Ids};
use crate::{Comp, ItemKind, LayerSource, MaskMode, Project, Solid};

fn project_with_layer() -> (Project, crate::ItemId) {
    let mut p = Project::default();
    let comp = Comp::new(1920, 1080, FrameRate::FPS_29_97, Tick::from_seconds_f64(10.0));
    let cid = p.add_item("Main", assembly_motion_color::Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let sid = p.add_item(
        "Red Solid",
        assembly_motion_color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.0, 0.0], width: 1920, height: 1080, pixel_aspect: 1.0 }),
    );
    let layer = build::layer(&mut p, &comp, "Red Solid 1", LayerSource::Solid { item: sid }, (1920, 1080), None);
    p.comp_mut(cid).unwrap().layers.push(layer);
    (p, cid)
}

#[test]
fn paths_resolve() {
    let (p, cid) = project_with_layer();
    let l = &p.comp(cid).unwrap().layers[0];
    assert_eq!(l.props.prop("transform/position").unwrap().value, Value::Vec3([960.0, 540.0, 0.0]));
    assert_eq!(l.props.prop("Transform/Opacity").unwrap().value, Value::Scalar(100.0));
    assert_eq!(l.props.prop("transform/#7").unwrap().match_id, "rotation");
    let uid = l.props.prop("transform/scale").unwrap().uid;
    let path = l.props.path_of(uid).unwrap();
    assert_eq!(l.props.prop(&path).unwrap().match_id, "scale");
    assert_eq!(l.props.name_path_of(uid).unwrap(), "Transform/Scale");
}

#[test]
fn masks_and_occurrence_paths() {
    let (mut p, cid) = project_with_layer();
    let mut next = p.next_id;
    let m1 = build::mask(&mut Ids(&mut next), "Mask 1", ShapePath::rect([0.0, 0.0], 10.0, 10.0), MaskMode::Add, [255, 0, 0]);
    let m2 = build::mask(&mut Ids(&mut next), "Mask 2", ShapePath::ellipse([0.0, 0.0], 10.0, 10.0), MaskMode::Subtract, [0, 255, 0]);
    p.next_id = next;
    let l = &mut p.comp_mut(cid).unwrap().layers[0];
    let masks = l.props.sub_mut("masks").unwrap();
    masks.children.push(m1.into());
    masks.children.push(m2.into());
    assert_eq!(l.props.group("masks/mask#2").unwrap().name, "Mask 2");
    assert_eq!(l.props.group("masks/Mask 2").unwrap().name, "Mask 2");
    assert!(l.props.prop("masks/mask#2/feather").is_some());
}

#[test]
fn animate_and_roundtrip_json() {
    let (mut p, cid) = project_with_layer();
    {
        let l = &mut p.comp_mut(cid).unwrap().layers[0];
        let op = l.props.prop_mut("transform/opacity").unwrap();
        op.set_animated(true, Tick::ZERO);
        op.set_value_at(Tick::from_seconds_f64(1.0), Value::Scalar(0.0));
        assert_eq!(op.keys.len(), 2);
        assert_eq!(op.value_at(Tick::from_seconds_f64(0.5)), Value::Scalar(50.0));
    }
    let json = p.to_json();
    let q = Project::from_json(&json).unwrap();
    assert_eq!(p, q);
    let _ = Keyframe::new(Tick::ZERO, Value::Scalar(0.0));
}

#[test]
fn unique_names_and_cycles() {
    let (p, cid) = project_with_layer();
    let c = p.comp(cid).unwrap();
    assert_eq!(c.unique_layer_name("Red Solid 1"), "Red Solid 2");
    assert_eq!(c.unique_layer_name("Shape Layer 1"), "Shape Layer 1");
    assert!(p.comp_contains(cid, cid));
}

#[test]
fn camera_and_light_layers_build() {
    let (mut p, cid) = project_with_layer();
    let comp = p.comp(cid).unwrap().clone();
    let cam = build::layer(&mut p, &comp, "Camera 1", LayerSource::Camera, (0, 0), None);
    assert!(cam.props.prop("cameraOptions/zoom").is_some());
    assert!(cam.props.prop("transform/poi").is_some());
    let light = build::layer(&mut p, &comp, "Light 1", LayerSource::Light { kind: crate::LightKind::Spot }, (0, 0), None);
    assert!(light.props.prop("lightOptions/coneAngle").is_some());
}

#[test]
fn same_content_sees_allocated_ids_and_comp_edits() {
    let (p, cid) = project_with_layer();
    let mut q = p.clone();
    assert!(q.same_content(&p));
    q.alloc();
    assert!(!q.same_content(&p), "an allocated id stays taken");
    let mut q = p.clone();
    // A comp copied on write but left equal is the same; a changed one is not.
    let _ = q.comp_mut(cid).unwrap();
    assert!(q.same_content(&p));
    q.comp_mut(cid).unwrap().layers[0].name = "Renamed".into();
    assert!(!q.same_content(&p));
    let mut r = p.clone();
    r.item_mut(cid).unwrap().name = "Other".into();
    assert!(!r.same_content(&p));
    let mut r = p.clone();
    r.settings.bit_depth = crate::BitDepth::Bpc16;
    assert!(!r.same_content(&p));
}

#[test]
fn project_files_name_their_version_and_always_read_back() {
    let (mut p, cid) = project_with_layer();
    let text = p.to_file_json().unwrap();
    assert_eq!(crate::saved_by(&text).as_deref(), Some(crate::APP_VERSION));
    assert!(text.trim_start().starts_with("{\n  \"savedBy\""), "the version comes first");
    assert_eq!(Project::from_json(&text).unwrap(), p);
    assert_eq!(crate::saved_by(&p.to_json()), None, "plain JSON (worker hand-offs) has none");
    // JSON can't hold NaN: saving refuses instead of writing a file that can't be opened.
    p.comp_mut(cid).unwrap().layers[0].props.prop_mut("transform/opacity").unwrap().value = Value::Scalar(f64::NAN);
    let e = p.to_file_json().unwrap_err().to_string();
    assert!(e.contains("can't be saved"), "{e}");
    assert!(crate::is_newer_version("0.2.0", "0.1.9") && crate::is_newer_version("1.0.0-rc.1", "0.9.9"));
    assert!(!crate::is_newer_version("0.1.1", "0.1.1") && !crate::is_newer_version("0.1.0", "0.1.1"));
}

// ---------------------------------------------------------------- 3D Scene layers (schema 2)

/// A schema 1 file (no 3D Scene layers, no attach) opens unchanged and is upgraded to schema 2;
/// unset new fields are not written.
#[test]
fn schema_1_projects_open_unchanged() {
    let (mut p, _) = project_with_layer();
    p.schema = 1;
    let v1 = p.to_json();
    assert!(!v1.contains("attach") && !v1.contains("Scene3d"));
    let back = Project::from_json(&v1).unwrap();
    assert_eq!(back.schema, crate::SCHEMA_VERSION);
    assert_eq!(crate::SCHEMA_VERSION, 2);
    p.schema = crate::SCHEMA_VERSION;
    assert_eq!(back, p);
    assert!(!back.to_json().contains("attach"));
}

#[test]
fn newer_schema_is_refused() {
    let (mut p, _) = project_with_layer();
    p.schema = crate::SCHEMA_VERSION + 1;
    assert!(Project::from_json(&p.to_json()).is_err());
}

#[test]
fn scene3d_layer_round_trips_and_old_attach_and_textures_are_kept_as_data() {
    use crate::scene3d::Scene3dLayer;
    let (mut p, cid) = project_with_layer();
    let comp = p.comp(cid).unwrap().clone();
    let mut sc = Scene3dLayer::new(serde_json::json!({"version": 2, "source": {"embedded": {"code": "x"}}}));
    sc.use_comp_camera = true;
    let scene = build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(sc)), (1920, 1080), None);
    let label = build::layer(&mut p, &comp, "Label", LayerSource::Text, (0, 0), None);
    p.comp_mut(cid).unwrap().layers.extend([scene, label]);
    let text = p.to_file_json().unwrap();
    assert_eq!(Project::from_json(&text).unwrap(), p);

    // A file from the 3D editor era (attached label, comp texture) still opens; both are ignored
    // but kept unchanged, like structured scenes, so a V2 build can read them back.
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let layers = &mut v["items"][cid.0.to_string()]["kind"]["layers"];
    assert_eq!(layers[1]["source"]["type"], "Scene3d");
    let sid = layers[1]["id"].clone();
    layers[1]["source"]["textures"] = serde_json::json!([{"material": "screen", "comp": cid.0, "width": 640, "height": 480}]);
    layers[2]["attach"] = serde_json::json!({"layer": sid, "part": "scene/Phone", "offset": [4.0, 5.0], "when_hidden": "Fade"});
    let back = Project::from_json(&v.to_string()).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&back.to_file_json().unwrap()).unwrap();
    let layers = &saved["items"][cid.0.to_string()]["kind"]["layers"];
    assert_eq!(layers[1]["source"]["textures"], v["items"][cid.0.to_string()]["kind"]["layers"][1]["source"]["textures"]);
    assert_eq!(layers[2]["attach"], v["items"][cid.0.to_string()]["kind"]["layers"][2]["attach"]);
    assert_eq!(Project::from_json(&saved.to_string()).unwrap(), back);
}

#[test]
fn code_layer_round_trips() {
    use crate::code::CodeLayer;
    let (mut p, cid) = project_with_layer();
    let comp = p.comp(cid).unwrap().clone();
    let mut code = CodeLayer::new("export function render(f, ctx) {}");
    code.controls_schema = serde_json::json!({"r": {"type": "number", "default": 1}});
    code.controls.insert("r".into(), serde_json::json!({"value": 2, "keys": [[0, 1], [10, 3]]}));
    let l = build::layer(&mut p, &comp, "Code", LayerSource::Code(Box::new(code)), (1920, 1080), None);
    p.comp_mut(cid).unwrap().layers.push(l);
    let text = p.to_file_json().unwrap();
    assert!(text.contains(r#""type":"Code""#) || text.contains(r#""type": "Code""#), "{text}");
    assert_eq!(Project::from_json(&text).unwrap(), p);
    // The engine-first reason round-trips; files from before it (no `why`) still load.
    let mut with_why = p.clone();
    let LayerSource::Code(c) = &mut with_why.comp_mut(cid).unwrap().layers.last_mut().unwrap().source else { panic!("a code layer") };
    c.why = "particles that spell the logo".into();
    let text2 = with_why.to_file_json().unwrap();
    assert!(text2.contains("particles that spell the logo") && !text.contains(r#""why""#));
    assert_eq!(Project::from_json(&text2).unwrap(), with_why);
}
