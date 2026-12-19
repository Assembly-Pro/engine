use assembly_engine::{Session, podcast_graphics};
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

#[test]
fn root_property_schema_evaluates_layer_offset_and_stretch_in_render_time() {
    let mut composition = ec::Session::new();
    composition.execute("comp.new", json!({"width":320,"height":180,"duration":6,"frameRate":30})).unwrap();
    let comp = composition.state.active_comp.unwrap();
    let layer =
        composition.execute("layer.newShape", json!({"kind":"rect","size":[120,80],"fill":"#FF0000","position":[160,90]})).unwrap()["layer"].as_u64().unwrap();
    let project = std::sync::Arc::make_mut(&mut composition.project);
    let shape = project.comp_mut(comp).unwrap().layer_mut(ec::project::LayerId(layer)).unwrap();
    shape.start_time = ec::time::Tick::from_seconds_f64(1.0);
    shape.in_point = shape.start_time;
    shape.stretch = 200.0;
    shape.markers.push(ec::project::Marker {
        time: ec::time::Tick::from_seconds_f64(0.5),
        duration: ec::time::Tick::from_seconds_f64(0.25),
        comment: "Layer cue".into(),
        ..Default::default()
    });
    project.comp_mut(comp).unwrap().markers.push(ec::project::Marker {
        time: ec::time::Tick::from_seconds_f64(3.0),
        comment: "Composition cue".into(),
        ..Default::default()
    });
    for (time, value) in [(0.0, 0.0), (1.0, 100.0)] {
        composition.execute("prop.addKey", json!({"layer":layer,"path":"transform/opacity","time":time,"value":value})).unwrap();
    }
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let result = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*composition.project,"comp":comp.0})).unwrap();
    let item = ItemId(result["item"].as_u64().unwrap());
    let history = s.history.undo.len();
    let snapshot = podcast_graphics::motion_properties(&s, item, Tick::from_seconds_f64(2.0)).unwrap();
    assert_eq!(snapshot["layers"][0]["time"], Tick::from_seconds_f64(0.5).0);
    assert_eq!(snapshot["markers"][0]["compTime"], Tick::from_seconds_f64(3.0).0);
    assert_eq!(snapshot["layers"][0]["markers"][0]["time"], Tick::from_seconds_f64(0.5).0);
    assert_eq!(snapshot["layers"][0]["markers"][0]["compTime"], Tick::from_seconds_f64(2.0).0);
    assert_eq!(snapshot["layers"][0]["markers"][0]["compDuration"], Tick::from_seconds_f64(0.5).0);
    let properties = snapshot["layers"][0]["properties"].as_array().unwrap();
    assert!(properties.len() > 5, "generic schema retains shape and transform properties");
    assert!(!properties.iter().any(|p| p["matchPath"] == "transform/orientation"), "2D layers omit inactive 3D-only controls");
    assert!(properties.iter().any(|p| p["ui"]["options"].as_array().is_some_and(|options| options.len() > 1)), "native named choices survive the query");
    let opacity = properties.iter().find(|p| p["matchPath"] == "transform/opacity").unwrap();
    assert_eq!(opacity["groups"][0]["name"], "Transform");
    let scale = properties.iter().find(|p| p["matchPath"] == "transform/scale").unwrap();
    assert_eq!(opacity["groups"], scale["groups"], "property hierarchy uses native group identity");
    assert!(opacity["groups"][0]["id"].as_u64().is_some());
    assert_eq!(snapshot["layers"][0]["locked"], false);
    assert_eq!(opacity["value"], 50.0, "sample the keyframed value, not the static base");
    assert_eq!(opacity["keys"][0]["compTime"], Tick::from_seconds_f64(1.0).0);
    assert_eq!(opacity["keys"][1]["compTime"], Tick::from_seconds_f64(3.0).0);
    let frame = s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(2.0))).unwrap().to_rgba8();
    let alpha = frame[(90 * 320 + 160) * 4 + 3];
    assert!((127..=128).contains(&alpha), "preview alpha {alpha} agrees with sampled 50% opacity");
    assert_eq!(s.history.undo.len(), history, "sampling never changes project history");
}

#[test]
fn property_query_rejects_missing_graphics_without_project_changes() {
    let s = Session::default();
    let before = s.project.clone();
    assert!(podcast_graphics::motion_properties(&s, ItemId(999), Tick::ZERO).is_err());
    assert_eq!(s.project, before);
}

