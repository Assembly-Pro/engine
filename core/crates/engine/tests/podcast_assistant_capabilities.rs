use assembly_engine::Session;
use serde_json::{Value, json};

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    s
}
fn request(s: &mut Session, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":commands})
}
#[test]
fn catalog_pages_every_native_command_and_explains_boundaries() {
    let mut s = session();
    let mut offset = 0;
    let mut ids = std::collections::BTreeSet::new();
    loop {
        let page = s.execute("podcast.assistant.catalog", json!({"offset":offset,"limit":100})).unwrap();
        for c in page["entries"].as_array().unwrap() {
            assert!(c["reason"].as_str().is_some_and(|reason| reason.len() > 10), "incomplete catalog row: {c}");
            if c["kind"] == "nativeCommand" {
                ids.insert(c["id"].as_str().unwrap().to_owned());
                let native = assembly_engine::command_specs().iter().find(|spec| spec.id == c["id"]).unwrap();
                assert_eq!(c["params"], native.params);
                assert!(c["reason"].as_str().unwrap().len() > 10);
                if native.id == "effects.setKeyframe" {
                    assert_eq!(c["proposalAllowed"], true);
                }
                if matches!(native.id, "file.newBin" | "file.newSequence") {
                    assert_eq!(c["proposalAllowed"], true);
                }
                if matches!(native.id, "file.save" | "file.saveAs" | "file.open" | "file.import" | "file.newProject") {
                    assert_eq!(c["proposalAllowed"], false);
                }
            }
        }
        match page["nextOffset"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(ids.len(), assembly_engine::command_specs().len());
    let effects = s.execute("podcast.assistant.inspect", json!({"scope":"effects","limit":1})).unwrap();
    assert!(effects["entries"][0]["paramInfo"].is_array());
}
#[test]
fn inspect_unselected_graphic_and_keys_without_live_state_changes() {
    let mut s = session();
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":c["sceneFormat"]["example"]})).unwrap();
    let item = added["item"].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    let project = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let revision = s.revision;
    let undo = s.history.undo.len();
    let layers = s.execute("podcast.assistant.inspect", json!({"scope":"layers","item":item})).unwrap();
    let layer = layers["entries"].as_array().unwrap().iter().find(|l| l["name"] == "Plate").unwrap()["layer"].clone();
    let keys = s.execute("podcast.assistant.inspect", json!({"scope":"keyframes","item":item,"layer":layer,"path":"transform/opacity","limit":1})).unwrap();
    assert_eq!(keys["total"], 2);
    assert_eq!(keys["nextOffset"], 1);
    assert!(keys["entries"][0]["nativeKey"]["out_interp"].is_string());
    let next =
        s.execute("podcast.assistant.inspect", json!({"scope":"keyframes","item":item,"layer":layer,"path":"transform/opacity","offset":1,"limit":1})).unwrap();
    assert!(next["nextOffset"].is_null());
    assert_ne!(keys["entries"][0]["timeTicks"], next["entries"][0]["timeTicks"]);
    let evaluated = s
        .execute(
            "podcast.assistant.inspect",
            json!({"scope":"properties","item":item,"layer":layer,"path":"transform/opacity","time":assembly_time::TICKS_PER_SECOND/4}),
        )
        .unwrap();
    assert_eq!(evaluated["entries"][0]["valueAtTime"], 50.0);
    assert!(
        s.execute(
            "podcast.assistant.inspect",
            json!({"scope":"properties","item":item,"layer":layer,"path":"transform/opacity","time":assembly_time::TICKS_PER_SECOND*100})
        )
        .is_err()
    );
    let recipe = s.execute("podcast.assistant.inspect", json!({"scope":"recipe","item":item})).unwrap();
    assert!(!recipe.to_string().contains("baseline"));
    assert_eq!(s.project, project);
    assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
    assert_eq!(s.revision, revision);
    assert_eq!(s.history.undo.len(), undo);
}
#[test]
fn expanded_native_edits_are_atomic_previewed_and_stale_guarded() {
    let mut s = session();
    let before = s.project.clone();
    let undo = s.history.undo.len();
    let plan = request(&mut s, json!([{"id":"sequence.addTracks","params":{"video":1,"audio":0}}]));
    assembly_engine::podcast_assistant::preview_batch(&mut s, &plan).unwrap();
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), undo);
    assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), 3);
    assert_eq!(s.history.undo.len(), undo + 1);
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).is_err());
    s.undo().unwrap();
    assert_eq!(s.project, before);
    let fail = request(
        &mut s,
        json!([
            {"id":"sequence.addTracks","params":{"video":1}},
            {"id":"effects.setParam","params":{"clip":999999,"effect":0,"param":"opacity","value":1}}
        ]),
    );
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &fail).is_err());
    assert_eq!(s.project, before);
    let denied = request(&mut s, json!([{"id":"file.save","params":{}}]));
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &denied).is_err());
}
#[test]
fn malformed_inspection_is_rejected_and_large_offsets_are_empty() {
    let mut s = session();
    for params in [
        json!({"scope":"project","bogus":true}),
        json!({"scope":"oops"}),
        json!({"scope":"project","limit":0}),
        json!({"scope":"project","limit":101}),
        json!({"scope":"project","offset":-1}),
        json!({"scope":"project","item":"1"}),
        json!({"scope":"layers"}),
        json!({"scope":"project","path":7}),
    ] {
        assert!(s.execute("podcast.assistant.inspect", params).is_err());
    }
    let empty = s.execute("podcast.assistant.inspect", json!({"scope":"project","offset":u32::MAX})).unwrap();
    assert!(empty["entries"].as_array().unwrap().is_empty());
    assert!(empty["nextOffset"].is_null());
    assert!(s.execute("podcast.assistant.catalog", json!({"query":"x".repeat(257)})).is_err());
    assert!(s.execute("podcast.assistant.catalog", json!({"bogus":true})).is_err());
}

