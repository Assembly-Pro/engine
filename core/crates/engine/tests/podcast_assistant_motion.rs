use assembly_engine::{Session, podcast_graphics};
use assembly_project::ItemId;
use serde_json::{Value, json};

fn scene(text: &str, entrance: f64) -> Value {
    json!({"version":1,"width":640,"height":360,"fps":30,"duration":4,
        "source":{"prompt":"animated speaker lower third"},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[380,96],"position":[320,270],"fill":[0.1,0.2,0.4,1],
            "keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":entrance,"value":100}]},
        {"key":"speaker","name":"Speaker","kind":"text","text":text,"font":"Inter","style":"Bold","size":34,"position":[160,270],"fill":[1,1,1,1]}
    ]})
}

fn request(context: &Value, commands: Value) -> Value {
    json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":commands})
}

#[test]
fn assistant_native_scene_preview_preserves_manual_edits_and_one_undo() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    let initial = s.execute("podcast.assistant.context", json!({})).unwrap();
    assert!(initial["commands"].as_array().unwrap().iter().any(|c| c["id"] == "podcast.graphic.importScene"));
    let add = request(&initial, json!([{"id":"podcast.graphic.importScene","params":{"scene":initial["sceneFormat"]["example"],"time":0}}]));
    let original = s.project.clone();
    let history = s.history.undo.len();
    let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &add).unwrap();
    assert!(preview["results"][0]["item"].is_number());
    assert_eq!(s.project, original);
    assert_eq!(s.history.undo.len(), history);
    let applied = assembly_engine::podcast_assistant::apply_batch(&mut s, &add).unwrap();
    let item = ItemId(applied["results"][0]["item"].as_u64().unwrap());
    assert_eq!(s.history.undo.len(), history + 1);
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    assert_eq!(context["graphic"]["item"], item.0);
    assert_eq!(context["graphic"]["generation"]["revision"], 1);
    assert!(context["graphic"]["generation"]["layers"]["speaker"].is_number());
    assert_eq!(context["graphic"]["generation"]["source"]["prompt"], "animated speaker lower third");
    assert_eq!(context["graphic"]["generation"]["recipe"], scene("Maya", 0.5));
    assert!(context["graphic"].get("composition").is_none());
    assert!(context["graphic"]["generation"].get("baseline").is_none());
    let speaker = context["graphic"]["generation"]["layers"]["speaker"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[
            {"id":"layer.setText","params":{"layer":speaker,"text":"Maya Chen"}},
            {"id":"prop.addKey","params":{"layer":speaker,"path":"transform/position","time":2,"value":[190,270,0]}}
        ]}),
    )
    .unwrap();
    let edited = s.project.clone();
    let inspected = s.execute("podcast.assistant.context", json!({})).unwrap();
    assert_eq!(inspected["graphic"]["generation"]["revision"], 2);
    let command = json!({"id":"podcast.graphic.importScene","params":{"scene":scene("New suggested name",1.0),"item":item.0,"expectedRevision":2}});
    let regenerate = request(&inspected, json!([command]));
    let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &regenerate).unwrap();
    assert_eq!(preview["results"][0]["regenerated"], true);
    assert!(!preview["results"][0]["conflicts"].as_array().unwrap().is_empty());
    assert_eq!(s.project, edited);
    let history = s.history.undo.len();
    assembly_engine::podcast_assistant::apply_batch(&mut s, &regenerate).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let info = podcast_graphics::describe(&s, item).unwrap();
    let speaker_layer = info["layers"].as_array().unwrap().iter().find(|l| l["id"] == speaker).unwrap();
    assert_eq!(speaker_layer["text"], "Maya Chen");
    let position = speaker_layer["properties"].as_array().unwrap().iter().find(|p| p["match"] == "position").unwrap();
    assert!(position["keys"].as_array().unwrap().iter().any(|key| key["time"] == 2.0 && key["value"][0].as_f64() == Some(190.0)));
    assert_eq!(info["generation"]["recipe"], scene("New suggested name", 1.0));
    let plate_id = info["generation"]["layers"]["plate"].as_u64().unwrap();
    let plate_layer = info["layers"].as_array().unwrap().iter().find(|layer| layer["id"] == plate_id).unwrap();
    assert!(plate_layer["properties"].as_array().unwrap().iter().filter(|p| p["match"] == "opacity").any(|opacity| {
        opacity["keys"].as_array().is_some_and(|keys| keys.iter().any(|key| key["time"].as_f64() == Some(1.0) && key["value"].as_f64() == Some(100.0)))
    }));
    assert_eq!(info["generation"]["revision"], 3);
    s.undo().unwrap();
    assert_eq!(s.project, edited);
    s.redo().unwrap();
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["generation"]["revision"], 3);
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &regenerate).is_err());
}