fn layered_graphic() -> (Session, ItemId, u64, u64) {
    let mut native = ec::Session::new();
    native.execute("comp.new", json!({"width":320,"height":180,"duration":4,"frameRate":30})).unwrap();
    let comp = native.state.active_comp.unwrap();
    let bottom =
        native.execute("layer.newShape", json!({"kind":"rect","size":[320,180],"fill":"#0000FF","position":[160,90]})).unwrap()["layer"].as_u64().unwrap();
    let top =
        native.execute("layer.newShape", json!({"kind":"rect","size":[320,180],"fill":"#FF0000","position":[160,90]})).unwrap()["layer"].as_u64().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let placed = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*native.project,"comp":comp.0})).unwrap();
    (s, ItemId(placed["item"].as_u64().unwrap()), bottom, top)
}

fn center_pixel(s: &Session, item: ItemId) -> [u8; 4] {
    let rgba = s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(1.0))).unwrap().to_rgba8();
    rgba[(90 * 320 + 160) * 4..(90 * 320 + 160) * 4 + 4].try_into().unwrap()
}

#[test]
fn layer_controls_change_render_and_roundtrip_through_shared_history() {
    let (mut s, item, bottom, top) = layered_graphic();
    let initial = center_pixel(&s, item);
    let state = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let top_state = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap();
    assert_eq!(top_state["layerState"]["kind"], "Shape");
    assert_eq!(top_state["capabilities"]["audio"], false);
    assert_eq!(top_state["capabilities"]["collapse"], false);
    assert_eq!(top_state["capabilities"]["frameBlend"], false);
    assert_eq!(state["compSwitches"], json!({"hideShy":false,"motionBlur":true,"frameBlend":true,"draft3d":false}));
    let before_unsupported = s.project.clone();
    assert!(
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[{"id":"layer.setSwitch","params":{"layers":[top],"switch":"audio","value":false}}]})
        )
        .is_err()
    );
    assert!(
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[{"id":"layer.setSwitch","params":{"layers":[top],"switch":"collapse","value":true}}]})
        )
        .is_err()
    );
    assert_eq!(s.project, before_unsupported);
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.setSwitch","params":{"layers":[top],"switch":"video","value":false}}]}))
        .unwrap();
    let bottom_only = center_pixel(&s, item);
    assert_ne!(bottom_only, initial);
    s.undo().unwrap();
    assert_eq!(center_pixel(&s, item), initial);
    s.redo().unwrap();
    assert_eq!(center_pixel(&s, item), bottom_only);
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"layer.setLabel","params":{"layer":top,"label":"Purple"}},
            {"id":"layer.quality","params":{"layers":[top],"quality":"draft"}},
            {"id":"layer.sampling","params":{"layers":[top],"sampling":"bicubic"}},
            {"id":"comp.setSwitch","params":{"switch":"hideShy","value":true}}
        ]}),
    )
    .unwrap();
    let state = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let top_state = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap();
    assert_eq!(top_state["layerState"]["label"], "Purple");
    assert_eq!(top_state["layerState"]["switches"]["quality"], "draft");
    assert_eq!(top_state["layerState"]["switches"]["sampling"], "bicubic");
    assert_eq!(state["compSwitches"]["hideShy"], true);
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"comp.setSwitch","params":{"switch":"motionBlur","value":false}}]})).unwrap();
    assert_eq!(podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap()["layers"][0]["capabilities"]["motionBlur"], false);
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"comp.setSwitch","params":{"switch":"motionBlur","value":true}}]})).unwrap();
    let mut reopened = Session::default();
    reopened.project = std::sync::Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(podcast_graphics::motion_properties(&reopened, item, Tick::ZERO).unwrap(), state);
    assert_eq!(center_pixel(&reopened, item), bottom_only);
    assert_ne!(bottom, top);
}

