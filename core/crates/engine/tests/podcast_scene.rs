use assembly_engine::{Session, podcast_graphics};
use assembly_media::FrameRequest;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};
use std::sync::Arc;
fn scene() -> Value {
    json!({"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{"format":"original-canvas-scene-v1","overlay":{"id":"episode-title","element":"title_card"}},"layers":[
    {"key":"plate","name":"Brand plate","kind":"rect","rect":[420,180],"position":[320,200],"fill":[0.1,0.2,0.3,0.94]},
    {"key":"accent","name":"Accent path","kind":"path","path":{"vertices":[[110,110],[530,110],[530,115],[110,115]],"in_tangents":[[0,0],[0,0],[0,0],[0,0]],"out_tangents":[[0,0],[0,0],[0,0],[0,0]],"closed":true},"fill":[0.3,0.9,0.7,1]},
    {"key":"quote/word/0","name":"Quote word 1","kind":"text","text":"Listen","font":"Inter","style":"Bold","size":38,"position":[140,180],"fill":[1,1,1,1],"keys":[{"path":"transform/opacity","time":0,"value":0,"hold":true},{"path":"transform/opacity","time":0.5,"value":100,"hold":true}]},
    {"key":"quote/word/1","name":"Quote word 2","kind":"text","text":"closely","font":"Inter","style":"Bold","size":38,"position":[280,180],"fill":[1,1,1,1],"keys":[{"path":"transform/opacity","time":0,"value":0,"hold":true},{"path":"transform/opacity","time":1.5,"value":100,"hold":true}]}
    ]})
}
fn fixture() -> (Session, ItemId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    let v = s.execute("podcast.graphic.importScene", json!({"scene":scene(),"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()))
}
fn pixels(s: &Session, item: ItemId, t: f64) -> Vec<u8> {
    s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap().to_rgba8()
}
#[test]
fn original_scene_individual_edits_preview_export_undo_reopen_and_regeneration_guard() {
    let (mut s, item) = fixture();
    let original = pixels(&s, item, 2.0);
    assert_ne!(pixels(&s, item, 0.2), pixels(&s, item, 1.0));
    assert_ne!(pixels(&s, item, 1.0), original);
    let info = podcast_graphics::describe(&s, item).unwrap();
    let word = info["generation"]["layers"]["quote/word/1"].as_u64().unwrap();
    assert_eq!(info["generation"]["revision"], 1);
    assert_eq!(info["layers"].as_array().unwrap().len(), 4);
    let old_provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    s.execute("podcast.graphic.command",json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"layer.setText","params":{"layer":word,"text":"carefully","fill":"#FF5500"}},{"id":"prop.addKey","params":{"layer":word,"path":"transform/position","time":2,"value":[240,230,0]}}]})).unwrap();
    let edited = pixels(&s, item, 2.0);
    assert_ne!(edited, original);
    use assembly_render::SourceProvider;
    assert_eq!(old_provider.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(2.0))).unwrap().to_rgba8(), original);
    let export = s.media.full_res_provider(s.project.clone(), s.services.clone());
    assert_eq!(export.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(2.0))).unwrap().to_rgba8(), edited);
    let info = podcast_graphics::describe(&s, item).unwrap();
    assert_eq!(info["generation"]["manualEdited"], true);
    assert_eq!(info["generation"]["overrides"], json!(["quote/word/1"]));
    assert_eq!(info["generation"]["revision"], 2);
    let saved = s.project.clone();
    for params in [json!({"scene":scene(),"item":item.0}), json!({"scene":scene(),"item":item.0,"expectedRevision":1,"discardManualEdits":true})] {
        assert!(s.execute("podcast.graphic.importScene", params).is_err());
        assert_eq!(s.project, saved);
    }
    assert!(
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"layer.setText","params":{"layer":word,"text":"stale"}}]})
        )
        .is_err()
    );
    assert_eq!(s.project, saved);
    s.undo().unwrap();
    assert_eq!(pixels(&s, item, 2.0), original);
    s.redo().unwrap();
    assert_eq!(pixels(&s, item, 2.0), edited);
    let mut reopen = Session::default();
    reopen.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(pixels(&reopen, item, 2.0), edited);
    assert_eq!(podcast_graphics::describe(&reopen, item).unwrap()["generation"], info["generation"]);
    let mut update = scene();
    update["layers"][2]["text"] = json!("Hear");
    update["layers"][3]["text"] = json!("again");
    let merged = s.execute("podcast.graphic.importScene", json!({"scene":update,"item":item.0,"expectedRevision":2})).unwrap();
    assert_eq!(merged["regenerated"], true);
    assert!(!merged["conflicts"].as_array().unwrap().is_empty());
    let merged_info = podcast_graphics::describe(&s, item).unwrap();
    let layers = merged_info["layers"].as_array().unwrap();
    assert_eq!(layers.iter().find(|l| l["id"] == word).unwrap()["text"], "carefully");
    assert!(layers.iter().any(|l| l["text"] == "Hear"));
    assert_ne!(pixels(&s, item, 2.0), edited);
    s.undo().unwrap();
    assert_eq!(pixels(&s, item, 2.0), edited);
    s.redo().unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["layers"], merged_info["layers"]);
    let mut reopened_again = Session::default();
    reopened_again.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(pixels(&reopened_again, item, 2.0), pixels(&s, item, 2.0));
    s.execute("podcast.graphic.importScene", json!({"scene":scene(),"item":item.0,"expectedRevision":3,"discardManualEdits":true})).unwrap();
    assert_eq!(pixels(&s, item, 2.0), original);
    s.undo().unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["layers"], merged_info["layers"]);
}
#[test]
fn scene_invalid_input_and_expression_import_are_atomic() {
    let (mut s, item) = fixture();
    let before = s.project.clone();
    for mutate in 0..7 {
        let mut value = scene();
        match mutate {
            0 => value["width"] = json!(100000),
            1 => value["layers"][0]["rect"] = json!([-1, 5]),
            2 => value["layers"][1]["path"]["in_tangents"] = json!([]),
            3 => value["layers"][2]["keys"][0]["time"] = json!(-1),
            4 => value["layers"][2]["key"] = json!("plate"),
            5 => value["layers"][0]["kind"] = json!("expression"),
            _ => value["layers"][2]["keys"][0]["value"] = json!([]),
        };
        assert!(s.execute("podcast.graphic.importScene", json!({"scene":value})).is_err());
        assert_eq!(s.project, before);
    }
    let info = podcast_graphics::describe(&s, item).unwrap();
    let mut composition: assembly_motion_engine::project::Project = serde_json::from_value(info["composition"].clone()).unwrap();
    let root = assembly_motion_engine::project::ItemId(info["comp"].as_u64().unwrap());
    composition.comp_mut(root).unwrap().layers[0].props.prop_mut("transform/opacity").unwrap().expr =
        Some(assembly_motion_engine::project::Expression { text: "1".repeat(64 * 1024 + 1), enabled: true });
    let err = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":composition,"comp":root.0})).unwrap_err().to_string();
    assert!(err.contains("64 KB"), "{err}");
    assert_eq!(s.project, before);
}
#[test]
fn captured_canvas_shadow_and_path_render() {
    let mut v = scene();
    v["layers"][0]["shadow"] = json!({"color":[0,0,0,0.45],"blur":12,"offset":[0,4]});
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let a = s.execute("podcast.graphic.importScene", json!({"scene":v})).unwrap();
    assert!(pixels(&s, ItemId(a["item"].as_u64().unwrap()), 2.0).chunks_exact(4).any(|p| p[3] > 0));
}

