use assembly_engine::{Session, podcast_graphics};
use assembly_project::{ItemId, Project};
use serde_json::{Value, json};
use std::sync::Arc;

// Compare history contents, not just lengths: rejected work must retain Redo's snapshots.
struct Snapshot {
    project: Arc<Project>,
    state: Value,
    revision: u64,
    undo: Vec<(String, Arc<Project>)>,
    redo: Vec<(String, Arc<Project>)>,
}
impl Snapshot {
    fn capture(s: &Session) -> Self {
        Self {
            project: s.project.clone(),
            state: serde_json::to_value(&s.state).unwrap(),
            revision: s.revision,
            undo: s.history.undo.clone(),
            redo: s.history.redo.clone(),
        }
    }
    fn assert_unchanged(&self, s: &Session) {
        assert_eq!(s.project, self.project);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), self.state);
        assert_eq!(s.revision, self.revision);
        assert_eq!(s.history.undo, self.undo);
        assert_eq!(s.history.redo, self.redo);
    }
}
fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    s
}
fn with_redo(s: &mut Session) {
    s.execute("sequence.addTracks", json!({"video":1,"audio":0})).unwrap();
    s.undo().unwrap();
    assert!(!s.history.undo.is_empty());
    assert!(!s.history.redo.is_empty());
}
fn request(s: &mut Session, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":commands})
}
fn scene(text: &str, entrance: f64) -> Value {
    json!({"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{"fixture":"mutation-correctness"},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[380,96],"position":[320,270],"fill":[0.1,0.2,0.4,1],
            "keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":entrance,"value":100}]},
        {"key":"speaker","name":"Speaker","kind":"text","text":text,"font":"Inter","size":34,"position":[160,270],"fill":[1,1,1,1]},
        {"key":"tag","name":"Tag","kind":"text","text":"Generated tag","font":"Inter","size":20,"position":[160,310]}
    ]})
}
fn generated() -> (Session, ItemId, u64) {
    let mut s = session();
    let added = s.execute("podcast.graphic.importScene", json!({"scene":scene("Original",0.5),"time":0})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    let speaker = podcast_graphics::describe(&s, item).unwrap()["generation"]["layers"]["speaker"].as_u64().unwrap();
    (s, item, speaker)
}
fn set_text(s: &mut Session, item: ItemId, speaker: u64, text: &str) {
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.setText","params":{"layer":speaker,"text":text}}]})).unwrap();
}

#[test]
fn simple_update_honors_supplied_tokens_and_keeps_omitted_token_compatibility() {
    let mut s = session();
    let added = s.execute("podcast.graphic.add", json!({"title":"Original","subtitle":"Subtitle"})).unwrap();
    let item = ItemId(added["item"].as_u64().unwrap());
    with_redo(&mut s);
    let before = Snapshot::capture(&s);
    // Legacy simple graphics have no generation metadata; the existing guard uses revision 0.
    for token in [json!(1), json!("0"), Value::Null, json!(-1), json!(0.5), json!(true), json!({}), json!([])] {
        let error = s.execute("podcast.graphic.update", json!({"item":item.0,"title":"Must not apply","expectedRevision":token})).unwrap_err();
        assert!(error.to_string().contains(if token == json!(1) { "The graphic changed" } else { "expectedRevision must be an integer" }));
        before.assert_unchanged(&s);
    }
    for params in [json!({"item":item.0,"title":"Matching token","expectedRevision":0}), json!({"item":item.0,"title":"Omitted token"})] {
        let previous = s.project.clone();
        let undo = s.history.undo.len();
        s.execute("podcast.graphic.update", params.clone()).unwrap();
        assert_eq!(podcast_graphics::describe(&s, item).unwrap()["title"], params["title"]);
        assert_eq!(s.history.undo.len(), undo + 1);
        let updated = s.project.clone();
        s.undo().unwrap();
        assert_eq!(s.project, previous);
        s.redo().unwrap();
        assert_eq!(s.project, updated);
    }
}

#[test]
fn update_checks_generated_revision_before_simple_composition_validation() {
    let (mut s, item, speaker) = generated();
    set_text(&mut s, item, speaker, "Manual");
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["generation"]["revision"], 2);
    with_redo(&mut s);
    let before = Snapshot::capture(&s);
    let error = s.execute("podcast.graphic.update", json!({"item":item.0,"title":"Stale","expectedRevision":1})).unwrap_err();
    assert!(error.to_string().contains("The graphic changed"));
    before.assert_unchanged(&s);
}

