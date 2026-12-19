use assembly_engine::{Session, workflow::graph_map};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-map-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Map target","width":1920,"height":1080,"fps":30,"video":1,"audio":1})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("map.assembly")})).unwrap();
    Fixture { root, s }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}
fn options() -> Value {
    json!({"mode":"sample","objective":"Explain the supplied sample location","label":"Synthetic offline map","fps":30})
}
fn output(f: &Fixture, name: &str) -> PathBuf {
    PathBuf::from(format!("{}.fcgraph-jobs", f.s.path.as_deref().unwrap())).join(name)
}
/// The map worker script lives in the outer Assembly Pro repo (`apps/editor/scripts`); the public engine tree
/// alone does not have it, so the tests that run it skip there.
fn worker_missing() -> bool {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../scripts/graph-map-worker.mjs");
    if path.is_file() {
        return false;
    }
    eprintln!("SKIP graph map worker: {} not found (outer-repo script)", path.display());
    true
}
#[test]
fn actual_node_sample_produces_verified_native_scene_proposal_without_live_edits_or_human_approval() {
    if worker_missing() {
        return;
    }
    let mut f = fixture();
    let root = output(&f, "sample-attempt-1");
    let before = f.s.project.clone();
    let revision = f.s.revision;
    let undo = f.s.history.undo.len();
    let bound = binding(&f.s);
    let proposal = graph_map::prepare(&mut f.s, &bound, &options(), &root, &AtomicBool::new(false)).unwrap();
    assert_eq!(proposal["kind"], "import-scenes");
    assert_eq!(proposal["machine_prepared"], true);
    assert_eq!(proposal["review_required"], true);
    assert_eq!(proposal["map_preparation"]["mode"], "sample");
    assert_eq!(proposal["map_preparation"]["approval"], "pending_human_review");
    assert!(proposal.get("approved").is_none());
    assert!(proposal["summary"].as_str().unwrap().contains("Synthetic"));
    assert!(proposal["map_preparation"]["warnings"][0].as_str().unwrap().contains("not a geographic map"));
    assert_eq!(proposal["request"]["commands"].as_array().unwrap().len(), 1);
    assert_eq!(proposal["request"]["commands"][0]["id"], "podcast.graphic.importScene");
    assert_eq!(proposal["request"]["commands"][0]["params"]["scene"]["source"]["format"], "appa-prepared-map-v1");
    assert!(proposal["file_bindings"].as_object().unwrap().len() >= 2);
    assert!(root.join("map-result.json").is_file());
    assert!(root.join("scene-bundle.json").is_file());
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.revision, revision);
    assert_eq!(f.s.history.undo.len(), undo);
    assert!(graph_map::prepare(&mut f.s, &bound, &options(), &root, &AtomicBool::new(false)).unwrap_err().contains("fresh"));
}
#[test]
fn settings_binding_path_and_cancellation_fail_before_creating_owned_output() {
    let mut f = fixture();
    let bound = binding(&f.s);
    let path = output(&f, "invalid");
    for settings in [
        json!({"objective":"Goal","label":"Label","fps":30}),
        json!({"mode":"live","objective":"Goal","label":"Label","fps":30}),
        json!({"mode":"sample","objective":"Goal","label":"Label","fps":0}),
        json!({"mode":"sample","objective":"Goal","label":"Label","fps":30,"script":"other.js"}),
    ] {
        assert!(graph_map::prepare(&mut f.s, &bound, &settings, &path, &AtomicBool::new(false)).is_err());
        assert!(!path.exists());
    }
    assert!(graph_map::prepare(&mut f.s, &bound, &options(), &path, &AtomicBool::new(true)).unwrap_err().contains("cancelled"));
    assert!(!path.exists());
    let mut stale = bound.clone();
    stale["project_revision"] = json!(0);
    assert!(graph_map::prepare(&mut f.s, &stale, &options(), &path, &AtomicBool::new(false)).unwrap_err().contains("revision"));
    assert!(graph_map::prepare(&mut f.s, &bound, &options(), &f.root.join("unowned-output"), &AtomicBool::new(false)).unwrap_err().contains("owned"));
}
#[test]
fn supplied_sample_plan_is_bound_to_actual_file_bytes_and_invalid_json_is_not_executed() {
    if worker_missing() {
        return;
    }
    let mut f = fixture();
    let plan = f.root.join("plan.json");
    std::fs::write(&plan, b"not json").unwrap();
    let mut settings = options();
    settings["plan_path"] = json!(plan);
    let root = output(&f, "bad-plan");
    let bound = binding(&f.s);
    assert!(graph_map::prepare(&mut f.s, &bound, &settings, &root, &AtomicBool::new(false)).unwrap_err().contains("JSON"));
    assert!(!root.exists());
    // An empty sample override uses the same explicit offline fixture defaults.
    std::fs::write(&plan, b"{}").unwrap();
    let supplied_root = output(&f, "supplied-plan");
    let proposal = graph_map::prepare(&mut f.s, &bound, &settings, &supplied_root, &AtomicBool::new(false)).unwrap();
    let actual = std::fs::canonicalize(plan).unwrap();
    assert_eq!(proposal["file_bindings"][actual.to_str().unwrap()].as_str().unwrap().len(), 64);
}
#[test]
fn cancellation_during_node_preparation_stops_the_attempt_without_native_publication() {
    if worker_missing() {
        return;
    }
    let mut f = fixture();
    let root = output(&f, "cancel-running");
    let watched = root.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let before = f.s.project.clone();
    let bound = binding(&f.s);
    let watcher = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if std::fs::metadata(watched.join("map-worker.log")).is_ok_and(|m| m.len() > 0) {
                worker_cancel.store(true, Ordering::Release);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        worker_cancel.store(true, Ordering::Release);
    });
    let result = graph_map::prepare(&mut f.s, &bound, &options(), &root, &cancel);
    watcher.join().unwrap();
    assert!(result.unwrap_err().contains("cancelled"));
    assert_eq!(f.s.project, before);
}
