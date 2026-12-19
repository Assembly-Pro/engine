use assembly_engine::workflow::{graph_experiments, graph_runtime};
use assembly_engine::{FsServices, Session};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static NEXT: AtomicUsize = AtomicUsize::new(0);
// The preparation worker pool is process-global (bounded slots); serialize the
// tests that actually start workers so parallel runs in this binary never contend.
static POOL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn pool_guard() -> std::sync::MutexGuard<'static, ()> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

fn request(session: &mut Session, value: Value) -> Value {
    graph_runtime::request(session, &value).expect("workflow request")
}

fn graph() -> Value {
    json!({
        "format":"appa.workflow","version":1,"id":"lecture-test","name":"Lecture",
        "nodes":[
            {"id":"source","type":"artifact.supplied","type_version":"1","settings":{"path":"/missing/scene.json","contract":"scene-bundle"},"skills":[]},
            {"id":"review","type":"review.artifact","type_version":"1","settings":{},"skills":[]},
            {"id":"project","type":"project.context","type_version":"1","settings":{},"skills":[]},
            {"id":"construct","type":"lecture.scenes.plan","type_version":"1","settings":{"text_size_scale":1.0},"skills":[]}
        ],
        "edges":[
            {"from":{"node":"source","port":"artifact"},"to":{"node":"review","port":"artifact"}},
            {"from":{"node":"review","port":"approved"},"to":{"node":"construct","port":"authored"}},
            {"from":{"node":"project","port":"project"},"to":{"node":"construct","port":"project"}}
        ],"outputs":[],"layout":{"positions":{}},"skills":{}
    })
}

struct LectureFixture {
    root: std::path::PathBuf,
    session: Session,
    bundle: std::path::PathBuf,
}
impl Drop for LectureFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn lecture_fixture() -> LectureFixture {
    let root = std::env::temp_dir().join(format!("appa-runtime-experiment-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).expect("fixture dir");
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 8 * 8000], 1, 8000)).expect("audio");
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").expect("transcript");
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"lecture-fixture","title":"Synthetic lecture","durationSeconds":8,"sources":[{"id":"voice","role":"audio","file":"voice.wav"}]},"edits":[]})).expect("analysis")).expect("analysis file");
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).expect("import");
    session.execute("file.saveAs", json!({"path":root.join("lecture.assembly")})).expect("save");
    let q = session.active_sequence().expect("sequence");
    let scenes: Vec<_>=[("first",1.0),("second",4.0)].into_iter().map(|(id,start)|json!({"id":id,"source_id":format!("source-{id}"),"start":start,"end":start+2.0,"title":id,"scene":{"version":2,"width":q.settings.width,"height":q.settings.height,"fps":q.settings.frame_rate.as_f64(),"duration":2,"source":{"format":"synthetic-authored-lecture"},"layers":[{"key":"title","name":"Title","kind":"text","text":id,"font":"Arial","style":"Regular","size":36,"position":[320,180],"fill":[1,1,1,1]}]}})).collect();
    let bundle = root.join("scenes.json");
    std::fs::write(&bundle, serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":scenes})).expect("bundle")).expect("bundle file");
    LectureFixture { root, session, bundle }
}
fn lecture_graph(f: &LectureFixture, scale: f64) -> Value {
    let mut value = graph();
    value["nodes"][0]["settings"]["path"] = json!(f.bundle);
    value["nodes"][3]["settings"]["text_size_scale"] = json!(scale);
    value
}
fn inspect_section(f: &mut LectureFixture, graph: &Value, base: Option<&str>) -> Value {
    let binding = request(&mut f.session, json!({"op":"inspect"}))["binding"].clone();
    let inspected = request(&mut f.session, json!({"op":"experiment_inspect","graph":graph,"node_id":"construct","binding":binding,"base_run_id":base}));
    assert_eq!(inspected["ok"], true, "{inspected}");
    inspected
}
fn start_attempt(f: &mut LectureFixture, graph: &Value, id: &str, base: Option<&str>) -> Value {
    let inspected = inspect_section(f, graph, base);
    assert_eq!(inspected["can_start"], true, "{inspected}");
    let binding = request(&mut f.session, json!({"op":"inspect"}))["binding"].clone();
    let revision = f.session.revision;
    let started = request(
        &mut f.session,
        json!({"op":"experiment_start","graph":graph,"node_id":"construct","scene_id":"first","run_id":id,"binding":binding,"base_run_id":base,"expected_project_revision":revision,"expected_input_identity":inspected["input_identity"],"approved_artifact_sha256":inspected["approved_artifact_sha256"]}),
    );
    assert_eq!(started["ok"], true, "{started}");
    started
}
fn finish_attempt(f: &mut LectureFixture, mut value: Value) -> Value {
    for _ in 0..400 {
        if value["snapshot"]["status"] != "preparing" {
            return value;
        }
        std::thread::sleep(Duration::from_millis(20));
        let revision = f.session.revision;
        value = request(
            &mut f.session,
            json!({"op":"experiment_poll","run_id":value["snapshot"]["run_id"],"expected_run_revision":value["snapshot"]["revision"],"expected_project_revision":revision}),
        );
        assert_eq!(value["ok"], true, "{value}");
    }
    panic!("Experiment did not finish within the bounded test interval: {value}");
}

