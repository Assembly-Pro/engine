use assembly_engine::Session;
use serde_json::{Value, json};

fn plan(s: &mut Session, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":commands})
}
fn state(s: &Session) -> Value {
    json!({"project":s.project,"editor":s.state,"revision":s.revision,"undo":s.history.undo.len(),"redo":s.history.redo.len(),"prefs":s.prefs})
}
fn preview_apply(s: &mut Session, commands: Value) -> Value {
    let request = plan(s, commands);
    let before = state(s);
    assembly_engine::podcast_assistant::preview_batch(s, &request).unwrap();
    assert_eq!(state(s), before, "preview must preserve live project, view and history");
    assembly_engine::podcast_assistant::apply_batch(s, &request).unwrap()
}
fn sequence(s: &mut Session) {
    preview_apply(s, json!([{"id":"file.newSequence","params":{"name":"Assistant proof","width":640,"height":360,"video":2,"audio":2,"fps":30}}]));
}

#[test]
fn every_native_endpoint_has_a_route_and_explicit_permissions() {
    let mut s = Session::default();
    let mut offset = 0;
    let mut native = std::collections::BTreeMap::new();
    loop {
        let page = s.execute("podcast.assistant.catalog", json!({"offset":offset,"limit":100})).unwrap();
        for row in page["entries"].as_array().unwrap().iter().filter(|r| r["kind"] == "nativeCommand") {
            assert!(row["assistantRoute"]["reason"].as_str().unwrap().len() > 20);
            assert_eq!(row["proposalAllowed"] == true, row["assistantRoute"]["route"] == "proposal");
            assert_eq!(row["queryAllowed"] == true, row["assistantRoute"]["route"] == "query");
            native.insert(row["id"].as_str().unwrap().to_owned(), row.clone());
        }
        match page["nextOffset"].as_u64() {
            Some(n) => offset = n,
            None => break,
        }
    }
    assert_eq!(native.len(), assembly_engine::command_specs().len());
    for id in ["file.newSequence", "file.newBin", "graphics.newText", "captions.add", "effects.apply", "project.moveToBin", "masks.add", "mixer.addInsert"] {
        assert_eq!(native[id]["proposalAllowed"], true, "missing edit route: {id}");
    }
    for id in ["file.save", "file.import", "prefs.set", "edit.copy", "edit.undo", "jobs.cancel", "masks.track", "graphics.newFromFile", "clip.extractAudio"] {
        assert_eq!(native[id]["proposalAllowed"], false, "unsafe edit route: {id}");
        assert_eq!(native[id]["queryAllowed"], false);
    }
}