#[test]
fn assistant_rejects_divergent_undo_even_when_graphic_revision_repeats() {
    let (mut s, item, speaker) = generated();
    set_text(&mut s, item, speaker, "Branch B");
    let b = podcast_graphics::describe(&s, item).unwrap();
    let stale = request(
        &mut s,
        json!([{"id":"podcast.graphic.command","params":{"item":item.0,"expectedRevision":b["generation"]["revision"],
            "commands":[{"id":"layer.setText","params":{"layer":speaker,"text":"Based on B"}}]}}]),
    );
    s.undo().unwrap();
    set_text(&mut s, item, speaker, "Branch C");
    assert_eq!(podcast_graphics::describe(&s, item).unwrap()["generation"]["revision"], b["generation"]["revision"]);
    assert_ne!(s.revision, stale["revision"].as_u64().unwrap());
    with_redo(&mut s);
    let current = s.execute("podcast.assistant.context", json!({})).unwrap();
    assert_eq!(current["state"], stale["state"]);
    assert_eq!(current["sequence"], stale["sequence"]);
    let before = Snapshot::capture(&s);
    for command in [assembly_engine::podcast_assistant::preview_batch as fn(&mut _, &_) -> _, assembly_engine::podcast_assistant::apply_batch] {
        let error = command(&mut s, &stale).unwrap_err();
        assert!(error.to_string().contains("project changed"));
        before.assert_unchanged(&s);
    }
}

#[test]
fn assistant_preview_and_second_command_failure_preserve_nonempty_redo() {
    let mut s = session();
    with_redo(&mut s);
    let good = request(&mut s, json!([{"id":"sequence.addTracks","params":{"video":1,"audio":0}}]));
    let before = Snapshot::capture(&s);
    let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &good).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["validatedCommands"], 1);
    before.assert_unchanged(&s);
    let bad = request(
        &mut s,
        json!([
            {"id":"sequence.addTracks","params":{"video":1,"audio":0}},
            {"id":"effects.setParam","params":{"clip":999999,"effect":0,"param":"opacity","value":1}}
        ]),
    );
    for command in [assembly_engine::podcast_assistant::preview_batch as fn(&mut _, &_) -> _, assembly_engine::podcast_assistant::apply_batch] {
        assert!(command(&mut s, &bad).is_err());
        before.assert_unchanged(&s);
    }
    assembly_engine::podcast_assistant::apply_batch(&mut s, &good).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), 3);
    assert_eq!(s.history.undo.len(), before.undo.len() + 1);
    assert!(s.history.redo.is_empty());
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before.project);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn repeated_assistant_regeneration_preserves_manual_work_across_reopen() {
    let (mut s, item, speaker) = generated();
    let tag = podcast_graphics::describe(&s, item).unwrap()["generation"]["layers"]["tag"].clone();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[
            {"id":"layer.setText","params":{"layer":speaker,"text":"Manual speaker"}},
            {"id":"prop.addKey","params":{"layer":speaker,"path":"transform/position","time":2,"value":[190,270,0]}},
            {"id":"edit.clear","params":{"layers":[tag]}}
        ]}),
    )
    .unwrap();
    s.execute("sequence.addTracks", json!({"video":1,"audio":0})).unwrap();
    let sequence = s.state.active_sequence.unwrap();
    let unrelated_timeline = s.project.sequence(sequence).unwrap().clone();
    for entrance in [1.0, 1.5] {
        let info = podcast_graphics::describe(&s, item).unwrap();
        let plan = request(
            &mut s,
            json!([{"id":"podcast.graphic.importScene","params":{"item":item.0,"expectedRevision":info["generation"]["revision"],
                "scene":scene("New suggested speaker",entrance)}}]),
        );
        let before = Snapshot::capture(&s);
        let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &plan).unwrap();
        before.assert_unchanged(&s);
        let applied = assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).unwrap();
        assert_eq!(applied["results"], preview["results"]);
        assert!(!applied["results"][0]["preserved"].as_array().unwrap().is_empty());
        assert_eq!(s.history.undo.len(), before.undo.len() + 1);
        let info = podcast_graphics::describe(&s, item).unwrap();
        let layers = info["layers"].as_array().unwrap();
        assert!(!layers.iter().any(|layer| layer["id"] == tag));
        let layer = layers.iter().find(|layer| layer["id"] == speaker).unwrap();
        assert_eq!(layer["text"], "Manual speaker");
        let position = layer["properties"].as_array().unwrap().iter().find(|p| p["match"] == "position").unwrap();
        assert!(position["keys"].as_array().unwrap().iter().any(|key| key["time"] == 2.0 && key["value"][0] == 190.0));
        let plate = layers.iter().find(|layer| layer["id"] == info["generation"]["layers"]["plate"]).unwrap();
        let opacity = plate["properties"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["match"] == "opacity" && p["keys"].as_array().is_some_and(|keys| !keys.is_empty()))
            .unwrap();
        assert!(opacity["keys"].as_array().unwrap().iter().any(|key| key["time"] == entrance && key["value"] == 100.0));
        assert_eq!(s.project.sequence(sequence).unwrap(), &unrelated_timeline);
        let regenerated = s.project.clone();
        s.undo().unwrap();
        assert_eq!(s.project, before.project);
        s.redo().unwrap();
        assert_eq!(s.project, regenerated);
        // Reopen serialized data in memory; never touch a user project or filesystem fixture.
        let mut reopened = Session::default();
        reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
        reopened.state = s.state.clone();
        assert_eq!(reopened.project, s.project);
        assert_eq!(podcast_graphics::describe(&reopened, item).unwrap()["generation"], info["generation"]);
        s = reopened;
    }
}
