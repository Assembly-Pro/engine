use assembly_engine::Session;
use serde_json::{Value, json};

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":1,"audio":2})).unwrap();
    s
}
fn request(s: &mut Session, params: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":[{"id":"timeline.setTrack","params":params}]})
}

#[test]
fn discovery_exposes_bounded_schema_without_broadening_permission() {
    let mut s = session();
    let c = s.execute("podcast.assistant.catalog", json!({"query":"timeline.setTrack"})).unwrap();
    let row = c["entries"].as_array().unwrap().iter().find(|c| c["id"] == "timeline.setTrack").unwrap();
    let schema = &row["parameterSchema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["track"]));
    assert_eq!(schema["properties"]["volumeDb"]["x-unit"], "dB");
    assert_eq!(schema["properties"]["pan"]["x-clamp"], json!([-100, 100]));
    assert_eq!(row["proposalAllowed"], true);
    assert_eq!(row["params"], assembly_engine::command_specs().iter().find(|c| c.id == "timeline.setTrack").unwrap().params);
    let c = s.execute("podcast.assistant.catalog", json!({"query":"file.saveAs"})).unwrap();
    let row = c["entries"].as_array().unwrap().iter().find(|c| c["id"] == "file.saveAs").unwrap();
    assert!(row["parameterSchema"].is_null());
    assert_eq!(row["proposalAllowed"], false);
    let c = s.execute("podcast.assistant.catalog", json!({"query":"podcast.assistant.inspect"})).unwrap();
    let row = c["entries"].as_array().unwrap().iter().find(|c| c["id"] == "podcast.assistant.inspect").unwrap();
    assert_eq!(row["parameterSchema"]["allOf"][0]["if"]["properties"]["scope"]["const"], "workflow");
    assert_eq!(row["parameterSchema"]["allOf"][0]["then"]["properties"]["offset"], false);
    assert_eq!(row["parameterSchema"]["properties"]["path"]["x-maxUtf8Bytes"], 4096);
    assert!(s.execute("podcast.assistant.inspect", json!({"scope":"workflow","offset":0})).is_err());
    let mut empty = Session::default();
    let c = empty.execute("podcast.assistant.catalog", json!({"query":"timeline.setTrack"})).unwrap();
    let row = c["entries"].as_array().unwrap().iter().find(|c| c["id"] == "timeline.setTrack").unwrap();
    assert_eq!(row["enabledNow"], false);
    assert!(row["disabledReason"].is_string());
    assert!(row["parameterSchema"].is_object());
}

#[test]
fn native_and_preview_reject_malformed_track_parameters_without_mutation() {
    let mut s = session();
    for params in [
        json!(null),
        json!([]),
        json!({}),
        json!({"track":""}),
        json!({"track":"é1"}),
        json!({"track":-1}),
        json!({"track":1.5}),
        json!({"track":"A0"}),
        json!({"track":"A1","volumeDb":"-3"}),
        json!({"track":"A1","pan":null}),
        json!({"track":"A1","locked":1}),
        json!({"track":"A1","name":false}),
        json!({"track":"A1","typo":true}),
        json!({"track":u64::MAX,"volumeDb":-3}),
    ] {
        let project = s.project.clone();
        let state = serde_json::to_value(&s.state).unwrap();
        let undo = s.history.undo.len();
        let revision = s.revision;
        assert!(s.execute("timeline.setTrack", params.clone()).is_err(), "native accepted {params}");
        let plan = request(&mut s, params.clone());
        assert!(s.execute("podcast.assistant.preview", plan).is_err(), "preview accepted {params}");
        assert_eq!(s.project, project);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
        assert_eq!(s.history.undo.len(), undo);
        assert_eq!(s.revision, revision);
    }
}

#[test]
fn native_track_types_and_pan_clamping_are_preserved() {
    let mut s = session();
    s.execute(
        "timeline.setTrack",
        json!({"track":"a1","locked":true,"syncLock":false,"enabled":false,"muted":true,"solo":true,"name":"Voice","volumeDb":-4.5,"pan":200}),
    )
    .unwrap();
    let track = &s.active_sequence().unwrap().audio_tracks[0];
    assert!(track.locked && track.muted && track.solo);
    assert!(!track.sync_lock && !track.enabled);
    assert_eq!(track.name, "Voice");
    assert_eq!(track.volume_db, -4.5);
    assert_eq!(track.pan, 100.0);
}

#[test]
fn stable_track_volume_preview_apply_undo_and_disposable_save_reopen() {
    let mut s = session();
    let source = s.execute("file.newBarsAndTone", json!({"seconds":2})).unwrap()["item"].clone();
    s.execute("timeline.place", json!({"item":source,"track":"A1","time":0,"duration":assembly_time::TICKS_PER_SECOND})).unwrap();
    let before = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let undo = s.history.undo.len();
    let revision = s.revision;
    let tracks = s.execute("podcast.assistant.inspect", json!({"scope":"tracks"})).unwrap();
    let row = tracks["entries"].as_array().unwrap().iter().find(|r| r["kind"] == "audio").unwrap();
    let id = row["track"].as_u64().unwrap();
    assert_eq!(id, s.active_sequence().unwrap().audio_tracks[0].id.0);
    assert_eq!(row["volumeDb"], 0.0);
    assert_eq!(row["pan"], 0.0);
    assert_eq!(row["units"]["volumeDb"], "dB");
    let plan = request(&mut s, json!({"track":id,"volumeDb":-3}));
    // A raw assistant batch may not set a track level (only mute, solo, enable); workflow steps use the unguarded batch.
    assert!(s.execute("podcast.assistant.apply", plan.clone()).unwrap_err().to_string().contains("not set `volumeDb`"));
    assembly_engine::podcast_assistant::preview_batch(&mut s, &plan).unwrap();
    assert_eq!(s.project, before);
    assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
    assert_eq!(s.history.undo.len(), undo);
    assert_eq!(s.revision, revision);
    assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).unwrap();
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].volume_db, -3.0);
    assert_eq!(s.history.undo.len(), undo + 1);
    let folder = std::env::temp_dir().join(format!(
        "appa-assistant-volume-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("volume.assembly");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":path})).unwrap();
    let q = reopened.project.sequence(s.state.active_sequence.unwrap()).unwrap();
    assert_eq!(q.audio_tracks[0].id.0, id);
    assert_eq!(q.audio_tracks[0].volume_db, -3.0);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    std::fs::remove_dir_all(folder).unwrap();
}