#[test]
fn empty_project_accepts_content_creation_and_requires_explicit_null_sequence() {
    let mut s = Session::default();
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    assert!(c["sequence"].is_null());
    assert!(c["timeline"].is_null());
    let mut malformed = plan(&mut s, json!([{"id":"file.newBin","params":{"name":"Do not create"}}]));
    malformed.as_object_mut().unwrap().remove("sequence");
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &malformed).is_err());
    malformed["sequence"] = json!("not a sequence");
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &malformed).is_err());
    let before = s.project.clone();
    let history = s.history.undo.len();
    preview_apply(
        &mut s,
        json!([{"id":"file.newBin","params":{"name":"Episode assets"}},{"id":"file.newSequence","params":{"name":"Episode","video":1,"audio":1}}]),
    );
    assert!(s.state.active_sequence.is_some());
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn organizing_generators_text_effects_and_captions_publish_one_native_undo_and_persist() {
    let mut s = Session::default();
    sequence(&mut s);
    let added = preview_apply(&mut s, json!([{"id":"file.newColorMatte","params":{"name":"Generated slate","color":"#123456","seconds":5}}]));
    let item = added["results"][0]["item"].clone();
    let added = preview_apply(&mut s, json!([{"id":"file.newBin","params":{"name":"Episode graphics"}}]));
    let bin = added["results"][0]["bin"].clone();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let applied = preview_apply(
        &mut s,
        json!([
            {"id":"project.moveToBin","params":{"items":[item],"bin":bin}},
            {"id":"graphics.newText","params":{"text":"Episode title","size":44,"seconds":3,"newClip":true}},
            {"id":"effects.apply","params":{"effect":"invert"}},
            {"id":"captions.add","params":{"text":"A native caption","time":0,"durationSeconds":2}}
        ]),
    );
    let clip = assembly_project::ClipId(applied["results"][1]["clip"].as_u64().unwrap());
    let q = s.active_sequence().unwrap();
    assert!(q.find_item(clip).unwrap().1.effects.iter().any(|e| e.effect == "invert"));
    assert_eq!(q.caption_tracks[0].captions[0].text, "A native caption");
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    let folder = std::env::temp_dir().join(format!(
        "appa-assistant-content-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("content.assembly");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    let saved = s.project.clone();
    assert_eq!(
        saved.sequence(s.state.active_sequence.unwrap()),
        after.sequence(s.state.active_sequence.unwrap()),
        "SaveAs may rename the project/root, while preserving native content"
    );
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":path})).unwrap();
    assert_eq!(reopened.project, saved);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn native_reads_and_all_forbidden_channels_preserve_the_live_session() {
    let mut s = Session::default();
    sequence(&mut s);
    for id in ["project.inspect", "state.inspect", "effects.list", "captions.list", "history.list"] {
        let before = state(&s);
        let result = s.execute("podcast.assistant.query", json!({"id":id,"params":{}})).unwrap();
        assert_eq!(result["id"], id);
        assert_eq!(state(&s), before);
    }
    for p in [
        json!(null),
        json!([]),
        json!({"id":"effects.list","params":null}),
        json!({"id":"effects.list","params":[]}),
        json!({"id":"effects.list"}),
        json!({"id":"effects.list","params":{},"extra":true}),
        json!({"id":"file.save","params":{}}),
        json!({"id":"prefs.set","params":{}}),
        json!({"id":"jobs.cancel","params":{}}),
        json!({"id":"podcast.assistant.apply","params":{}}),
    ] {
        let before = state(&s);
        assert!(s.execute("podcast.assistant.query", p).is_err());
        assert_eq!(state(&s), before);
    }
    for command in [
        json!({"id":"file.save","params":{}}),
        json!({"id":"prefs.set","params":{"key":"appearance.theme","value":"light"}}),
        json!({"id":"edit.copy","params":{}}),
        json!({"id":"jobs.cancel","params":{"job":1}}),
        json!({"id":"graphics.newFromFile","params":{}}),
        json!({"id":"file.newSequence","params":{"video":u64::MAX}}),
        json!({"id":"graphics.newText","params":{"text":22}}),
        json!({"id":"file.newBin","params":null}),
        json!({"id":"file.newBin","params":[]}),
    ] {
        let request = plan(&mut s, json!([command]));
        let before = state(&s);
        assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &request).is_err());
        assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &request).is_err());
        assert_eq!(state(&s), before);
    }
}

#[test]
fn generator_preview_and_failed_batch_never_publish_media_cache_entries() {
    let mut s = Session::default();
    sequence(&mut s);
    let next = assembly_project::ItemId(s.project.next_id);
    assert!(s.media.cached(next).is_none());
    let sources = s.media.open_sources();
    let before = state(&s);
    let request = plan(&mut s, json!([{"id":"file.newBarsAndTone","params":{"seconds":2}}]));
    assembly_engine::podcast_assistant::preview_batch(&mut s, &request).unwrap();
    assert_eq!(state(&s), before);
    assert_eq!(s.media.open_sources(), sources);
    assert!(s.media.cached(next).is_none());
    let failed = plan(
        &mut s,
        json!([
            {"id":"file.newBarsAndTone","params":{"seconds":2}},
            {"id":"timeline.setTrack","params":{"track":u64::MAX,"volumeDb":-3}}
        ]),
    );
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &failed).is_err());
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &failed).is_err());
    assert_eq!(state(&s), before);
    assert_eq!(s.media.open_sources(), sources);
    assert!(s.media.cached(next).is_none());
    let result = assembly_engine::podcast_assistant::apply_batch(&mut s, &request).unwrap();
    let id = assembly_project::ItemId(result["results"][0]["item"].as_u64().unwrap());
    assert_eq!(id, next);
    assert!(s.media.cached(id).is_none(), "Apply publishes native project data, not speculative cache handles");
    let source = s.media.source_for(&s.project, id, &*s.services).unwrap();
    let frame = source.video_frame(assembly_media::FrameRequest::full(assembly_time::Tick::ZERO)).unwrap();
    assert!(frame.width > 0 && frame.height > 0, "Applied native generator lazily renders from persisted project data");
}