#[test]
fn locked_layer_blocks_native_edits_but_can_be_unlocked() {
    let (mut s, item, _bottom, top) = layered_graphic();
    let before_blend = center_pixel(&s, item);
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.rename","params":{"layer":top,"name":"Protected top"}}]})).unwrap();
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.setSwitch","params":{"layers":[top],"switch":"lock","value":true}}]}))
        .unwrap();
    let before = s.project.clone();
    let state = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let top_index = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap()["layerState"]["index"].as_u64().unwrap() + 1;
    for commands in [
        json!([{"id":"layer.setBlendMode","params":{"layers":[top],"mode":"Multiply"}}]),
        json!([{"id":"layer.setBlendMode","params":{"layers":["Protected top"],"mode":"Multiply"}}]),
        json!([{"id":"layer.setBlendMode","params":{"layers":[format!("#{top_index}")],"mode":"Multiply"}}]),
        json!([{"id":"layer.select","params":{"layer":"Protected top"}},
               {"id":"prop.set","params":{"path":"transform/opacity","value":30}}]),
    ] {
        let err = s.execute("podcast.graphic.command", json!({"item":item.0,"commands":commands})).unwrap_err().to_string();
        assert!(err.contains("Unlock the composition layer"), "{err}");
        assert_eq!(s.project, before);
    }
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.setSwitch","params":{"layers":[top],"switch":"lock","value":false}}]}))
        .unwrap();
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.setBlendMode","params":{"layers":[top],"mode":"Multiply"}}]})).unwrap();
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.setLabel","params":{"layer":"Protected top","label":"SeaFoam"}}]}))
        .unwrap();
    let state = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let top_state = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap();
    assert_eq!(top_state["layerState"]["blendMode"], "Multiply");
    assert_eq!(top_state["layerState"]["label"], "Sea Foam");
    assert_ne!(center_pixel(&s, item), before_blend);
}

#[test]
fn native_graph_handles_change_evaluation_and_share_atomic_history() {
    let (mut s, item, _, top) = layered_graphic();
    let batch = |commands| json!({"item":item.0,"commands":commands});
    s.execute(
        "podcast.graphic.command",
        batch(json!([
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/opacity","time":0,"value":0}},
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/opacity","time":2,"value":100}}
        ])),
    )
    .unwrap();
    let snapshot = |s: &Session| {
        let state = podcast_graphics::motion_properties(s, item, Tick::from_seconds_f64(1.0)).unwrap();
        state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap()["properties"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["matchPath"] == "transform/opacity")
            .unwrap()
            .clone()
    };
    let before = snapshot(&s);
    assert_eq!(before["value"], 50.0);
    assert_eq!(before["keys"][0]["outEase"][0]["speed"], 50.0);
    s.execute(
        "podcast.graphic.command",
        batch(json!([
            {"id":"keys.setEase","params":{"layer":top,"path":"transform/opacity","timeTicks":0,"side":"out","speed":0,"influence":80}},
            {"id":"keys.setEase","params":{"layer":top,"path":"transform/opacity","time":2,"side":"in","speed":0,"influence":10}}
        ])),
    )
    .unwrap();
    let after = snapshot(&s);
    assert!((after["value"].as_f64().unwrap() - 50.0).abs() > 10.0);
    assert_eq!(after["keys"][0]["outEase"][0]["influence"], 0.8);
    assert_eq!(after["keys"][0]["nativeKey"]["out_ease"][0]["speed"], 0.0);
    let midpoint = after["graphSamples"].as_array().unwrap().iter().find(|p| p["time"] == Tick::from_seconds_f64(1.0).0).unwrap();
    assert_eq!(midpoint["value"], after["value"]);
    assert!((midpoint["velocity"][0].as_f64().unwrap() - 50.0).abs() > 1.0);
    s.undo().unwrap();
    assert_eq!(snapshot(&s), before);
    s.redo().unwrap();
    assert_eq!(snapshot(&s), after);
    let saved = s.project.to_json();
    assert!(saved.contains("out_ease"));
    let reopened = assembly_project::Project::from_json(&saved).unwrap();
    assert_eq!(reopened.podcast_graphics.get(&item), s.project.podcast_graphics.get(&item));
    let project_before = s.project.clone();
    let history_before = s.history.undo.len();
    assert!(
        s.execute(
            "podcast.graphic.command",
            batch(json!([
                {"id":"keys.setEase","params":{"layer":top,"path":"transform/opacity","time":0,"side":"out","speed":70}},
                {"id":"keys.setEase","params":{"layer":top,"path":"transform/opacity","time":0,"side":"invalid","speed":0}}
            ]))
        )
        .is_err()
    );
    assert_eq!(s.project, project_before);
    assert_eq!(s.history.undo.len(), history_before);
    s.execute(
        "podcast.graphic.command",
        batch(json!([
            {"id":"layer.setSwitch","params":{"layer":top,"switch":"locked","value":true}}
        ])),
    )
    .unwrap();
    let locked = s.project.clone();
    assert!(
        s.execute(
            "podcast.graphic.command",
            batch(json!([
                {"id":"keys.setEase","params":{"layer":top,"path":"transform/opacity","time":0,"side":"out","speed":70}}
            ]))
        )
        .is_err()
    );
    assert_eq!(s.project, locked);
}