#[test]
fn generated_shape_alpha_uses_native_fill_opacity() {
    let mut v = scene();
    v["layers"] = json!([{"key":"veil","name":"Quarter-opacity veil","kind":"rect","rect":[640,360],
        "position":[320,180],"fill":[1.0,0.0,0.0,0.25]}]);
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":v})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    let alpha = pixels(&s, item, 1.0)[(180 * 640 + 320) * 4 + 3];
    assert!((60..=70).contains(&alpha), "expected 25% fill opacity, got {alpha}");
}

#[test]
fn original_browser_font_aliases_resolve_to_the_exact_bundled_faces() {
    let mut scene = scene();
    scene["layers"][2]["font"] = json!("Space Grotesk");
    scene["layers"][2]["style"] = json!("Bold");
    scene["layers"][3]["font"] = json!("DM Sans");
    scene["layers"][3]["style"] = json!("Medium");
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":scene})).unwrap();
    let g = s.project.podcast_graphics.get(&ItemId(added["item"].as_u64().unwrap())).unwrap();
    let p: assembly_motion_engine::project::Project = serde_json::from_str(&g.project).unwrap();
    let fonts: Vec<_> = p
        .comps()
        .flat_map(|(_, c)| c.layers.iter())
        .filter_map(|l| l.props.prop("text/sourceText"))
        .filter_map(|p| p.value.as_text())
        .map(|d| {
            assert!(!assembly_motion_engine::text::fonts::resolve(&d.font, &d.style).missing, "{} must not fall back", d.font);
            d.font.as_str()
        })
        .collect();
    assert!(fonts.contains(&"SpaceGroteskLight-Bold"));
    assert!(fonts.contains(&"DMSans9pt-Medium"));
}