#[test]
fn hostile_page_relative_camera_is_rejected_by_native_and_assistant_without_panicking() {
    let mut s = Session::default();
    let mut items = vec![];
    for n in 0..5 {
        items.push(s.execute("file.newColorMatte", json!({"name":format!("Camera {n}"),"width":64,"height":36,"seconds":4})).unwrap()["item"].clone());
    }
    let multicam = s.execute("clip.createMulticam", json!({"items":items,"method":"in","cameraNames":"clip"})).unwrap()["sequence"].clone();
    s.execute("file.newSequence", json!({"name":"Multicamera edit","width":64,"height":36,"video":2,"audio":2})).unwrap();
    s.execute("source.open", json!({"item":multicam})).unwrap();
    s.execute("source.overwrite", json!({})).unwrap();
    // Native overwrite advances to the clip end; inspect/switch inside the placed clip.
    s.set_playhead(assembly_time::Tick::ZERO);
    s.execute("multicam.gridLayout", json!({"layout":"2x2"})).unwrap();
    s.execute("multicam.page", json!({"page":1})).unwrap();
    let grid = s.execute("multicam.grid", json!({})).unwrap();
    assert_eq!(grid["page"], 1);
    assert_eq!(grid["pages"], 2);
    assert_eq!(grid["angles"], 5);
    assert_eq!(grid["cells"][0]["camera"], 5, "page two must begin at a nonzero native camera offset");
    for params in [json!({"camera":u64::MAX,"pageRelative":true}), json!({"camera":0,"pageRelative":true}), json!({"angle":u64::MAX})] {
        let before = state(&s);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.execute("multicam.switchAngle", params.clone())));
        assert!(result.is_ok(), "hostile camera must return an error, never panic");
        assert!(result.unwrap().is_err());
        assert_eq!(state(&s), before);
        let request = plan(&mut s, json!([{"id":"multicam.switchAngle","params":params}]));
        assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &request).is_err());
        assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &request).is_err());
        assert_eq!(state(&s), before);
    }
    let applied = preview_apply(&mut s, json!([{"id":"multicam.switchAngle","params":{"camera":1,"pageRelative":true}}]));
    assert_eq!(applied["results"][0]["angle"], 4, "valid first camera of page two still resolves through the native contract");
}

#[test]
fn proposal_preserves_native_mixer_alias_and_fractional_freeform_dimensions() {
    let mut s = Session::default();
    sequence(&mut s);
    let mixer = json!({"track":"master","volumeDb":-3});
    s.execute("mixer.setStrip", mixer.clone()).unwrap();
    let expected = s.project.clone();
    s.undo().unwrap();
    preview_apply(&mut s, json!([{"id":"mixer.setStrip","params":mixer}]));
    assert_eq!(s.project, expected, "native mixer master alias must retain the same accepted meaning");
    let item = s.execute("file.newColorMatte", json!({"seconds":2})).unwrap()["item"].clone();
    let geometry = json!({"items":[item],"x":120.5,"y":90.25,"width":800.5,"snap":false});
    s.execute("project.freeform.move", geometry.clone()).unwrap();
    let expected = s.project.clone();
    s.undo().unwrap();
    preview_apply(&mut s, json!([{"id":"project.freeform.move","params":geometry}]));
    assert_eq!(s.project, expected, "native floating layout width must not be mistaken for integer video dimensions");
}

#[test]
fn empty_and_utf8_nested_move_tracks_return_validation_errors_without_internal_panics() {
    let mut s = Session::default();
    sequence(&mut s);
    let item = s.execute("file.newColorMatte", json!({"seconds":2})).unwrap()["item"].clone();
    let placed = s.execute("timeline.place", json!({"item":item,"track":"V1","time":0,"duration":assembly_time::TICKS_PER_SECOND})).unwrap();
    let clip = placed["clips"][0].clone();
    for track in ["", "é1", "録音"] {
        let params = json!({"moves":[{"clip":clip,"track":track,"time":0}]});
        let before = state(&s);
        let error = s.execute("timeline.move", params.clone()).unwrap_err().to_string();
        assert!(!error.contains("internal error"), "native parser must validate hostile track labels, not recover from a panic: {error}");
        assert_eq!(state(&s), before);
        let request = plan(&mut s, json!([{"id":"timeline.move","params":params}]));
        for endpoint in [assembly_engine::podcast_assistant::preview_batch as fn(&mut _, &_) -> _, assembly_engine::podcast_assistant::apply_batch] {
            let error = endpoint(&mut s, &request).unwrap_err().to_string();
            assert!(!error.contains("internal error"), "Assistant must preserve native validation errors for {track:?}: {error}");
            assert_eq!(state(&s), before);
        }
    }
}