#[test]
fn real_attempts_are_retained_with_distinct_pixels_and_no_active_run_change() {
    let _pool = pool_guard();
    let mut f = lecture_fixture();
    let before = f.session.project.clone();
    let undo = f.session.history.undo.len();
    let binding = request(&mut f.session, json!({"op":"inspect"}))["binding"].clone();
    let production = json!({"format":"appa.workflow","version":1,"id":"production","name":"Production","nodes":[{"id":"project","type":"project.context","type_version":"1","settings":{},"skills":[]}],"edges":[],"outputs":[]});
    let revision = f.session.revision;
    let prod = request(&mut f.session, json!({"op":"start","run_id":"production-1","graph":production,"binding":binding,"expected_project_revision":revision}));
    assert_eq!(prod["ok"], true, "{prod}");
    let a_graph = lecture_graph(&f, 1.0);
    let started_a = start_attempt(&mut f, &a_graph, "attempt-a", None);
    let a = finish_attempt(&mut f, started_a);
    assert_eq!(a["snapshot"]["status"], "succeeded", "{a}");
    let mut b_graph = lecture_graph(&f, 1.5);
    b_graph["nodes"].as_array_mut().expect("nodes").push(json!({"id":"unrelated","type":"project.context","type_version":"1","settings":{},"skills":[]}));
    b_graph["layout"] = json!({"positions":{"unrelated":{"x":12.0,"y":34.0}}});
    let started_b = start_attempt(&mut f, &b_graph, "attempt-b", Some("attempt-a"));
    let b = finish_attempt(&mut f, started_b);
    assert_eq!(b["snapshot"]["status"], "succeeded", "{b}");
    assert_ne!(a["snapshot"]["experiment"]["outcome"]["preview"]["sha256"], b["snapshot"]["experiment"]["outcome"]["preview"]["sha256"]);
    assert_eq!(a["snapshot"]["experiment"]["input_identity"], b["snapshot"]["experiment"]["input_identity"]);
    assert_eq!(f.session.project, before);
    assert_eq!(f.session.history.undo.len(), undo);
    assert_eq!(request(&mut f.session, json!({"op":"inspect"}))["active_run_id"], "production-1");
    let revision = f.session.revision;
    let forbidden = request(
        &mut f.session,
        json!({"op":"apply","run_id":"attempt-a","node_id":"construct","expected_run_revision":a["snapshot"]["revision"],"expected_project_revision":revision,"review_token":"none"}),
    );
    assert_eq!(forbidden["error"]["code"], "revision_conflict");
    assert_eq!(f.session.project, before);
    let old = request(&mut f.session, json!({"op":"experiment_inspect_run","run_id":"attempt-a"}));
    assert_eq!(old["snapshot"]["experiment"]["authoring_graph"], a_graph);
    assert_eq!(old["snapshot"]["experiment"]["outcome"]["contract"], "lecture-scene-experiment/1");
    let started_c = start_attempt(&mut f, &a_graph, "attempt-c", Some("attempt-a"));
    let revision = f.session.revision;
    let cancelled = request(
        &mut f.session,
        json!({"op":"experiment_cancel","run_id":"attempt-c","expected_run_revision":started_c["snapshot"]["revision"],"expected_project_revision":revision}),
    );
    assert_eq!(cancelled["snapshot"]["status"], "cancelled", "{cancelled}");
    assert_eq!(request(&mut f.session, json!({"op":"experiment_inspect_run","run_id":"attempt-a"}))["snapshot"]["status"], "succeeded");
    f.session.execute("file.save", json!({})).expect("save again");
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("lecture.assembly")})).expect("reopen");
    assert_eq!(request(&mut reopened, json!({"op":"experiment_inspect_run","run_id":"attempt-a"}))["snapshot"]["experiment"]["authoring_graph"], a_graph);
    assert_eq!(request(&mut reopened, json!({"op":"experiment_list","graph_id":"lecture-test"}))["runs"].as_array().map(Vec::len), Some(3));
    let mut changed: Value = serde_json::from_slice(&std::fs::read(&f.bundle).expect("bundle bytes")).expect("bundle value");
    changed["scenes"][0]["scene"]["layers"][0]["text"] = json!("New upstream source");
    std::fs::write(&f.bundle, serde_json::to_vec(&changed).expect("changed source")).expect("write source");
    let stale = inspect_section(&mut f, &a_graph, Some("attempt-a"));
    assert_eq!(stale["can_start"], false);
    assert!(stale["prerequisites"].as_array().is_some_and(|items| items.iter().any(|item| item["status"] == "stale")));
    assert_eq!(request(&mut f.session, json!({"op":"experiment_inspect_run","run_id":"attempt-a"}))["snapshot"]["status"], "succeeded");
    let filename = format!("{:x}.json", Sha256::digest(b"attempt-a"));
    let path = f.root.join("lecture.assembly.fcgraph-runs").join(filename);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).expect("saved attempt")).expect("saved JSON");
    saved["experiment"]["outcome"]["preview"]["sha256"] = json!("tampered");
    std::fs::write(&path, serde_json::to_vec(&saved).expect("tampered JSON")).expect("tampered file");
    let rejected = request(&mut f.session, json!({"op":"experiment_inspect_run","run_id":"attempt-a"}));
    assert_eq!(rejected["error"]["code"], "invalid_journal");
}