#[test]
fn assistant_moves_clip_and_edits_native_effect_keys_in_one_undo() {
    let mut s = session();
    let source = s.execute("file.newColorMatte", json!({})).unwrap()["item"].clone();
    let clip = s.execute("timeline.place", json!({"item":source,"track":"V1","time":0,"duration":assembly_time::TICKS_PER_SECOND*4})).unwrap()["clips"][0]
        .as_u64()
        .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let t = assembly_time::TICKS_PER_SECOND;
    let plan = request(
        &mut s,
        json!([
            {"id":"timeline.move","params":{"moves":[{"clip":clip,"track":"V1","time":t}]}},
            {"id":"effects.setParam","params":{"clip":clip,"effect":"opacity","param":"opacity","value":50}},
            {"id":"effects.addKeyframe","params":{"clip":clip,"effect":"opacity","param":"opacity","time":t}},
            {"id":"effects.setKeyframe","params":{"clip":clip,"effect":"opacity","param":"opacity","mediaTime":0,"value":25,"outInfluence":0.6}}
        ]),
    );
    assembly_engine::podcast_assistant::preview_batch(&mut s, &plan).unwrap();
    assert_eq!(s.project, before);
    assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let c = s.active_sequence().unwrap().find_item(assembly_project::ClipId(clip)).unwrap().1;
    assert_eq!(c.start.0, t);
    let index = c.effects.iter().position(|e| e.effect == "opacity").unwrap();
    let path = format!("{index}/opacity");
    let inspected = s.execute("podcast.assistant.inspect", json!({"scope":"keyframes","item":clip,"path":path})).unwrap();
    assert_eq!(inspected["total"], 1);
    assert_eq!(inspected["entries"][0]["nativeKey"]["out_influence"], 0.6);
    s.undo().unwrap();
    assert_eq!(s.project, before);
}
