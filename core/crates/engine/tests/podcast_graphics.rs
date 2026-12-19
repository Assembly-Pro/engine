use assembly_engine::{Session, podcast_graphics};
use assembly_media::FrameRequest;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;
use std::sync::Arc;

fn fixture() -> (Session, ItemId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Podcast","width":640,"height":360,"fps":30,"video":2,"audio":1})).unwrap();
    let added = s.execute("podcast.graphic.add", json!({"title":"Lecture 2","subtitle":"A podcast","fade":0.3})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    (s, item)
}

fn pixels(s: &Session, id: ItemId, time: f64) -> Vec<u8> {
    s.source(id).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(time))).unwrap().to_rgba8()
}

#[test]
fn editable_composition_renders_and_survives_undo_and_serialization() {
    let (mut s, item) = fixture();
    let before = pixels(&s, item, 1.0);
    assert!(before.chunks_exact(4).any(|p| p[3] > 0), "text must render");
    assert!(
        before.chunks_exact(4).filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200 && p[3] > 230).count() > 50,
        "the outline must stay behind the readable white fill"
    );
    let start = pixels(&s, item, 0.0);
    assert!(start.chunks_exact(4).all(|p| p[3] == 0), "animation starts transparent");
    let old_project = s.project.clone();
    let old_provider = s.media.full_res_provider(old_project.clone(), s.services.clone());
    s.execute("podcast.graphic.update", json!({"item":item.0,"title":"Changed","size":40,"color":"#83E7BC","x":12,"fade":0.5})).unwrap();
    let after = pixels(&s, item, 1.0);
    assert_ne!(before, after);
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["title"], "Changed");
    // An export already holding the previous snapshot must keep rendering it.
    use assembly_render::SourceProvider;
    assert_eq!(old_provider.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(1.0))).unwrap().to_rgba8(), before);
    assert_eq!(pixels(&s, item, 1.0), after, "snapshot cache must return to the current composition");
    s.undo().unwrap();
    assert_eq!(pixels(&s, item, 1.0), before);
    s.redo().unwrap();
    assert_eq!(pixels(&s, item, 1.0), after);
    let serialized = assembly_format::encode(&s.project, true).unwrap();
    let mut reopened = Session::default();
    reopened.project = std::sync::Arc::new(assembly_format::decode(&serialized).unwrap().project);
    assert_eq!(pixels(&reopened, item, 1.0), after);
}

#[test]
fn invalid_edits_do_not_change_the_podcast() {
    let (mut s, item) = fixture();
    for params in [
        json!({"size":-1}),
        json!({"title":42}),
        json!({"x":200}),
        json!({"fade":20}),
        json!({"color":"oops"}),
        json!({"title":"x".repeat(241)}),
        json!({"item":9999}),
    ] {
        let before = s.project.clone();
        assert!(s.execute("podcast.graphic.update", params).is_err());
        assert_eq!(s.project, before);
    }
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["title"], "Lecture 2");
    for params in [json!({"duration":0}), json!({"time":-1}), json!({"duration":999999})] {
        let before = s.project.clone();
        assert!(s.execute("podcast.graphic.add", params).is_err());
        assert_eq!(s.project, before);
    }
}

#[test]
fn duplicate_is_editable_independently_and_delete_is_undoable() {
    let (mut s, item) = fixture();
    s.state.project_selection = vec![item];
    let result = s.execute("edit.duplicate", json!({})).unwrap();
    let copy = ItemId(result["items"][0].as_u64().unwrap());
    s.execute("podcast.graphic.update", json!({"item":copy.0,"title":"Independent copy"})).unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["title"], "Lecture 2");
    assert_eq!(podcast_graphics::describe(&s, copy).unwrap()["title"], "Independent copy");
    s.execute("project.delete", json!({"items":[copy.0]})).unwrap();
    assert!(!s.project.podcast_graphics.contains_key(&copy));
    s.undo().unwrap();
    assert_eq!(podcast_graphics::describe(&s, copy).unwrap()["title"], "Independent copy");
}

#[test]
fn layered_import_animation_batch_and_failed_operation_share_one_history() {
    use assembly_motion_engine as ec;
    let mut ec = ec::Session::new();
    ec.execute("comp.new", json!({"name":"Card","width":640,"height":360,"duration":4,"frameRate":30})).unwrap();
    let comp = ec.state.active_comp.unwrap();
    let shape = ec.execute("layer.newShape", json!({"kind":"rect","name":"Plate","size":[200,100],"fill":"#FF0000","position":[320,180]})).unwrap()["layer"]
        .as_u64()
        .unwrap();
    ec.execute("layer.newText", json!({"text":"An independent episode","size":24,"position":[60,280],"fill":"#FFFFFF"})).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let before = s.project.clone();
    let added = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*ec.project,"comp":comp.0,"time":0})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    let initial = pixels(&s, item, 0.0);
    assert!(initial.chunks_exact(4).filter(|p| p[0] > 200 && p[1] < 20 && p[3] > 200).count() > 1000);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    let imported = s.project.clone();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"prop.addKey","params":{"layer":shape,"path":"transform/position","time":0,"value":[120,180,0]}},
            {"id":"prop.addKey","params":{"layer":shape,"path":"transform/position","time":2,"value":[500,180,0]}}
        ]}),
    )
    .unwrap();
    let start = pixels(&s, item, 0.0);
    let end = pixels(&s, item, 2.0);
    assert_ne!(start, end);
    let animated = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, imported);
    s.redo().unwrap();
    assert_eq!(s.project, animated);
    for op in ["file.save", "prop.set"] {
        assert!(
            s.execute(
                "podcast.graphic.command",
                json!({"item":item.0,"commands":[
                    {"id":"layer.newText","params":{"text":"Rollback"}}, {"id":op,"params":{"path":"missing"}}
                ]})
            )
            .is_err()
        );
        assert_eq!(s.project, animated, "failed batches must not partially change a graphic");
    }
    let mut reopened = Session::default();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(pixels(&reopened, item, 2.0), end);
    assert_eq!(podcast_graphics::describe(&reopened, item).unwrap()["simple"], false);
}

#[test]
fn composition_import_rejects_exhausted_ids_and_cyclic_precomps_atomically() {
    use assembly_motion_engine as ec;
    let (mut s, item) = fixture();
    let graphic = s.project.podcast_graphics[&item].clone();
    let original = s.project.clone();
    let mut project: ec::project::Project = serde_json::from_str(&graphic.project).unwrap();
    project.next_id = u64::MAX;
    assert!(assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":project,"comp":graphic.comp})).is_err());
    assert_eq!(s.project, original);
    project.next_id = 1000;
    if let ec::project::ItemKind::Comp(c) = &mut project.items.get_mut(&ec::project::ItemId(graphic.comp)).unwrap().kind {
        Arc::make_mut(c).layers[0].source = ec::project::LayerSource::Comp { item: ec::project::ItemId(graphic.comp) };
    }
    assert!(assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":project,"comp":graphic.comp})).is_err());
    assert_eq!(s.project, original);
}
