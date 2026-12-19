use assembly_engine::{Session, podcast_composition, podcast_graphics};
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};
fn call(s: &mut ec::Session, id: &str, p: Value) -> Value {
    s.execute(id, p).unwrap()
}
fn imported(ec: &ec::Session, root: u64) -> (Session, ItemId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":60})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*ec.project,"comp":root,"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()))
}
fn op(s: &mut Session, item: ItemId, id: &str, p: Value) -> Value {
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":id,"params":p}]})).unwrap()
}
fn pixels(s: &Session, item: ItemId, time: f64) -> Vec<u8> {
    s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(time))).unwrap().to_rgba8()
}
/// The same picture: byte-identical on the CPU compositor; graphics composited on the GPU may
/// put a 2D layer and the same layer made 3D through different kernels, so values may differ
/// within the GPU parity tolerance (premultiplied, at most 5 steps, at most 0.3 % of values more
/// than 2 steps; the motion engine `crates/gpu/src/tests.rs`).
fn equal_pixels(actual: Vec<u8>, expected: &[u8], label: &str) {
    let different = actual.iter().zip(expected).filter(|(a, b)| a != b).count();
    let (mut over, mut max) = (0usize, 0f32);
    for (p, q) in actual.chunks_exact(4).zip(expected.chunks_exact(4)) {
        for k in 0..4 {
            let d = if k == 3 {
                (f32::from(p[3]) - f32::from(q[3])).abs()
            } else {
                (f32::from(p[k]) * f32::from(p[3]) - f32::from(q[k]) * f32::from(q[3])).abs() / 255.0
            };
            max = max.max(d);
            over += usize::from(d > 2.0 + 1e-3);
        }
    }
    assert!(
        actual.len() == expected.len() && over as f64 <= actual.len() as f64 * 0.003 && max <= 5.0 + 1e-3,
        "{label}: {different} differing bytes ({over} over 2 steps, max {max:.2}), actual visible pixels {}, expected {}",
        actual.chunks_exact(4).filter(|p| p[3] > 0).count(),
        expected.chunks_exact(4).filter(|p| p[3] > 0).count()
    );
}
fn comp() -> ec::Session {
    let mut s = ec::Session::new();
    call(&mut s, "comp.new", json!({"name":"Tools","width":320,"height":180,"frameRate":60,"duration":4}));
    s
}
fn prop(s: &mut ec::Session, id: u64, path: &str, v: Value) {
    call(s, "prop.set", json!({"layer":id,"path":path,"value":v}));
}
#[test]
fn motion_pivot_and_reparent_preserve_scaled_anchored_artwork_and_one_undo() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let parent = call(&mut e, "layer.newNull", json!({}))["layer"].as_u64().unwrap();
    prop(&mut e, parent, "transform/anchor", json!([50, 30, 0]));
    prop(&mut e, parent, "transform/position", json!([160, 90, 0]));
    prop(&mut e, parent, "transform/scale", json!([150, 75, 100]));
    let card = call(&mut e, "layer.newShape", json!({"kind":"rect","size":[80,40],"position":[40,20],"fill":"#FF0000"}))["layer"].as_u64().unwrap();
    prop(&mut e, card, "transform/anchor", json!([0, 0, 0]));
    call(&mut e, "layer.setParent", json!({"layers":[card],"parent":parent,"compensate":false}));
    let (mut s, item) = imported(&e, root);
    let before = s.project.clone();
    let image = pixels(&s, item, 1.0);
    let pivot_result = op(&mut s, item, "motion.commonPivot", json!({"layers":[card],"pivot":[160,90,100]}));
    let pivot = pivot_result["results"][0]["pivot"].as_u64().unwrap();
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let child_state = snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == card).unwrap();
    assert_eq!(child_state["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/position").unwrap()["value"][2], -100.0);
    let pivot_state = snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == pivot).unwrap();
    assert_eq!(pivot_state["layerState"]["switches"]["threeD"], true);
    equal_pixels(pixels(&s, item, 1.0), &image, "zero rotation must preserve all pixels");
    let v = podcast_graphics::describe(&s, item).unwrap();
    let native: ec::project::Project = serde_json::from_value(v["composition"].clone()).unwrap();
    let layer = native.comp(ec::project::ItemId(root)).unwrap().layer(ec::project::LayerId(card)).unwrap();
    assert!(layer.is_3d());
    assert!(layer.parent.is_some());
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    assert_eq!(snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == pivot).unwrap()["capabilities"]["threeD"], true);
    op(&mut s, item, "layer.setSwitch", json!({"layers":[pivot],"switch":"threeD","value":false}));
    op(&mut s, item, "layer.setSwitch", json!({"layers":[pivot],"switch":"threeD","value":true}));
    s.undo().unwrap();
    s.undo().unwrap();
    op(&mut s, item, "prop.set", json!({"layer":pivot,"path":"transform/rotationY","value":-35}));
    assert!(pixels(&s, item, 1.0) != image, "3D Null must rotate its child artwork");
    s.undo().unwrap();
    equal_pixels(pixels(&s, item, 1.0), &image, "pivot/reparent history must retain identical pixels");
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    equal_pixels(pixels(&s, item, 1.0), &image, "pivot/reparent history must retain identical pixels");
    op(&mut s, item, "motion.reparent", json!({"layers":[card],"parent":null}));
    equal_pixels(pixels(&s, item, 1.0), &image, "pivot/reparent history must retain identical pixels");
}
#[test]
fn motion_reparent_rejects_animation_shear_locks_and_bad_numbers_atomically() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let a = call(&mut e, "layer.newShape", json!({"kind":"rect"}))["layer"].as_u64().unwrap();
    let parent = call(&mut e, "layer.newNull", json!({}))["layer"].as_u64().unwrap();
    prop(&mut e, parent, "transform/scale", json!([150, 75, 100]));
    prop(&mut e, a, "transform/rotation", json!(45));
    let (mut s, item) = imported(&e, root);
    for params in [json!({"layers":[a],"parent":parent}), json!({"layers":[a],"parent":a}), json!({"layers":[999999],"parent":null})] {
        let before = s.project.clone();
        assert!(s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"motion.reparent","params":params}]})).is_err());
        assert_eq!(s.project, before);
    }
    op(&mut s, item, "prop.addKey", json!({"layer":a,"path":"transform/position","time":0,"value":[160,90,0]}));
    let before = s.project.clone();
    assert!(
        s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"motion.commonPivot","params":{"layers":[a],"pivot":[160,90,0]}}]}))
            .is_err()
    );
    assert_eq!(s.project, before);
    op(&mut s, item, "layer.setSwitch", json!({"layers":[a],"switch":"lock","value":true}));
    let before = s.project.clone();
    assert!(
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[{"id":"motion.trim","params":{"layers":[a],"inTicks":i64::MAX,"outTicks":i64::MIN}}]})
        )
        .is_err()
    );
    assert_eq!(s.project, before);
}
#[test]
fn motion_fitted_matte_is_hidden_unclipped_and_duplicates_internal_links() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let text =
        call(&mut e, "layer.newText", json!({"text":"2025","size":40,"position":[100,100],"font":"DM Sans","fill":"#FFFFFF"}))["layer"].as_u64().unwrap();
    let (mut s, item) = imported(&e, root);
    let image = pixels(&s, item, 2.0);
    let before = s.project.clone();
    let result = op(&mut s, item, "motion.fitMatte", json!({"layer":text,"direction":"left","startTicks":0,"endTicks":Tick::from_seconds_f64(1.0).0}));
    let matte = result["results"][0]["matte"].as_u64().unwrap();
    equal_pixels(pixels(&s, item, 2.0), &image, "full reveal must preserve glyph edges and show no matte rectangle");
    assert!(pixels(&s, item, 0.0).chunks_exact(4).all(|p| p[3] == 0));
    let v = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let m = v["layers"].as_array().unwrap().iter().find(|l| l["id"] == matte).unwrap();
    assert_eq!(m["layerState"]["switches"]["video"], false);
    let result = op(&mut s, item, "edit.duplicate", json!({"layers":[text,matte]}));
    let copies = result["results"][0].as_array().unwrap();
    let ids: Vec<_> = copies.iter().map(|v| v.as_u64().unwrap()).collect();
    let v = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let copied_text = v["layers"].as_array().unwrap().iter().find(|l| l["id"] == ids[0]).unwrap();
    assert_eq!(copied_text["layerState"]["trackMatte"]["layer"], ids[1]);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before);
}
#[test]
fn motion_nested_path_maps_time_keeps_root_and_enforces_ancestor_lock() {
    let mut e = comp();
    let child = e.state.active_comp.unwrap().0;
    let title = call(&mut e, "layer.newText", json!({"text":"Child","size":30}))["layer"].as_u64().unwrap();
    call(&mut e, "comp.new", json!({"name":"Root","width":320,"height":180,"frameRate":60,"duration":4}));
    let root = e.state.active_comp.unwrap().0;
    let nested = call(&mut e, "layer.addItem", json!({"item":child}))["layer"].as_u64().unwrap();
    let c = std::sync::Arc::make_mut(&mut e.project).comp_mut(ec::project::ItemId(root)).unwrap();
    let l = c.layer_mut(ec::project::LayerId(nested)).unwrap();
    l.start_time = ec::time::Tick::from_seconds_f64(1.0);
    l.stretch = 200.0;
    assert_eq!(podcast_composition::resolve_path(&e.project, root, &[nested], Tick::from_seconds_f64(3.0)).unwrap(), (child, Tick::from_seconds_f64(1.0)));
    let (mut s, item) = imported(&e, root);
    let before = s.project.clone();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"comp":child,"compPath":[nested],"commands":[{"id":"layer.setText","params":{"layer":title,"text":"Edited"}}]}),
    )
    .unwrap();
    assert_eq!(s.project.podcast_graphics[&item].comp, root);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    op(&mut s, item, "layer.setSwitch", json!({"layers":[nested],"switch":"lock","value":true}));
    let before = s.project.clone();
    assert!(
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"comp":child,"compPath":[nested],"commands":[{"id":"layer.setText","params":{"layer":title,"text":"Blocked"}}]})
        )
        .is_err()
    );
    assert_eq!(s.project, before);
}
#[test]
fn motion_trim_path_and_blur_are_native_undoable_and_reopenable() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let text = call(&mut e, "layer.newText", json!({"text":"Trim me"}))["layer"].as_u64().unwrap();
    let (mut s, item) = imported(&e, root);
    let before = s.project.clone();
    let frame = assembly_time::FrameRate::new(60, 1).tick_of(1).0;
    op(&mut s, item, "motion.trim", json!({"layers":[text],"inTicks":22*frame,"outTicks":65*frame}));
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    assert_eq!(snap["layers"][0]["in"], 22 * frame);
    assert_eq!(snap["layers"][0]["out"], 65 * frame);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    op(&mut s, item, "layer.addMask", json!({"layer":text,"rect":[0,-50,200,70]}));
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let path =
        snap["layers"][0]["properties"].as_array().unwrap().iter().find(|p| p["value"]["t"] == "Path" && p["value"]["v"]["vertices"].is_array()).unwrap();
    let mut value = path["value"]["v"].clone();
    value["vertices"][0][0] = json!(15);
    value["out_tangents"][0] = json!([10, -5]);
    op(&mut s, item, "prop.addKey", json!({"layer":text,"path":path["path"],"time":0,"value":value}));
    op(&mut s, item, "comp.settings", json!({"shutterAngle":210,"shutterPhase":-100,"motionBlurSamples":24}));
    let raw = assembly_format::encode(&s.project, true).unwrap();
    let mut reopened = Session::default();
    reopened.project = std::sync::Arc::new(assembly_format::decode(&raw).unwrap().project);
    assert_eq!(podcast_graphics::motion_properties(&reopened, item, Tick::ZERO).unwrap()["renderSettings"]["shutterAngle"], 210.0);
}