#[test]
fn regeneration_preserves_layer_order_deletions_and_new_generated_layers() {
    let (mut s, item) = fixture();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let accent = info["generation"]["layers"]["accent"].as_u64().unwrap();
    let original_ids: Vec<u64> = info["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect();
    s.execute("podcast.graphic.command", json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"edit.clear","params":{"layers":[accent]}}]})).unwrap();
    let mut update = scene();
    update["layers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"key":"new-tag","name":"New tag","kind":"text","text":"Fresh","font":"Inter","size":22,"position":[100,80]}));
    let result = s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":update})).unwrap();
    assert!(result["preserved"].as_array().unwrap().iter().any(|p| p == "layers/accent"));
    let info = podcast_graphics::describe(&s, item).unwrap();
    let ids: Vec<u64> = info["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect();
    assert_eq!(&ids[..3], &original_ids.iter().copied().filter(|id| *id != accent).collect::<Vec<_>>()[..]);
    assert_eq!(info["generation"]["overrides"], json!(["accent"]));
    assert!(info["layers"].as_array().unwrap().iter().any(|l| l["text"] == "Fresh"));
    assert!(info["generation"].get("baseline").is_none());
    s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":3,"scene":scene()})).unwrap();
    s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":4,"scene":scene()})).unwrap();
    let info = podcast_graphics::describe(&s, item).unwrap();
    assert!(!info["layers"].as_array().unwrap().iter().any(|l| l["id"] == accent));
    assert_eq!(info["generation"]["overrides"], json!(["accent"]));
}

#[test]
fn regeneration_keeps_keyframes_in_time_order() {
    let (mut s, item) = fixture();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let word = info["generation"]["layers"]["quote/word/0"].as_u64().unwrap();
    s.execute("podcast.graphic.command", json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"prop.addKey","params":{"layer":word,"path":"transform/opacity","time":0.0333333333,"value":60}}]})).unwrap();
    let mut update = scene();
    update["layers"][2]["keys"].as_array_mut().unwrap().push(json!({"path":"transform/opacity","time":0.0666666667,"value":80}));
    s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":update})).unwrap();
    let graphic = s.project.podcast_graphics.get(&item).unwrap();
    let project: assembly_motion_engine::project::Project = serde_json::from_str(&graphic.project).unwrap();
    let layer = project.comp(assembly_motion_engine::project::ItemId(graphic.comp)).unwrap().layer(assembly_motion_engine::project::LayerId(word)).unwrap();
    let times: Vec<f64> = layer.props.prop("transform/opacity").unwrap().keys.iter().map(|k| k.time.seconds()).collect();
    assert!(times.windows(2).all(|w| w[0] < w[1]), "keyframes must remain chronological: {times:?}");
    assert!(times.len() >= 4);
}

#[test]
fn regeneration_keeps_manually_added_layer_in_its_stack_position() {
    let (mut s, item) = fixture();
    let result = s.execute("podcast.graphic.command", json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"layer.newText","params":{"name":"Editor note","text":"Manual","font":"Inter","size":20,"position":[80,80]}}]})).unwrap();
    let manual = result["results"][0]["layer"].as_u64().unwrap();
    let before = podcast_graphics::describe(&s, item).unwrap();
    let before_ids: Vec<u64> = before["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect();
    let mut update = scene();
    update["layers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"key":"new-tag","name":"New tag","kind":"text","text":"Fresh","font":"Inter","size":22,"position":[100,80]}));
    let merged = s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":update})).unwrap();
    let after = podcast_graphics::describe(&s, item).unwrap();
    let after_ids: Vec<u64> = after["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect();
    assert_eq!(&after_ids[..before_ids.len()], before_ids);
    assert_eq!(after["layers"].as_array().unwrap().iter().find(|l| l["id"] == manual).unwrap()["text"], "Manual");
    assert!(merged["preserved"].as_array().unwrap().iter().any(|p| p == &format!("manual/{manual}")));
    assert_eq!(after["generation"]["manualEdited"], true);
}

#[test]
fn edited_legacy_scene_without_baseline_requires_explicit_discard() {
    let (mut s, item) = fixture();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let word = info["generation"]["layers"]["quote/word/0"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"layer.setText","params":{"layer":word,"text":"Manual"}}]}),
    )
    .unwrap();
    let graphic = Arc::make_mut(&mut s.project).podcast_graphics.get_mut(&item).unwrap();
    let mut legacy: Value = serde_json::from_str(&graphic.project).unwrap();
    legacy["_assemblyScene"].as_object_mut().unwrap().remove("baseline");
    legacy["_assemblyScene"]["version"] = json!(1);
    graphic.project = serde_json::to_string(&legacy).unwrap().into();
    let before = s.project.clone();
    let err = s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":scene()})).unwrap_err().to_string();
    assert!(err.contains("no generated baseline"), "{err}");
    assert_eq!(s.project, before);
    s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":scene(),"discardManualEdits":true})).unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["generation"]["manualEdited"], false);
}

