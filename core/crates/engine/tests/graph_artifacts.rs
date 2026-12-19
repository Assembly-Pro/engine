use assembly_engine::{Session, workflow::graph_artifacts};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    session: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-artifacts-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 3 * 8000], 1, 8000)).unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"supplied-source","title":"Supplied source","durationSeconds":3,"sources":[{"id":"voice","role":"audio","file":"voice.wav"}]},"edits":[]})).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("source.assembly")})).unwrap();
    Fixture { root, session }
}
fn load(f: &Fixture, contract: &str, payload: Value, dependencies: &BTreeMap<String, Value>) -> graph_artifacts::Result<Value> {
    let path = f.root.join(format!("{contract}-{}.json", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, serde_json::to_vec(&payload).unwrap()).unwrap();
    graph_artifacts::load(&f.session, &path, contract, dependencies, &AtomicBool::new(false))
}
fn review(artifact: Value) -> Value {
    graph_artifacts::review(&artifact, &json!({"approved":true,"artifact_sha256":artifact["sha256"]}), &AtomicBool::new(false)).unwrap()
}
fn scene(clock: &str) -> Value {
    json!({"version":1,"clock":clock,"scenes":[{"id":"title","source_id":"source","start":0,"end":1,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":1,"source":{"format":"generated-test-fixture"},"layers":[{"key":"panel","name":"Fixture panel","kind":"rect","rect":[320,160],"position":[960,540],"fill":[0.2,0.3,0.6,1]}]}}]})
}
#[test]
fn altered_files_and_forged_payloads_revoke_human_artifact_confirmation() {
    let f = fixture();
    let approved = load(&f, "scene-bundle", scene("timeline"), &BTreeMap::new()).unwrap();
    let mut forged = approved.clone();
    forged["payload"]["clock"] = json!("source");
    assert!(graph_artifacts::review(&forged, &json!({"approved":true,"artifact_sha256":forged["sha256"]}), &AtomicBool::new(false)).is_err());
    assert!(graph_artifacts::review(&approved, &json!({"approved":true,"artifact_sha256":"0".repeat(64)}), &AtomicBool::new(false)).is_err());
    std::fs::write(approved["path"].as_str().unwrap(), b"{}").unwrap();
    assert!(graph_artifacts::review(&approved, &json!({"approved":true,"artifact_sha256":approved["sha256"]}), &AtomicBool::new(false)).is_err());
}
#[test]
fn unknown_fields_code_and_retired_contracts_are_not_inert_successful_stages() {
    let f = fixture();
    let mut commands = scene("timeline");
    commands["commands"] = json!([{"id":"file.newBin"}]);
    assert!(load(&f, "scene-bundle", commands, &BTreeMap::new()).is_err());
    let mut code = scene("timeline");
    code["scenes"][0]["scene"]["source"] = json!({"code":"never execute"});
    assert!(load(&f, "scene-bundle", code, &BTreeMap::new()).is_err());
    // The teaser contracts retired with the teaser choice steps (2026-11-04).
    assert!(load(&f, "teaser-brief", json!({"version":1}), &BTreeMap::new()).unwrap_err().contains("Unsupported"));
}
#[test]
fn scene_plan_uses_real_native_preview_and_never_mutates_the_target() {
    let mut f = fixture();
    let artifact = review(load(&f, "scene-bundle", scene("timeline"), &BTreeMap::new()).unwrap());
    let native = f.session.project.clone();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    let bytes = std::fs::read(f.root.join("source.assembly")).unwrap();
    let binding = json!({"project_path":f.session.path,"sequence":f.session.state.active_sequence.unwrap().0,"project_revision":revision});
    let proposal = graph_artifacts::scene_proposal(&mut f.session, &artifact, &binding, &AtomicBool::new(false)).unwrap();
    assert_eq!(proposal["kind"], "import-scenes");
    assert_eq!(proposal["request"]["commands"][0]["id"], "podcast.graphic.importScene");
    assert_eq!(proposal["request"]["commands"].as_array().unwrap().len(), 1);
    assert_eq!(f.session.project, native);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
    assert_eq!(std::fs::read(f.root.join("source.assembly")).unwrap(), bytes);
    let mut invalid = scene("timeline");
    invalid["scenes"][0]["scene"]["layers"][0]["kind"] = json!("unsupported-kind");
    let malformed = review(load(&f, "scene-bundle", invalid, &BTreeMap::new()).unwrap());
    assert!(graph_artifacts::scene_proposal(&mut f.session, &malformed, &binding, &AtomicBool::new(false)).is_err());
    assert_eq!(f.session.project, native);
}
#[test]
fn source_clock_and_stale_bindings_fail_closed_instead_of_guessing_placement() {
    let mut f = fixture();
    let source = review(load(&f, "scene-bundle", scene("source"), &BTreeMap::new()).unwrap());
    let binding = json!({"project_path":f.session.path,"sequence":f.session.state.active_sequence.unwrap().0,"project_revision":f.session.revision});
    assert!(graph_artifacts::scene_proposal(&mut f.session, &source, &binding, &AtomicBool::new(false)).unwrap_err().contains("Source-clock"));
    let timeline = review(load(&f, "scene-bundle", scene("timeline"), &BTreeMap::new()).unwrap());
    let mut stale = binding;
    stale["project_revision"] = json!(999999);
    assert!(graph_artifacts::scene_proposal(&mut f.session, &timeline, &stale, &AtomicBool::new(false)).is_err());
    let cancelled = AtomicBool::new(true);
    assert!(graph_artifacts::review(&timeline, &json!({"approved":true,"artifact_sha256":timeline["sha256"]}), &cancelled).is_err());
}