#[test]
fn graph_spatial_samples_and_metadata_use_native_curve() {
    let mut native = ec::Session::new();
    native.execute("comp.new", json!({"width":320,"height":180,"duration":4,"frameRate":30})).unwrap();
    let comp = native.state.active_comp.unwrap();
    let layer = native.execute("layer.newNull", json!({})).unwrap()["layer"].as_u64().unwrap();
    for (time, value) in [(0, [0, 0, 0]), (2, [200, 100, 0])] {
        native.execute("prop.addKey", json!({"layer":layer,"path":"transform/position","time":time,"value":value})).unwrap();
    }
    let pr = std::sync::Arc::make_mut(&mut native.project)
        .comp_mut(comp)
        .unwrap()
        .layer_mut(ec::project::LayerId(layer))
        .unwrap()
        .props
        .prop_mut("transform/position")
        .unwrap();
    pr.keys[0].spatial_auto = false;
    pr.keys[0].spatial_out = [80.0, -100.0, 0.0];
    pr.keys[0].continuous = true;
    pr.keys[0].label = 3;
    let expected = ec::keyframe::velocity(&pr.keys, ec::time::Tick::from_seconds_f64(1.0), true);
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let placed = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*native.project,"comp":comp.0})).unwrap();
    let state = podcast_graphics::motion_properties(&s, ItemId(placed["item"].as_u64().unwrap()), Tick::ZERO).unwrap();
    let position = state["layers"][0]["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/position").unwrap();
    assert_eq!(position["spatial"], true);
    assert_eq!(position["keys"][0]["nativeKey"]["label"], 3);
    assert_eq!(position["keys"][0]["temporalContinuous"], true);
    assert_eq!(position["keys"][0]["inSpatial"], json!([0.0, 0.0, 0.0]));
    let sample = position["graphSamples"].as_array().unwrap().iter().find(|p| p["time"] == Tick::from_seconds_f64(1.0).0).unwrap();
    assert_eq!(sample["velocity"], json!(expected));
    let magnitude = expected.iter().map(|v| v * v).sum::<f64>().sqrt();
    assert_eq!(sample["speed"], magnitude);
}

#[test]
fn graph_key_drag_retains_exact_ticks_without_changing_legacy_seconds() {
    let (mut s, item, _, top) = layered_graphic();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/opacity","time":0,"value":0}},
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/opacity","time":2,"value":100}},
            {"id":"keys.set","params":{"layer":top,"path":"transform/opacity","timeTicks":0,"newTimeTicks":1234567}}
        ]}),
    )
    .unwrap();
    let query = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = query["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap();
    let prop = layer["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/opacity").unwrap();
    assert_eq!(prop["keys"][0]["time"], 1234567);
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"keys.select","params":{"keys":[{"layer":top,"path":"transform/opacity","timeTicks":1234567}]}},
            {"id":"keys.interpolation","params":{"interpolation":"hold"}}
        ]}),
    )
    .unwrap();
    let queried = s.execute("podcast.graphic.motionProperties", json!({"item":item.0,"timeTicks":1234567})).unwrap();
    assert_eq!(queried["comp"], query["comp"]);
    let before = s.project.clone();
    assert!(
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[
                {"id":"keys.set","params":{"layer":top,"path":"transform/opacity","timeTicks":"invalid","newTimeTicks":1}}
            ]})
        )
        .is_err()
    );
    assert_eq!(s.project, before);
}