#[test]
fn regeneration_rejects_missing_manual_track_matte_atomically() {
    let (mut s, item) = fixture();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let accent = info["generation"]["layers"]["accent"].as_u64().unwrap();
    let plate = info["generation"]["layers"]["plate"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[
            {"id":"layer.setTrackMatte","params":{"layer":plate,"matte":accent,"kind":"alpha"}},
            {"id":"layer.setSwitch","params":{"layers":[accent],"switch":"video","value":true}}
        ]}),
    )
    .unwrap();
    let before = s.project.clone();
    let mut update = scene();
    update["layers"].as_array_mut().unwrap().retain(|l| l["key"] != "accent");
    let err = s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":update})).unwrap_err().to_string();
    assert!(err.contains("missing track matte"), "{err}");
    assert_eq!(s.project, before);
}

#[test]
fn regeneration_reports_kind_change_conflict_and_preserves_edited_layer() {
    let (mut s, item) = fixture();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let plate = info["generation"]["layers"]["plate"].as_u64().unwrap();
    let old_kind = info["layers"].as_array().unwrap().iter().find(|l| l["id"] == plate).unwrap()["kind"].clone();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"prop.set","params":{"layer":plate,"path":"transform/position","value":[250,180,0]}}]}),
    )
    .unwrap();
    let mut update = scene();
    update["layers"][0]["kind"] = json!("text");
    update["layers"][0]["text"] = json!("Replacement");
    update["layers"][0]["font"] = json!("Inter");
    update["layers"][0]["size"] = json!(24);
    update["layers"][2]["text"] = json!("Updated elsewhere");
    let result = s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":update})).unwrap();
    assert!(result["conflicts"].as_array().unwrap().iter().any(|p| p == "layers/plate"));
    let info = podcast_graphics::describe(&s, item).unwrap();
    let layer = info["layers"].as_array().unwrap().iter().find(|l| l["id"] == plate).unwrap();
    assert_eq!(layer["kind"], old_kind);
    assert_eq!(layer["position"], json!([250.0, 180.0, 0.0]));
    assert!(info["layers"].as_array().unwrap().iter().any(|l| l["text"] == "Updated elsewhere"));
}