#[test]
fn motion_align_uses_visible_glyph_center_and_preserves_baseline_measurement() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let text = call(&mut e, "layer.newText", json!({"text":"2025","size":40,"position":[30,30]}))["layer"].as_u64().unwrap();
    let (mut s, item) = imported(&e, root);
    let before = s.project.clone();
    op(&mut s, item, "motion.alignGlyphs", json!({"layer":text,"alignment":"center"}));
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == text).unwrap();
    let corners = layer["projection"]["corners"].as_array().unwrap();
    let x = (corners[0][0].as_f64().unwrap() + corners[2][0].as_f64().unwrap()) / 2.0;
    let y = (corners[0][1].as_f64().unwrap() + corners[2][1].as_f64().unwrap()) / 2.0;
    assert!((x - 160.0).abs() < 1e-7);
    assert!((y - 90.0).abs() < 1e-7);
    assert!(layer["textMetrics"]["baseline"].is_number());
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn motion_reparent_rejects_promotion_under_custom_camera_atomically() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let parent = call(&mut e, "layer.newNull", json!({}))["layer"].as_u64().unwrap();
    call(&mut e, "layer.setSwitch", json!({"layers":[parent],"switch":"threeD","value":true}));
    prop(&mut e, parent, "transform/rotationY", json!(30));
    let child = call(&mut e, "layer.newShape", json!({"kind":"rect"}))["layer"].as_u64().unwrap();
    call(&mut e, "layer.newCamera", json!({"preset":"50mm"}));
    let (mut s, item) = imported(&e, root);
    let before = s.project.clone();
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let imported_parent = snap["layers"].as_array().unwrap().iter().find(|l| l["id"] == parent).unwrap();
    assert_eq!(imported_parent["layerState"]["switches"]["threeD"], true);
    assert_eq!(imported_parent["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/rotationY").unwrap()["value"], 30.0);
    let parent_layer = e.project.comp(ec::project::ItemId(root)).unwrap().layer(ec::project::LayerId(parent)).unwrap();
    assert!(parent_layer.is_3d());
    assert_eq!(parent_layer.props.prop("transform/rotationY").unwrap().value.as_f64(), 30.0);
    let error = s
        .execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"motion.reparent","params":{"layers":[child],"parent":parent}}]}))
        .unwrap_err();
    assert!(error.to_string().contains("camera"), "{error}");
    assert_eq!(s.project, before);
}