#[test]
fn graph_selected_keys_transform_reverse_and_undo_in_one_native_batch() {
    let (mut s, item, _, top) = layered_graphic();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/opacity","time":0,"value":10}},
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/opacity","time":2,"value":90}}
        ]}),
    )
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"keys.select","params":{"keys":[
                {"layer":top,"path":"transform/opacity","timeTicks":0},
                {"layer":top,"path":"transform/opacity","timeTicks":508032000000i64}
            ]}},
            {"id":"keys.transform","params":{"valueScale":0.5,"valueOffset":5}},
            {"id":"keys.timeReverse","params":{}}
        ]}),
    )
    .unwrap();
    let state = s.execute("podcast.graphic.motionProperties", json!({"item":item.0})).unwrap();
    let layer = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap();
    let opacity = layer["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/opacity").unwrap();
    assert_eq!(opacity["keys"][0]["value"], 50.0);
    assert_eq!(opacity["keys"][1]["value"], 10.0);
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn exponential_scale_bakes_ae_half_frame_keys_in_one_undo() {
    let (mut s, item, _, top) = layered_graphic();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/scale","time":0,"value":[100,100]}},
            {"id":"prop.addKey","params":{"layer":top,"path":"transform/scale","time":1,"value":[400,400]}}
        ]}),
    )
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.select","params":{"layer":top,"path":"transform/scale","selectKeys":true}},
            {"id":"keys.exponentialScale","params":{}}
        ]}),
    )
    .unwrap();
    let state = s.execute("podcast.graphic.motionProperties", json!({"item":item.0})).unwrap();
    let layer = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == top).unwrap();
    let scale = layer["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/scale").unwrap();
    let keys = scale["keys"].as_array().unwrap();
    // The reference motion graphics app 22.6: one key per half frame (30 fps comp), geometric (200 % halfway from 100 to 400).
    assert_eq!(keys.len(), 61);
    let mid = &keys[keys.len() / 2]["value"];
    assert!((mid[0].as_f64().unwrap() - 200.0).abs() < 1e-6, "{mid}");
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn mode_links_reject_invalid_references_atomically_and_undo_mattes() {
    let (mut s, item, bottom, top) = layered_graphic();
    let command = |id: &str, params| json!({"item":item.0,"commands":[{"id":id,"params":params}]});
    let before = s.project.clone();
    let history = s.history.undo.len();
    for (id, params) in [
        ("layer.setParent", json!({"layers":[top],"parent":top})),
        ("layer.setParent", json!({"layers":[top],"parent":999999})),
        ("layer.setTrackMatte", json!({"layer":top,"matte":top})),
        ("layer.setTrackMatte", json!({"layer":top,"matte":999999})),
        ("layer.setTrackMatte", json!({"layer":top,"matte":bottom,"kind":"typo"})),
    ] {
        assert!(s.execute("podcast.graphic.command", command(id, params)).is_err(), "{id}");
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
    s.execute("podcast.graphic.command", command("layer.setTrackMatte", json!({"layer":top,"matte":bottom,"kind":"alphaInverted"}))).unwrap();
    let matted = s.project.clone();
    assert_eq!(center_pixel(&s, item)[3], 0, "opaque matte removes inverted fill");
    let history = s.history.undo.len();
    assert!(s.execute("podcast.graphic.command", command("layer.setTrackMatte", json!({"layer":bottom,"matte":top}))).is_err());
    assert_eq!(s.project, matted, "cycle failure preserves source visibility and existing link");
    assert_eq!(s.history.undo.len(), history);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project, before);
    assert_eq!(center_pixel(&s, item), [255, 0, 0, 255]);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(s.project, matted);
}

#[test]
fn parent_link_preserves_supported_position_and_shared_undo() {
    let (mut s, item, bottom, top) = layered_graphic();
    let command = |id: &str, params| json!({"item":item.0,"timeTicks":Tick::from_seconds_f64(1.0).0,"commands":[{"id":id,"params":params}]});
    for (id, params) in [
        ("prop.set", json!({"layer":top,"path":"transform/scale","value":[20,30,100]})),
        ("prop.set", json!({"layer":top,"path":"transform/position","value":[110,75,0]})),
        ("prop.set", json!({"layer":bottom,"path":"transform/opacity","value":0})),
        ("prop.addKey", json!({"layer":bottom,"path":"transform/position","time":0,"value":[160,90,0]})),
        ("prop.addKey", json!({"layer":bottom,"path":"transform/position","time":2,"value":[280,130,0]})),
    ] {
        s.execute("podcast.graphic.command", command(id, params)).unwrap();
    }
    let frame = |session: &Session| session.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(1.0))).unwrap().to_rgba8();
    let before = s.project.clone();
    let pixels = frame(&s);
    let history = s.history.undo.len();
    s.execute("podcast.graphic.command", command("layer.setParent", json!({"layers":[top],"parent":bottom}))).unwrap();
    assert_eq!(frame(&s), pixels, "all pixels retain their location at keyed-parent CTI; parent opacity is not inherited");
    assert_eq!(s.history.undo.len(), history + 1);
    let linked = s.project.clone();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project, before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(s.project, linked);
    assert_eq!(frame(&s), pixels);
    let mut reopened = Session::default();
    reopened.project = std::sync::Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(frame(&reopened), pixels, "parent relationships and compensated keys survive save/reopen");
    s.execute("podcast.graphic.command", command("layer.setParent", json!({"layers":[top],"parent":null}))).unwrap();
    s.execute("podcast.graphic.command", command("prop.set", json!({"layer":bottom,"path":"transform/scale","value":[0,100,100]}))).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    assert!(s.execute("podcast.graphic.command", command("layer.setParent", json!({"layers":[top],"parent":bottom}))).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn parent_compensation_rejects_nonuniform_parent_without_changing_history() {
    let (mut s, item, bottom, top) = layered_graphic();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.set","params":{"layer":bottom,"path":"transform/scale","value":[200,100,100]}}
        ]}),
    )
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let err = s
        .execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[
                {"id":"layer.setParent","params":{"layers":[top],"parent":bottom}}
            ]}),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("uniformly scaled"), "{err}");
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"layer.setParent","params":{"layers":[top],"parent":bottom,"compensate":false}}
        ]}),
    )
    .unwrap();
}

