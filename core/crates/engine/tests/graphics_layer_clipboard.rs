//! Cross-graphic layer bundles carry native sources, keys and links in one shared Undo.
use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};
use std::sync::Arc;
fn comp(e: &mut ec::Session, name: &str) -> ec::project::ItemId {
    e.execute("comp.new", json!({"name":name,"width":160,"height":90,"frameRate":30,"duration":4})).unwrap();
    e.state.active_comp.unwrap()
}
fn import(s: &mut Session, e: &ec::Session, root: ec::project::ItemId) -> ItemId {
    ItemId(
        assembly_engine::podcast_composition::import_composition(s, &json!({"project":&*e.project,"comp":root.0,"time":0})).unwrap()["item"].as_u64().unwrap(),
    )
}
fn fixture() -> (Session, ItemId, ItemId, Vec<u64>) {
    let mut e = ec::Session::new();
    let child = comp(&mut e, "Child");
    let red =
        e.execute("layer.newSolid", json!({"name":"Red","width":30,"height":20,"color":"#FF0000","position":[40,45]})).unwrap()["layer"].as_u64().unwrap();
    e.execute("prop.addKey", json!({"layer":red,"path":"transform/rotation","time":0,"value":0})).unwrap();
    e.execute("prop.addKey", json!({"layer":red,"path":"transform/rotation","time":1,"value":30})).unwrap();
    let green = e.execute("layer.newShape", json!({"name":"Green","kind":"rect","size":[24,18],"position":[120,45],"fill":"#00FF00"})).unwrap()["layer"]
        .as_u64()
        .unwrap();
    e.execute("layer.setParent", json!({"layers":[green],"parent":red})).unwrap();
    let root = comp(&mut e, "Source");
    let child_layer = e.execute("layer.addItem", json!({"item":child.0})).unwrap()["layer"].as_u64().unwrap();
    let parent = e.execute("layer.newNull", json!({"name":"Parent"})).unwrap()["layer"].as_u64().unwrap();
    e.execute("layer.setParent", json!({"layers":[child_layer],"parent":parent})).unwrap();
    e.execute("layer.newShape", json!({"name":"Do not copy","kind":"rect","size":[8,8],"position":[80,10],"fill":"#0000FF"})).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":160,"height":90,"fps":30,"video":2,"audio":1})).unwrap();
    let source = import(&mut s, &e, root);
    let mut blank = ec::Session::new();
    let target_root = comp(&mut blank, "Destination");
    let target = import(&mut s, &blank, target_root);
    (s, source, target, vec![child_layer, parent])
}
fn copy(s: &mut Session, item: ItemId, layers: &[u64]) -> Value {
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"edit.copy","params":{"layers":layers}}]})).unwrap()["layerClipboard"].clone()
}
fn paste(s: &mut Session, item: ItemId, payload: Value) -> assembly_engine::Result<Value> {
    s.execute("podcast.graphic.command", json!({"item":item.0,"layerClipboard":payload,"commands":[{"id":"edit.paste","params":{}}]}))
}
fn pixels(s: &Session, item: ItemId, time: f64) -> Vec<u8> {
    s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(time))).unwrap().to_rgba8()
}
fn native(s: &Session, item: ItemId) -> ec::project::Project {
    serde_json::from_str(&s.project.podcast_graphics.get(&item).unwrap().project).unwrap()
}
#[test]
fn portable_layers_preserve_dependencies_keys_links_rendering_history_and_reopen() {
    let (mut s, source, target, layers) = fixture();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let payload = copy(&mut s, source, &layers);
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history, "Copy is read-only");
    let result = paste(&mut s, target, payload.clone()).unwrap();
    assert_eq!(result["selectedLayers"].as_array().unwrap().len(), 2);
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(s.project.podcast_graphics.get(&source), before.podcast_graphics.get(&source));
    let dest = native(&s, target);
    let root = dest.comp(ec::project::ItemId(s.project.podcast_graphics.get(&target).unwrap().comp)).unwrap();
    assert_eq!(root.layers.len(), 2, "Do not paste the entire owning graphic");
    let child = root.layers.iter().find(|l| matches!(l.source, ec::project::LayerSource::Comp { .. })).unwrap();
    assert!(root.layer(child.parent.unwrap()).is_some());
    let nested = dest.comp(child.source.item().unwrap()).unwrap();
    assert_eq!(nested.layers.len(), 2);
    assert!(nested.layers.iter().any(|l| l.parent.is_some()));
    assert!(nested.layers.iter().any(|l| l.props.prop("transform/rotation").unwrap().keys.len() == 2));
    let all_ids = |p: &ec::project::Project| p.comps().flat_map(|(_, c)| c.layers.iter().map(|l| l.id.0)).collect::<Vec<_>>();
    let ids = all_ids(&dest);
    let unique = ids.iter().copied().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), unique.len(), "All copied dependencies must receive independent destination IDs");
    assert!(ids.iter().all(|id| *id != s.project.podcast_graphics.get(&target).unwrap().comp));
    let rendered = pixels(&s, target, 1.0);
    assert!(rendered.chunks_exact(4).any(|p| p[0] > 100 && p[3] > 100));
    assert!(rendered.chunks_exact(4).all(|p| p[2] < 100), "Unselected blue layer must stay in source only");
    assert_ne!(rendered, pixels(&s, target, 0.0), "Nested keys must still animate");
    let mut reopened = Session::default();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(pixels(&reopened, target, 1.0), rendered);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(pixels(&s, target, 1.0), rendered);
    // Repeated pastes receive independent native sources and identifiers.
    let count = native(&s, target).items.len();
    paste(&mut s, target, payload).unwrap();
    assert!(native(&s, target).items.len() > count);
}
#[test]
fn cut_is_atomic_one_undo_and_keeps_its_precut_source_bundle() {
    let (mut s, source, target, layers) = fixture();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let result = s
        .execute(
            "podcast.graphic.command",
            json!({"item":source.0,"commands":[
                {"id":"edit.copy","params":{"layers":layers}},{"id":"edit.clear","params":{"layers":layers}}
            ]}),
        )
        .unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(native(&s, source).comp(ec::project::ItemId(s.project.podcast_graphics.get(&source).unwrap().comp)).unwrap().layers.len(), 1);
    paste(&mut s, target, result["layerClipboard"].clone()).unwrap();
    assert!(pixels(&s, target, 1.0).chunks_exact(4).any(|p| p[3] > 100));
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    let bad = s.execute(
        "podcast.graphic.command",
        json!({"item":source.0,"commands":[
            {"id":"edit.copy","params":{"layers":layers}},{"id":"edit.clear","params":{"layers":[999999]}}
        ]}),
    );
    assert!(bad.is_err());
    assert_eq!(s.project, before);
}
fn altered(payload: &Value, edit: impl FnOnce(&mut ec::project::Project)) -> Value {
    let mut result = payload.clone();
    let mut p: ec::project::Project = serde_json::from_value(result["project"].clone()).unwrap();
    edit(&mut p);
    result["project"] = serde_json::to_value(p).unwrap();
    result
}
#[test]
fn malformed_and_unportable_bundles_never_change_project_or_history() {
    let (mut s, source, target, layers) = fixture();
    let payload = copy(&mut s, source, &layers);
    let root = ec::project::ItemId(payload["sourceComp"].as_u64().unwrap());
    let mut future = payload.clone();
    future["version"] = json!(2);
    let mut huge = payload.clone();
    huge["extra"] = json!("x".repeat(16 * 1024 * 1024));
    let mut cases = vec![json!(null), future, huge];
    cases.push(altered(&payload, |p| p.comp_mut(root).unwrap().layers[0].parent = Some(ec::project::LayerId(999999))));
    cases.push(altered(&payload, |p| {
        let c = p.comp_mut(root).unwrap();
        c.layers[1].id = c.layers[0].id;
    }));
    cases.push(altered(&payload, |p| p.next_id = u64::MAX));
    cases.push(altered(&payload, |p| p.comp_mut(root).unwrap().layers[0].stretch = 0.0));
    cases.push(altered(&payload, |p| {
        let c = p.comp_mut(root).unwrap();
        c.layers[0].source = ec::project::LayerSource::Comp { item: root };
    }));
    for invalid in cases {
        let before = s.project.clone();
        let history = s.history.undo.len();
        assert!(paste(&mut s, target, invalid).is_err());
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
    let before = s.project.clone();
    for params in [json!({}), json!({"layers":[]}), json!({"layers":[layers[0]]}), json!({"layers":[layers[0],layers[0]]})] {
        assert!(s.execute("podcast.graphic.command", json!({"item":source.0,"commands":[{"id":"edit.copy","params":params}]})).is_err());
        assert_eq!(s.project, before);
    }
    assert!(
        s.execute("podcast.graphic.command", json!({"item":target.0,"layerClipboard":payload,"commands":[{"id":"edit.paste"},{"id":"edit.clear"}]})).is_err()
    );
    assert_eq!(s.project, before);
}
#[test]
fn work_area_uses_explicit_current_comp_time_and_survives_one_undo() {
    let (mut s, source, _, _) = fixture();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let at = Tick::from_seconds_f64(1.0).0;
    s.execute("podcast.graphic.command", json!({"item":source.0,"timeTicks":at,"commands":[{"id":"comp.workArea","params":{"set":"begin"}}]})).unwrap();
    let p = native(&s, source);
    let root = ec::project::ItemId(s.project.podcast_graphics.get(&source).unwrap().comp);
    assert_eq!(p.comp(root).unwrap().work_area.0.0, at);
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    for params in [json!({"timeTicks":-1}), json!({"timeTicks":i64::MAX}), json!({})] {
        let mut request = params;
        request["item"] = json!(source.0);
        request["commands"] = json!([{"id":"comp.workArea","params":{"set":"end"}}]);
        assert!(s.execute("podcast.graphic.command", request).is_err());
        assert_eq!(s.project, before);
    }
}
#[test]
fn absolute_local_footage_dependencies_render_reopen_and_missing_media_pastes_offline() {
    let (mut s, source, target, layers) = fixture();
    let payload = copy(&mut s, source, &layers);
    let path = std::env::temp_dir().join(format!("assembly-layer-clipboard-{}.png", std::process::id()));
    image::RgbaImage::from_pixel(30, 20, image::Rgba([255, 255, 255, 255])).save(&path).unwrap();
    let portable = altered(&payload, |p| {
        let solid = p.items.iter().find_map(|(id, i)| matches!(i.kind, ec::project::ItemKind::Solid(_)).then_some(*id)).unwrap();
        p.items.get_mut(&solid).unwrap().kind = ec::project::ItemKind::Footage(ec::project::Footage {
            path: path.to_string_lossy().into_owned(),
            width: 30,
            height: 20,
            has_video: true,
            ..Default::default()
        });
        let ids = p.comps().map(|(id, _)| *id).collect::<Vec<_>>();
        for id in ids {
            for l in &mut p.comp_mut(id).unwrap().layers {
                if l.source.item() == Some(solid) {
                    l.source = ec::project::LayerSource::Footage { item: solid };
                }
            }
        }
    });
    paste(&mut s, target, portable.clone()).unwrap();
    let rendered = pixels(&s, target, 1.0);
    assert!(rendered.chunks_exact(4).any(|p| p[0] > 100 && p[1] > 100 && p[2] > 100 && p[3] > 100));
    let mut reopened = Session::default();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(pixels(&reopened, target, 1.0), rendered);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let missing = altered(&portable, |p| {
        for item in p.items.values_mut() {
            if let ec::project::ItemKind::Footage(f) = &mut item.kind {
                f.path = "/definitely-missing-assembly-clipboard.png".into();
            }
        }
    });
    // product decision 2026-11-04: missing footage pastes as offline (its layer draws nothing, the rest of
    // the graphic stays), matching ae_gaps_tests::missing_footage_inside_a_graphic_leaves_the_rest_drawn_and_editable.
    paste(&mut s, target, missing).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("edit.undo", serde_json::json!({})).unwrap();
    assert_eq!(s.project, before);
    let remote = altered(&portable, |p| {
        for item in p.items.values_mut() {
            if let ec::project::ItemKind::Footage(f) = &mut item.kind {
                f.path = "https://invalid.example/image.png".into();
            }
        }
    });
    assert!(paste(&mut s, target, remote).is_err());
    assert_eq!(s.project, before);
    std::fs::remove_file(path).unwrap();
}
#[test]
fn copied_internal_track_matte_is_remapped_and_external_matte_is_rejected() {
    let (mut s, source, target, layers) = fixture();
    let payload = copy(&mut s, source, &layers);
    let portable = altered(&payload, |p| {
        let child = p.comps().find_map(|(id, c)| (c.layers.iter().any(|l| matches!(l.source, ec::project::LayerSource::Solid { .. }))).then_some(*id)).unwrap();
        let c = p.comp_mut(child).unwrap();
        let matte = c.layers[0].id;
        let sample = serde_json::json!({"layer":matte.0,"kind":"AlphaInverted"});
        c.layers[1].track_matte = Some(serde_json::from_value(sample).unwrap());
    });
    paste(&mut s, target, portable.clone()).unwrap();
    let p = native(&s, target);
    let child = p.comps().find_map(|(_, c)| c.layers.iter().any(|l| l.track_matte.is_some()).then_some(c)).unwrap();
    let layer = child.layers.iter().find(|l| l.track_matte.is_some()).unwrap();
    let matte = layer.track_matte.unwrap();
    assert!(child.layer(matte.layer).is_some());
    let invalid = altered(&portable, |p| {
        let ids = p.comps().map(|(id, _)| *id).collect::<Vec<_>>();
        for id in ids {
            for l in &mut p.comp_mut(id).unwrap().layers {
                if let Some(m) = &mut l.track_matte {
                    m.layer = ec::project::LayerId(999999);
                }
            }
        }
    });
    let before = s.project.clone();
    let history = s.history.undo.len();
    assert!(paste(&mut s, target, invalid).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}
