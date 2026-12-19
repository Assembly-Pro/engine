use assembly_engine::{FsServices, Session};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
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
fn definition() -> Value {
    json!({"version":1,"id":"northwind.cuts","name":"Northwind cuts","input":"episode","skills":{},"steps":[
        {"id":"source","capability":"episode.context","capability_version":"1","dependencies":[],"inputs":[],"outputs":{"context":"transcript-analysis"},"settings":{},"skills":[],"review":null},
        {"id":"suggest","capability":"cuts.suggest","capability_version":"1","dependencies":["source"],"inputs":[{"step":"source","output":"context","kind":"transcript-analysis"}],"outputs":{"suggestions":"cut-suggestions"},"settings":{"include_pacing":false,"max_duration_seconds":120},"skills":[],"review":null},
        {"id":"apply","capability":"cuts.apply","capability_version":"1","dependencies":["suggest"],"inputs":[{"step":"suggest","output":"suggestions","kind":"cut-suggestions"}],"outputs":{"result":"native-cut-result"},"settings":{},"skills":[],"review":"required"}],
        "outputs":{"edited_episode":{"step":"apply","output":"result","kind":"native-cut-result"}}})
}
fn fixture(title: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-authored-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":title,"title":title,"durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[
        {"id":"editorial","kind":"cut","start":2,"end":3,"label":"Repeat thought","source":"ai","status":"approved"},
        {"id":"pacing","kind":"cut","start":4,"end":4.5,"label":"Pause trim","source":"code","status":"approved"}]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"),serde_json::to_vec(&json!({"words":[{"word":"Hello","start":0,"end":1,"speaker":0},{"word":"repeated","start":2,"end":3,"speaker":0},{"word":"world","start":3,"end":6,"speaker":0}]})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let mut session = Session::new(Arc::new(FsServices));
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn request(s: &mut Session, p: Value) -> Value {
    s.execute("workflow.authored", p).unwrap()
}
fn ok(s: &mut Session, p: Value) -> Value {
    let v = request(s, p);
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn inspect(s: &mut Session) -> Value {
    ok(s, json!({"op":"inspect"}))
}
fn start(s: &mut Session, d: Value) -> Value {
    let i = inspect(s);
    ok(s, json!({"op":"start","definition":d,"binding":i["binding"],"run_id":"run-test","expected_project_revision":i["project_revision"]}))["snapshot"].clone()
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = inspect(s);
    let snap = &i["snapshot"];
    let mut p = json!({"op":op,"run_id":snap["run_id"],"expected_run_revision":snap["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn review(s: &mut Session) -> Value {
    let i = inspect(s);
    let decisions: BTreeMap<_, _> =
        i["snapshot"]["candidates"].as_array().unwrap().iter().map(|c| (c["id"].as_str().unwrap().to_owned(), "approved")).collect();
    let r = action(s, "review", json!({"decisions":decisions}));
    assert_eq!(r["ok"], true, "{r}");
    r["snapshot"]["review_token"].clone()
}

// Disposable saved input data adapted from Terminal 1's authoritative host tests.
// These exercise the real workflow.authored command, not a mock workflow service.
fn proposal(s: &mut Session, definition: Value) -> Value {
    let i = inspect(s);
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":[{"id":"workflow.authored","params":{
        "op":"configure","definition":definition,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"],"binding":i["binding"]}}]})
}
#[test]
fn workflow_preview_apply_and_fresh_reversal_use_real_host() {
    let mut f = fixture("assistant settings");
    start(&mut f.session, definition());
    let old_review_token = review(&mut f.session);
    let initial = inspect(&mut f.session);
    let initial_candidates = initial["snapshot"]["candidates"].as_array().unwrap().clone();
    assert_eq!(initial_candidates.iter().map(|c| c["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["editorial"]);
    let journal = f.root.join("episode.assembly.fcauthored-workflow.json");
    let before = std::fs::read(&journal).unwrap();
    let revision = f.session.revision;
    let mut next = definition();
    next["steps"][1]["settings"]["include_pacing"] = json!(true);
    let p = proposal(&mut f.session, next);
    let preview = f.session.execute("podcast.assistant.preview", p.clone()).unwrap();
    assert_eq!(preview["results"][0]["preview"]["review_invalidated"], true);
    assert_eq!(std::fs::read(&journal).unwrap(), before);
    assert_eq!(f.session.revision, revision);
    assert!(!f.root.join("episode.assembly.fcauthored-workflow.json.lock").exists());
    let render = f.session.execute("podcast.assistant.render", json!({"time":0,"request":p}));
    assert!(render.is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), before);
    let applied = f.session.execute("podcast.assistant.apply", p.clone()).unwrap();
    assert_eq!(applied["workflowSettings"], true);
    let i = inspect(&mut f.session);
    assert!(i["snapshot"]["review_token"].is_null());
    let candidates = i["snapshot"]["candidates"].as_array().unwrap();
    let by_id: BTreeMap<_, _> = candidates.iter().map(|candidate| (candidate["id"].as_str().unwrap(), candidate)).collect();
    assert_eq!(by_id.keys().copied().collect::<Vec<_>>(), vec!["editorial", "pacing", "pause-1125"]);
    for candidate in &initial_candidates {
        assert_eq!(by_id.get(candidate["id"].as_str().unwrap()).copied(), Some(candidate));
    }
    assert_eq!(by_id["pacing"]["source"], "code");
    assert_eq!(by_id["pause-1125"]["source"], "code");
    let configured_journal = std::fs::read(&journal).unwrap();
    let configured_project = f.session.project.clone();
    let configured_history = f.session.history.undo.len();
    let rejected = action(&mut f.session, "apply", json!({"review_token":old_review_token}));
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(f.session.project, configured_project);
    assert_eq!(f.session.history.undo.len(), configured_history);
    assert_eq!(std::fs::read(&journal).unwrap(), configured_journal);
    assert!(f.session.execute("podcast.assistant.apply", p).is_err());
    let restore = proposal(&mut f.session, definition());
    f.session.execute("podcast.assistant.apply", restore).unwrap();
    let i = inspect(&mut f.session);
    assert_eq!(i["snapshot"]["definition"], definition());
    assert_eq!(i["snapshot"]["candidates"], json!(initial_candidates));
    assert!(i["snapshot"]["review_token"].is_null());
}
#[test]
fn workflow_permission_identity_and_malformed_guards_preserve_journal() {
    let mut f = fixture("assistant guards");
    start(&mut f.session, definition());
    let journal = f.root.join("episode.assembly.fcauthored-workflow.json");
    let before = std::fs::read(&journal).unwrap();
    let mut next = definition();
    next["steps"][1]["settings"]["include_pacing"] = json!(true);
    let p = proposal(&mut f.session, next);
    let mut invalid = Vec::new();
    let mut q = p.clone();
    q["commands"].as_array_mut().unwrap().push(json!({"id":"markers.add","params":{}}));
    invalid.push(q);
    for op in ["review", "apply", "cancel", "start", "resume", "inspect"] {
        let mut q = p.clone();
        q["commands"][0]["params"]["op"] = json!(op);
        invalid.push(q);
    }
    let mut q = p.clone();
    q["commands"][0]["params"]["definition"]["name"] = json!("renamed");
    invalid.push(q);
    let mut q = p.clone();
    q["commands"][0]["params"]["definition"]["steps"][1]["settings"]["include_pacing"] = json!("true");
    invalid.push(q);
    let mut q = p.clone();
    q["commands"][0]["params"]["expected_run_revision"] = json!(999);
    invalid.push(q);
    let mut q = p.clone();
    q["commands"][0]["params"]["binding"]["project_path"] = json!("other.assembly");
    invalid.push(q);
    let mut q = p.clone();
    q["commands"][0]["params"]["expected_project_revision"] = json!(999);
    invalid.push(q);
    let mut q = p.clone();
    q["state"]["session"] = json!("other session");
    invalid.push(q);
    let mut q = p.clone();
    q["commands"][0]["params"] = json!("{");
    invalid.push(q);
    for q in invalid {
        assert!(f.session.execute("podcast.assistant.preview", q.clone()).is_err(), "{q}");
        assert!(f.session.execute("podcast.assistant.apply", q.clone()).is_err(), "{q}");
        assert_eq!(std::fs::read(&journal).unwrap(), before);
    }
    // Dropping a reviewed proposal (Discard/Cancel) dispatches no mutation.
    f.session.execute("podcast.assistant.preview", p.clone()).unwrap();
    drop(p);
    assert_eq!(std::fs::read(&journal).unwrap(), before);
}

#[test]
fn corrupt_workflow_sidecar_does_not_block_native_discovery() {
    let mut f = fixture("corrupt journal");
    let journal = f.root.join("episode.assembly.fcauthored-workflow.json");
    std::fs::write(&journal, b"{malformed").unwrap();
    let context = f.session.execute("podcast.assistant.context", json!({})).unwrap();
    assert_eq!(context["workflow"]["available"], false);
    assert!(f.session.execute("podcast.assistant.catalog", json!({})).is_ok());
    assert!(f.session.execute("podcast.assistant.inspect", json!({"scope":"workflow"})).is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), b"{malformed");
}

#[test]
fn native_proposal_cannot_cross_sessions_with_identical_project_and_revision() {
    let mut f = fixture("session identity");
    let c = f.session.execute("podcast.assistant.context", json!({})).unwrap();
    let track = f.session.active_sequence().unwrap().audio_tracks[0].id.0;
    let p = json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":[{"id":"timeline.setTrack","params":{"track":track,"volumeDb":-3}}]});
    let mut other = Session::new(Arc::new(FsServices));
    other.project = f.session.project.clone();
    other.state = f.session.state.clone();
    other.path = f.session.path.clone();
    other.revision = f.session.revision;
    assert_ne!(other.assistant_session_id, f.session.assistant_session_id);
    let before = other.project.clone();
    assert!(other.execute("podcast.assistant.preview", p.clone()).is_err());
    assert!(other.execute("podcast.assistant.apply", p).is_err());
    assert_eq!(other.project, before);
}

#[test]
fn external_workflow_cancel_rejects_pending_and_fresh_assistant_settings() {
    let mut f = fixture("external cancellation");
    start(&mut f.session, definition());
    let mut next = definition();
    next["steps"][1]["settings"]["include_pacing"] = json!(true);
    let pending = proposal(&mut f.session, next.clone());
    f.session.execute("podcast.assistant.preview", pending.clone()).unwrap();
    let cancelled = action(&mut f.session, "cancel", json!({}));
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    let journal = f.root.join("episode.assembly.fcauthored-workflow.json");
    let before = std::fs::read(&journal).unwrap();
    let project = f.session.project.clone();
    let undo = f.session.history.undo.len();
    assert!(f.session.execute("podcast.assistant.apply", pending).is_err());
    let fresh = proposal(&mut f.session, next);
    let preview_error = f.session.execute("podcast.assistant.preview", fresh.clone()).unwrap_err().to_string();
    assert!(preview_error.contains("cancelled") && preview_error.contains("Resume before configuring"), "{preview_error}");
    let apply_error = f.session.execute("podcast.assistant.apply", fresh).unwrap_err().to_string();
    assert!(apply_error.contains("cancelled") && apply_error.contains("Resume before configuring"), "{apply_error}");
    assert_eq!(f.session.project, project);
    assert_eq!(f.session.history.undo.len(), undo);
    assert_eq!(std::fs::read(&journal).unwrap(), before);
}