#[test]
fn split_layer_uses_explicit_composition_time_and_rejects_invalid_time_atomically() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let layer = call(&mut e, "layer.newShape", json!({"kind":"rect"}))["layer"].as_u64().unwrap();
    let (mut s, item) = imported(&e, root);
    let before = s.project.clone();
    let history = s.history.undo.len();
    for time in [json!(-1), json!(i64::MAX), json!("2"), json!(1.5)] {
        assert!(
            s.execute(
                "podcast.graphic.command",
                json!({"item":item.0,"timeTicks":time,
            "commands":[{"id":"edit.splitLayer","params":{"layers":[layer]}}]})
            )
            .is_err()
        );
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
    let at = Tick::from_seconds_f64(2.0).0;
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"timeTicks":at,
        "commands":[{"id":"edit.splitLayer","params":{"layers":[layer]}}]}),
    )
    .unwrap();
    let snap = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layers = snap["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 2);
    assert!(layers.iter().any(|l| l["in"] == at));
    assert!(layers.iter().any(|l| l["out"] == at));
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn native_light_lights_3d_layers_and_light_settings_undo_atomically() {
    let mut e = comp();
    let root = e.state.active_comp.unwrap().0;
    let card = call(&mut e, "layer.newSolid", json!({"color":[0.8,0.8,0.8],"width":320,"height":180}))["layer"].as_u64().unwrap();
    call(&mut e, "layer.setSwitch", json!({"layers":[card],"switch":"threeD","value":true}));
    prop(&mut e, card, "materialOptions/specularIntensity", json!(0));
    let (mut s, item) = imported(&e, root);
    let unlit = pixels(&s, item, 0.0);
    let created = op(&mut s, item, "layer.newLight", json!({"kind":"Point","name":"Key","intensity":60,"position":[160,90,-200],"falloff":"None"}));
    let light = created["results"][0]["layer"].as_u64().unwrap();
    assert!(light > 0);
    let dim = pixels(&s, item, 0.0);
    assert_ne!(dim, unlit, "a light changes how the 3D layer is shaded");
    let before = s.project.clone();
    op(&mut s, item, "layer.lightSettings", json!({"layer":light,"intensity":120,"color":"#FF8000"}));
    let lit = pixels(&s, item, 0.0);
    let centre = |px: &[u8]| px[(90 * 320 + 160) * 4..(90 * 320 + 160) * 4 + 3].to_vec();
    assert!(centre(&lit)[0] > centre(&dim)[0] && centre(&lit)[2] < centre(&lit)[0], "brighter and orange: {:?} vs {:?}", centre(&lit), centre(&dim));
    s.undo().unwrap();
    assert_eq!(s.project, before);
    let commands = s.execute("podcast.graphic.commands", json!({})).unwrap().to_string();
    assert!(commands.contains("layer.newLight") && commands.contains("layer.lightSettings"));
}