#[test]
fn matte_channel_changes_preserve_restored_source_visibility() {
    let (mut s, item, bottom, top) = layered_graphic();
    let command = |id: &str, params| json!({"item":item.0,"commands":[{"id":id,"params":params}]});
    s.execute("podcast.graphic.command", command("layer.setTrackMatte", json!({"layer":top,"matte":bottom,"kind":"alpha"}))).unwrap();
    s.execute("podcast.graphic.command", command("layer.setSwitch", json!({"layers":[bottom],"switch":"video","value":true}))).unwrap();
    for kind in ["alphaInverted", "lumaInverted", "luma"] {
        s.execute("podcast.graphic.command", command("layer.setTrackMatte", json!({"layer":top,"matte":bottom,"kind":kind}))).unwrap();
        let state = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
        let source = state["layers"].as_array().unwrap().iter().find(|layer| layer["id"] == bottom).unwrap();
        assert_eq!(source["layerState"]["switches"]["video"], true, "{kind}");
    }
}

/// KF-017 / IO-028 / SHP-039 through the embedded graphic commands: The reference motion graphics app Keyframe Data
/// text pastes as keys and copies back; a copied mask path pastes into Position as a motion path.
#[test]
fn keyframe_data_text_and_path_to_position_paste() {
    let (mut s, item, bottom, top) = layered_graphic();
    let text = "Adobe After Effects 8.0 Keyframe Data\n\n\tUnits Per Second\t30\n\tSource Width\t320\n\tSource Height\t180\n\n\
Transform\tPosition\n\tFrame\tX pixels\tY pixels\tZ pixels\t\n\t0\t10\t20\t0\t\n\t15\t30\t40\t0\t\n\nEnd of Keyframe Data\n";
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"keys.pasteData","params":{"layer":top,"text":text,"time":1}}]})).unwrap();
    let keys = |s: &Session, layer: u64| {
        let state = podcast_graphics::motion_properties(s, item, Tick::ZERO).unwrap();
        let l = state["layers"].as_array().unwrap().iter().find(|l| l["id"] == layer).unwrap().clone();
        l["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/position").unwrap()["keys"].as_array().unwrap().clone()
    };
    let k = keys(&s, top);
    assert_eq!(k.len(), 2);
    assert_eq!(k[1]["value"][0], 30.0);
    let out = s
        .execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[{"id":"keys.selectAll","params":{"layers":[top]}},{"id":"keys.copyData","params":{}}]}),
        )
        .unwrap();
    assert!(out.to_string().contains("Transform\\tPosition"), "{out}");

    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"mask.new","params":{"layer":bottom,"vertices":[[0,0],[100,0],[100,50]],"closed":false}},
            {"id":"prop.addKey","params":{"layer":bottom,"path":"masks/1/path","time":0}},
            {"id":"keys.select","params":{"keys":[{"layer":bottom,"path":"masks/1/path","timeTicks":0}]}},
            {"id":"keys.copy","params":{}},
            {"id":"keys.paste","params":{"layers":[bottom],"path":"transform/position","timeTicks":0}}
        ]}),
    )
    .unwrap();
    let k = keys(&s, bottom);
    assert_eq!(k.len(), 3, "{k:?}");
    assert_eq!(k[2]["value"][0], 100.0);
    assert_eq!(k[2]["time"], ec::time::Tick::from_seconds_f64(2.0).0);
}