#[test]
fn inspect_exposes_missing_source_without_creating_or_mutating_a_run() {
    let root = std::env::temp_dir().join(format!("appa-experiment-inspect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("fixture dir");
    let mut session = Session::new(Arc::new(FsServices));
    session.execute("file.saveAs", json!({"path":root.join("project.assembly")})).expect("save project");
    let original = session.project.clone();
    let binding = request(&mut session, json!({"op":"inspect"}))["binding"].clone();
    let inspected = request(&mut session, json!({"op":"experiment_inspect","graph":graph(),"node_id":"construct","binding":binding}));
    assert_eq!(inspected["ok"], true, "{inspected}");
    assert_eq!(inspected["can_start"], false);
    assert_eq!(inspected["manual_authoring"], true);
    assert!(inspected["prerequisites"].as_array().is_some_and(|items| items.iter().any(|item| item["node_id"] == "source")));
    assert_eq!(session.project, original);
    assert!(request(&mut session, json!({"op":"inspect"}))["snapshot"].is_null());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn wrong_port_and_wrong_contract_cannot_be_started() {
    let root = std::env::temp_dir().join(format!("appa-experiment-ports-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("fixture dir");
    let mut session = Session::new(Arc::new(FsServices));
    session.execute("file.saveAs", json!({"path":root.join("project.assembly")})).expect("save project");
    let binding = request(&mut session, json!({"op":"inspect"}))["binding"].clone();
    let mut wrong = graph();
    wrong["edges"][1]["from"]["port"] = json!("artifact");
    wrong["nodes"][0]["settings"]["contract"] = json!("montage-plan");
    let inspected = request(&mut session, json!({"op":"experiment_inspect","graph":wrong.clone(),"node_id":"construct","binding":binding.clone()}));
    assert_eq!(inspected["can_start"], false);
    assert!(inspected["prerequisites"].as_array().is_some_and(|items| items.iter().any(|item| item["status"] == "missing")));
    let revision = session.revision;
    let start = request(
        &mut session,
        json!({"op":"experiment_start","graph":wrong,"node_id":"construct","scene_id":"scene-1","run_id":"attempt-1","binding":binding,"expected_project_revision":revision,"expected_input_identity":inspected["input_identity"],"approved_artifact_sha256":"ignored"}),
    );
    assert_eq!(start["error"]["code"], "stale_prerequisites");
    assert!(request(&mut session, json!({"op":"inspect"}))["snapshot"].is_null());
    let _ = std::fs::remove_dir_all(root);
}

fn role_bundle(f: &LectureFixture, role: &str, name: &str) -> std::path::PathBuf {
    let q = f.session.active_sequence().expect("sequence");
    let scenes: Vec<_> = [("first", 1.0), ("second", 4.0)]
        .into_iter()
        .map(|(id, start)| json!({"id":id,"source_id":format!("source-{id}"),"role":role,"start":start,"end":start+2.0,"title":id,"scene":{"version":2,"width":q.settings.width,"height":q.settings.height,"fps":q.settings.frame_rate.as_f64(),"duration":2,"source":{"format":"synthetic-authored-lecture"},"layers":[{"key":"title","name":"Title","kind":"text","text":id,"font":"Arial","style":"Regular","size":36,"position":[320,180],"fill":[1,1,1,1]}]}}))
        .collect();
    let path = f.root.join(name);
    std::fs::write(&path, serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":scenes})).expect("bundle")).expect("bundle file");
    path
}
fn role_graph(bundle: &std::path::Path, node_type: &str, graph_id: &str) -> Value {
    json!({
        "format":"appa.workflow","version":1,"id":graph_id,"name":"Lecture",
        "nodes":[
            {"id":"source","type":"artifact.supplied","type_version":"1","settings":{"path":bundle,"contract":"scene-bundle"},"skills":[]},
            {"id":"review","type":"review.artifact","type_version":"1","settings":{},"skills":[]},
            {"id":"project","type":"project.context","type_version":"1","settings":{},"skills":[]},
            {"id":"construct","type":node_type,"type_version":"1","settings":{},"skills":[]}
        ],
        "edges":[
            {"from":{"node":"source","port":"artifact"},"to":{"node":"review","port":"artifact"}},
            {"from":{"node":"review","port":"approved"},"to":{"node":"construct","port":"authored"}},
            {"from":{"node":"project","port":"project"},"to":{"node":"construct","port":"project"}}
        ],"outputs":[],"layout":{"positions":{}},"skills":{}
    })
}

#[test]
fn band_and_chapters_experiments_run_end_to_end_with_role_pinned() {
    let _pool = pool_guard();
    for (node_type, role, graph_id) in [("lecture.band.plan", "lecture-band", "band-test"), ("lecture.chapters.plan", "chapter-card", "chapters-test")] {
        let mut f = lecture_fixture();
        let bundle = role_bundle(&f, role, "role-bundle.json");
        let g = role_graph(&bundle, node_type, graph_id);
        let started = start_attempt(&mut f, &g, "attempt", None);
        assert_eq!(started["snapshot"]["experiment"]["role"], role, "{started}");
        let done = finish_attempt(&mut f, started);
        assert_eq!(done["snapshot"]["status"], "succeeded", "{done}");
        assert_eq!(done["snapshot"]["experiment"]["outcome"]["contract"], "lecture-scene-experiment/1");
        assert_eq!(done["snapshot"]["experiment"]["outcome"]["role"], role, "{done}");
        assert_eq!(done["snapshot"]["experiment"]["outcome"]["scene_id"], "first");
        // Band/chapters adapters take no settings; construction stays the neutral default.
        assert_eq!(done["snapshot"]["experiment"]["outcome"]["settings"], json!({"text_size_scale":1.0}));
    }
}

#[test]
fn inspect_still_rejects_a_non_lecture_construction_step() {
    let mut f = lecture_fixture();
    let g = lecture_graph(&f, 1.0);
    let binding = request(&mut f.session, json!({"op":"inspect"}))["binding"].clone();
    let rejected = request(&mut f.session, json!({"op":"experiment_inspect","graph":g,"node_id":"project","binding":binding}));
    assert_eq!(rejected["error"]["code"], "unsupported_experiment", "{rejected}");
}

#[test]
fn band_experiment_rejects_a_text_size_scale_setting() {
    let mut f = lecture_fixture();
    let bundle = role_bundle(&f, "lecture-band", "role-bundle.json");
    let mut g = role_graph(&bundle, "lecture.band.plan", "band-reject");
    g["nodes"][3]["settings"] = json!({"text_size_scale":1.5});
    let binding = request(&mut f.session, json!({"op":"inspect"}))["binding"].clone();
    let rejected = request(&mut f.session, json!({"op":"experiment_inspect","graph":g,"node_id":"construct","binding":binding}));
    assert_eq!(rejected["error"]["code"], "invalid_settings", "{rejected}");
}

#[test]
fn experiment_snapshot_without_role_deserializes_as_none() {
    let _pool = pool_guard();
    let mut f = lecture_fixture();
    let bundle = role_bundle(&f, "lecture-band", "role-bundle.json");
    let g = role_graph(&bundle, "lecture.band.plan", "band-serde");
    let started = start_attempt(&mut f, &g, "attempt", None);
    let done = finish_attempt(&mut f, started);
    let experiment = done["snapshot"]["experiment"].clone();
    assert_eq!(experiment["role"], "lecture-band", "{experiment}");
    let current: graph_experiments::Experiment = serde_json::from_value(experiment.clone()).expect("current snapshot");
    assert_eq!(current.role.as_deref(), Some("lecture-band"));
    let mut legacy = experiment;
    legacy.as_object_mut().expect("object").remove("role");
    let parsed: graph_experiments::Experiment = serde_json::from_value(legacy).expect("legacy snapshot without role");
    assert!(parsed.role.is_none());
}