#[test]
fn regeneration_reports_requested_layer_reorder_without_moving_existing_layers() {
    let (mut s, item) = fixture();
    let before = podcast_graphics::describe(&s, item).unwrap();
    let before_ids: Vec<u64> = before["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect();
    let mut update = scene();
    update["layers"].as_array_mut().unwrap().reverse();
    let result = s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":1,"scene":update})).unwrap();
    assert!(result["conflicts"].as_array().unwrap().iter().any(|p| p == "layerOrder"));
    let after = podcast_graphics::describe(&s, item).unwrap();
    let after_ids: Vec<u64> = after["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect();
    assert_eq!(after_ids, before_ids);
}

#[test]
fn generated_shape_fill_keys_animate_color_and_alpha_without_duplicate_layers() {
    let mut v = scene();
    v["layers"] = json!([{"key":"progress","name":"Chapter progress","kind":"rect","rect":[640,360],"position":[320,180],"fill":[1,0,0,0.25],"keys":[
        {"path":"paint/fillColor","time":0,"value":[1,0,0,1],"hold":true},
        {"path":"paint/fillOpacity","time":0,"value":25,"hold":true},
        {"path":"paint/fillColor","time":1,"value":[0,0,1,1],"hold":true},
        {"path":"paint/fillOpacity","time":1,"value":100,"hold":true}
    ]}]);
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":v})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    let sample = |time| {
        let data = pixels(&s, item, time);
        data[(180 * 640 + 320) * 4..(180 * 640 + 320) * 4 + 4].to_vec()
    };
    let before = sample(0.5);
    let after = sample(1.5);
    assert!(before[0] > before[2] && (60..=70).contains(&before[3]));
    assert!(after[2] > after[0] && after[3] > 250);
    let info = podcast_graphics::describe(&s, item).unwrap();
    assert_eq!(info["layers"].as_array().unwrap().len(), 1);
    let baseline = s.project.clone();
    v["layers"][0]["fill"] = Value::Null;
    assert!(s.execute("podcast.graphic.importScene", json!({"scene":v})).is_err());
    assert_eq!(s.project, baseline);
}

#[test]
fn version_two_regeneration_keeps_manual_text_and_rebinds_matte_ids_after_save_reopen() {
    let mut v = json!({"version":2,"width":640,"height":360,"fps":60,"duration":2,"source":{},"layers":[
        {"key":"card","name":"Card","kind":"group","three_d":true,"transform":{"position":[320,180,0],"anchor":[50,50,0],"scale":[90,110,100],"rotationY":20}},
        {"key":"year","name":"Year","kind":"text","text":"2026","font":"Poppins","style":"Bold","size":80,"parent":"card","tracking":20,"kerning":"optical","matte":{"layer":"wipe","kind":"alpha"}},
        {"key":"wipe","name":"Reveal","kind":"rect","rect":[640,360],"position":[320,180],"fill":[1,1,1,1],"keys":[
            {"path":"transform/position","frame":22,"value":[320,180,0],"easing":{"out":{"speed":0,"influence":50}}},
            {"path":"transform/position","frame":65,"value":[320,100,0],"easing":{"in":{"speed":0,"influence":50}}}
        ]}
    ]});
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":60})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":v})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    let before = podcast_graphics::describe(&s, item).unwrap();
    let year = before["generation"]["layers"]["year"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"layer.setText","params":{"layer":year,"text":"Manual year"}}]}),
    )
    .unwrap();
    // Introducing a new layer before the old ones deliberately shifts incoming native IDs.
    v["layers"].as_array_mut().unwrap().insert(0, json!({"key":"new","name":"New","kind":"group"}));
    v["layers"][2]["text"] = json!("Generated year");
    v["layers"][1]["transform"]["rotationY"] = json!(35);
    s.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":2,"scene":v})).unwrap();
    let g = s.project.podcast_graphics.get(&item).unwrap();
    let native: assembly_motion_engine::project::Project = serde_json::from_str(&g.project).unwrap();
    let comp = native.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let wipe = info["generation"]["layers"]["wipe"].as_u64().unwrap();
    let year_layer = comp.layer(assembly_motion_engine::project::LayerId(year)).unwrap();
    assert_eq!(year_layer.track_matte.unwrap().layer.0, wipe);
    assert_eq!(year_layer.props.prop("text/sourceText").unwrap().value.as_text().unwrap().text, "Manual year");
    let mut reopened = Session::default();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(podcast_graphics::describe(&reopened, item).unwrap()["layers"], info["layers"]);
    s.undo().unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["generation"]["revision"], 2);
    s.redo().unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["layers"], info["layers"]);
}
/// A generated graphic is stored as `Project::to_file_json` output (with `savedBy`, checked to
/// read back) plus the `_assemblyScene` provenance key, on creation, edit and regeneration.
#[test]
fn generated_graphic_text_is_file_json_plus_provenance() {
    let (mut s, item) = fixture();
    let check = |s: &Session| {
        let text = &s.project.podcast_graphics[&item].project;
        let v: Value = serde_json::from_str(text).unwrap();
        assert!(v["savedBy"].is_string(), "{v}");
        assert!(v["_assemblyScene"].is_object());
        assembly_motion_engine::project::Project::from_json(text).unwrap();
    };
    check(&s);
    let word = podcast_graphics::describe(&s, item).unwrap()["generation"]["layers"]["quote/word/1"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[{"id":"layer.setText","params":{"layer":word,"text":"carefully"}}]}),
    )
    .unwrap();
    check(&s);
    let mut update = scene();
    update["layers"][2]["text"] = json!("Hear");
    s.execute("podcast.graphic.importScene", json!({"scene":update,"item":item.0,"expectedRevision":2})).unwrap();
    check(&s);
}
