//! Public Assistant routes against the real pinned graph host, never a mocked save.
use assembly_engine::{Session, workflow::graph_definition};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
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
    let root = std::env::temp_dir().join(format!("appa-assistant-graph-integration-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let mut s = Session::default();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, s }
}
/// The canonical workflow fixtures live in the outer Assembly Pro repo (`apps/editor/docs/workflow-fixtures`),
/// read at run time so a standalone engine checkout still compiles. `None` after a one-line skip notice when absent.
fn fixture_path() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/workflow-fixtures/modular-valid.json");
    if path.is_file() {
        return Some(path);
    }
    eprintln!("SKIP assistant graph integration: {} not found (outer-repo fixture)", path.display());
    None
}
fn graph() -> Value {
    serde_json::from_slice(&std::fs::read(fixture_path().expect("outer-repo workflow fixture")).unwrap()).unwrap()
}
fn host(s: &mut Session, p: Value) -> Value {
    let r = s.execute("workflow.graph", p).unwrap();
    assert_eq!(r["ok"], true, "{r}");
    r
}
fn proposal(s: &mut Session, definition: Value) -> Value {
    let library = host(s, json!({"op":"list"}));
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":[{"id":"workflow.graph","params":{"op":"save","graph":definition,"expected_library_revision":library["library_revision"],"expected_project_path":library["project_path"]}}]})
}
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out)
            } else {
                out.insert(p.strip_prefix(root).unwrap().to_path_buf(), std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}
fn native(s: &Session) -> Value {
    json!({"project":s.project,"state":s.state,"revision":s.revision,"undo":s.history.undo.len(),"redo":s.history.redo.len(),"epoch":s.assistant_project_epoch})
}
fn rejected(f: &mut Fixture, p: Value) {
    let before = native(&f.s);
    let disk = files(&f.root);
    for endpoint in ["podcast.assistant.preview", "podcast.assistant.apply"] {
        assert!(f.s.execute(endpoint, p.clone()).is_err(), "accepted {endpoint}: {p}");
        assert_eq!(native(&f.s), before);
        assert_eq!(files(&f.root), disk);
    }
}
#[test]
fn discovery_exposes_bounded_graph_context_and_an_exclusive_save_variant() {
    let mut empty = Session::default();
    let c = empty.execute("podcast.assistant.context", json!({})).unwrap();
    assert!(c["sequence"].is_null());
    assert_eq!(c["workflowGraph"]["catalog"]["available"], true);
    assert_eq!(c["workflowGraph"]["library"]["available"], false);
    let mut f = fixture();
    let before = native(&f.s);
    let disk = files(&f.root);
    let c = f.s.execute("podcast.assistant.context", json!({})).unwrap();
    assert_eq!(c["workflowGraph"]["library"]["available"], true);
    assert_eq!(c["workflowGraph"]["library"]["library_revision"], 0);
    assert!(c["workflowGraph"]["catalog"]["node_types"].as_array().unwrap().len() <= 64);
    assert_eq!(c["workflowGraph"]["catalog"]["node_types_truncated"], false);
    let catalog = f.s.execute("podcast.assistant.catalog", json!({"query":"workflow.graph"})).unwrap();
    let row = catalog["entries"].as_array().unwrap().iter().find(|r| r["id"] == "workflow.graph").unwrap();
    assert_eq!(row["proposalAllowed"], false);
    assert_eq!(row["queryPermission"], "operation-subset");
    assert_eq!(row["queryOperations"], json!(["catalog", "list", "load", "validate"]));
    assert_eq!(row["assistantProposalVariant"]["op"], "save");
    assert_eq!(row["assistantProposalVariant"]["exclusive"], true);
    assert!(row["parameterSchema"].is_null());
    assert_eq!(native(&f.s), before);
    assert_eq!(files(&f.root), disk);
}
#[test]
fn preview_object_and_string_save_without_writes_then_user_apply_uses_real_host() {
    if fixture_path().is_none() {
        return;
    }
    let mut f = fixture();
    f.s.execute("file.newBin", json!({"name":"Native Undo proof"})).unwrap();
    let p = proposal(&mut f.s, graph());
    let before = native(&f.s);
    let disk = files(&f.root);
    let object = f.s.execute("podcast.assistant.preview", p.clone()).unwrap();
    let mut string = p.clone();
    string["commands"][0]["params"] = json!(p["commands"][0]["params"].to_string());
    assert_eq!(f.s.execute("podcast.assistant.preview", string.clone()).unwrap(), object);
    assert_eq!(object["workflowGraph"], true);
    assert_eq!(object["summary"]["native_changes"], false);
    assert_eq!(object["summary"]["execution_started"], false);
    assert_eq!(native(&f.s), before);
    assert_eq!(files(&f.root), disk);
    let applied = f.s.execute("podcast.assistant.apply", string).unwrap();
    assert_eq!(applied["workflowGraph"], true);
    assert_eq!(native(&f.s), before);
    let loaded = host(&mut f.s, json!({"op":"load","graph_id":graph()["id"]}));
    assert_eq!(graph_definition::parse(&loaded["graph"]).unwrap(), graph_definition::parse(&graph()).unwrap());
    let graph_bytes = std::fs::read(f.root.join("episode.assembly.fcgraphs.json")).unwrap();
    f.s.undo().unwrap();
    assert_eq!(std::fs::read(f.root.join("episode.assembly.fcgraphs.json")).unwrap(), graph_bytes, "native Undo must not undo graph library saves");
    assert!(!f.root.join("episode.assembly.fcgraph-workflow.json").exists(), "definition save cannot start a run");
}
#[test]
fn stale_native_identity_and_library_bindings_cannot_save() {
    if fixture_path().is_none() {
        return;
    }
    let mut f = fixture();
    let stale = proposal(&mut f.s, graph());
    host(&mut f.s, stale["commands"][0]["params"].clone());
    rejected(&mut f, stale);
    let good = proposal(&mut f.s, graph());
    for field in ["revision", "state", "sequence"] {
        let mut bad = good.clone();
        bad[field] = match field {
            "revision" => json!(0),
            "state" => json!({}),
            _ => json!(17),
        };
        rejected(&mut f, bad);
    }
    let mut epoch = good.clone();
    epoch["state"]["projectEpoch"] = json!(999);
    rejected(&mut f, epoch);
    let mut path = good.clone();
    path["commands"][0]["params"]["expected_project_path"] = json!(f.root.join("other.assembly"));
    rejected(&mut f, path);
    f.s.mixrec.seq = Some(assembly_project::ItemId(999));
    rejected(&mut f, good);
}
#[test]
fn invalid_mixed_and_execution_proposals_and_render_never_touch_sidecars() {
    if fixture_path().is_none() {
        return;
    }
    let mut f = fixture();
    f.s.execute("file.newSequence", json!({"video":1,"audio":1})).unwrap();
    let good = proposal(&mut f.s, graph());
    for op in ["catalog", "list", "load", "validate", "start", "inspect", "review", "apply", "resume", "cancel"] {
        for string in [false, true] {
            let mut denied = good.clone();
            denied["commands"][0]["params"]["op"] = json!(op);
            if string {
                denied["commands"][0]["params"] = json!(denied["commands"][0]["params"].to_string());
            }
            rejected(&mut f, denied);
        }
    }
    let mut mixed = good.clone();
    mixed["commands"].as_array_mut().unwrap().push(json!({"id":"file.newBin","params":{"name":"Must not run"}}));
    rejected(&mut f, mixed);
    let mut invalid = good.clone();
    invalid["commands"][0]["params"]["graph"]["outputs"][0]["port"] = json!("missing");
    rejected(&mut f, invalid);
    for raw in ["{bad", "[]", "null", "42"] {
        let mut bad = good.clone();
        bad["commands"][0]["params"] = json!(raw);
        rejected(&mut f, bad);
    }
    let mut large = good.clone();
    large["padding"] = json!("x".repeat(1024 * 1024));
    rejected(&mut f, large);
    let before = native(&f.s);
    let disk = files(&f.root);
    let error = f.s.execute("podcast.assistant.render", json!({"time":0,"request":good})).unwrap_err().to_string();
    assert!(error.contains("graph library"));
    assert_eq!(native(&f.s), before);
    assert_eq!(files(&f.root), disk);
}
#[test]
fn graph_queries_are_exact_bounded_reads_and_never_execution_or_save() {
    if fixture_path().is_none() {
        return;
    }
    let mut f = fixture();
    let p = proposal(&mut f.s, graph());
    f.s.execute("podcast.assistant.apply", p).unwrap();
    let before = native(&f.s);
    let disk = files(&f.root);
    for params in [json!({"op":"catalog"}), json!({"op":"list"}), json!({"op":"load","graph_id":graph()["id"]}), json!({"op":"validate","graph":graph()})] {
        let r = f.s.execute("podcast.assistant.query", json!({"id":"workflow.graph","params":params})).unwrap();
        assert_eq!(r["result"]["ok"], true);
    }
    for params in [
        json!({"op":"save","graph":graph()}),
        json!({"op":"start"}),
        json!({"op":"review"}),
        json!({"op":"apply"}),
        json!({"op":"resume"}),
        json!({"op":"cancel"}),
        json!({"op":"inspect"}),
        json!({"op":"list","graph_id":"extra"}),
        json!({"op":"load"}),
        json!({"op":"load","graph_id":5}),
        json!({"op":"validate","graph":null}),
        json!({"op":"validate","graph":{},"padding":"x".repeat(65536)}),
    ] {
        assert!(f.s.execute("podcast.assistant.query", json!({"id":"workflow.graph","params":params})).is_err());
        assert_eq!(native(&f.s), before);
        assert_eq!(files(&f.root), disk);
    }
    assert_eq!(native(&f.s), before);
    assert_eq!(files(&f.root), disk);
}