#[test]
fn assistant_rejects_unbounded_or_destructive_scene_plans_without_mutating_project() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":scene("Maya",0.5)})).unwrap();
    let item = added["item"].as_u64().unwrap();
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let before = s.project.clone();
    for params in [
        json!({"scene":scene("Other",0.6),"item":item}),
        json!({"scene":scene("Other",0.6),"item":item,"expectedRevision":1,"discardManualEdits":true}),
        json!({"scene":scene("Other",0.6),"item":item,"expectedRevision":0}),
        json!({"scene":{"version":1},"item":item,"expectedRevision":1}),
    ] {
        let batch = request(&context, json!([{"id":"podcast.graphic.importScene","params":params}]));
        assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &batch).is_err());
        assert_eq!(s.project, before);
    }
}

#[test]
fn assistant_catalog_lists_each_wrapper_motion_tool_once() {
    let mut s = Session::default();
    let mut rows = Vec::new();
    let mut offset = 0;
    loop {
        let page = s.execute("podcast.assistant.catalog", json!({"query":"motion.","offset":offset,"limit":2})).unwrap();
        rows.extend(page["entries"].as_array().unwrap().iter().cloned());
        match page["nextOffset"].as_u64() {
            Some(next) => {
                assert!(next > offset, "catalog pagination must advance");
                offset = next;
            }
            None => break,
        }
    }
    let wrapped = s.execute("podcast.graphic.commands", json!({})).unwrap();
    for id in ["motion.reparent", "motion.commonPivot", "motion.fitMatte", "motion.trim", "motion.alignGlyphs"] {
        let matches: Vec<_> = rows.iter().filter(|row| row["id"] == id).collect();
        assert_eq!(matches.len(), 1, "expected exactly one catalog row for {id}");
        let row = matches[0];
        assert_eq!(row["kind"], "motionCommand");
        assert_eq!(row["via"], "podcast.graphic.command");
        assert_eq!(row["proposalAllowed"], true);
        assert!(row["label"].as_str().is_some_and(|label| !label.is_empty()));
        assert!(row["params"].as_str().is_some_and(|params| params.starts_with('{') && params.len() > 40));
        assert!(row["parameterSchema"].is_null(), "descriptive params are not JSON Schema");
        let definitions: Vec<_> = wrapped.as_array().unwrap().iter().filter(|entry| entry["id"] == id).collect();
        assert_eq!(definitions.len(), 1, "expected exactly one wrapper definition for {id}");
        assert_eq!(row["params"], definitions[0]["params"]);
    }
}

#[test]
fn assistant_previews_and_applies_discovered_motion_trim_with_one_undo() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":scene("Maya",0.5)})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    let info = podcast_graphics::describe(&s, item).unwrap();
    let speaker = info["generation"]["layers"]["speaker"].as_u64().unwrap();
    let catalog = s.execute("podcast.assistant.catalog", json!({"query":"motion.trim"})).unwrap();
    let tool = catalog["entries"].as_array().unwrap().iter().find(|row| row["id"] == "motion.trim").unwrap();
    assert_eq!(tool["proposalAllowed"], true);
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let ticks = assembly_time::TICKS_PER_SECOND;
    let plan = request(
        &context,
        json!([{
            "id":tool["via"], "params":{"item":item.0,"expectedRevision":info["generation"]["revision"],"commands":[
                {"id":tool["id"],"params":{"layers":[speaker],"inTicks":ticks,"outTicks":3*ticks}}
            ]}
        }]),
    );
    let before = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let revision = s.revision;
    let history = s.history.undo.len();
    let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &plan).unwrap();
    assert_eq!(preview["results"][0]["results"][0]["inTicks"], ticks);
    assert_eq!(preview["results"][0]["results"][0]["outTicks"], 3 * ticks);
    assert_eq!(s.project, before);
    assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
    assert_eq!(s.revision, revision);
    assert_eq!(s.history.undo.len(), history);
    assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).unwrap();
    let properties = podcast_graphics::motion_properties(&s, item, assembly_time::Tick::ZERO).unwrap();
    let layer = properties["layers"].as_array().unwrap().iter().find(|layer| layer["id"] == speaker).unwrap();
    assert_eq!(layer["in"], ticks);
    assert_eq!(layer["out"], 3 * ticks);
    assert_eq!(layer["start"], 0);
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn assistant_rejects_embedded_composition_resize_without_changes() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":scene("Maya",0.5)})).unwrap();
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let plan = request(
        &context,
        json!([{
            "id":"podcast.graphic.command", "params":{"item":added["item"],"commands":[
                {"id":"comp.settings","params":{"width":1280,"height":720}}
            ]}
        }]),
    );
    let before = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let revision = s.revision;
    let history = s.history.undo.len();
    for command in [assembly_engine::podcast_assistant::preview_batch as fn(&mut _, &_) -> _, assembly_engine::podcast_assistant::apply_batch] {
        let error = command(&mut s, &plan).unwrap_err().to_string();
        assert!(error.contains("Embedded settings expose shutter and sampling only"), "unexpected rejection: {error}");
        assert_eq!(s.project, before);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
        assert_eq!(s.revision, revision);
        assert_eq!(s.history.undo.len(), history);
    }
}
