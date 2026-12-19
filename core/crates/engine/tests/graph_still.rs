//! still.save (Save still): one PNG frame of the bound sequence, inside the project folder or an approved folder.
use assembly_engine::{
    Session,
    workflow::{graph_runtime, graph_still, node_registry},
};
use serde_json::{Value, json};
use std::path::PathBuf;

struct Fixture {
    root: PathBuf,
    s: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
/// The generated demo sequence, saved into its own folder (the project folder is an approved folder).
fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa still {tag} {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Stills")).unwrap();
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s.execute("file.saveAs", json!({"path":root.join("project.assembly")})).unwrap();
    Fixture { root, s }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}

#[test]
fn save_still_is_a_registered_pass_step() {
    let node = node_registry::catalog().into_iter().find(|n| n.id == "still.save").unwrap();
    assert!(node.executable());
    assert_eq!(node_registry::contract("still.save").unwrap().grammar, node_registry::Grammar::Pass);
    assert!(node.validate_settings(&json!({"path":"/a/b.png","at_seconds":2.0})).is_ok());
    assert!(node.validate_settings(&json!({"path":"/a/b.png","at":{"quote":"the real problem"},"overwrite":true})).is_ok());
    assert!(node.validate_settings(&json!({"at_seconds":2.0})).is_err(), "a path is required");
}

#[test]
fn save_still_writes_a_png_of_the_frame_and_refuses_unsafe_paths() {
    let mut f = fixture("direct");
    let path = f.root.join("Stills").join("thumb.png");
    let proposal = graph_still::plan(&f.s, &binding(&f.s), &json!({"path":path,"at_seconds":1.0})).unwrap();
    assert_eq!(proposal["kind"], "still-save");
    let result = graph_still::apply(&mut f.s, &proposal).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(result["bytes"].as_u64(), Some(bytes.len() as u64));
    assert!(bytes.len() > 1000, "a real frame, not an empty image: {} bytes", bytes.len());
    let q = f.s.active_sequence().unwrap();
    assert_eq!((result["width"].as_u64(), result["height"].as_u64()), (Some(u64::from(q.settings.width)), Some(u64::from(q.settings.height))));
    // Never overwrites without the setting, at plan and at apply.
    let again = |f: &Fixture, settings: Value| graph_still::plan(&f.s, &binding(&f.s), &settings);
    assert!(again(&f, json!({"path":path,"at_seconds":1.0})).unwrap_err().contains("already exists"));
    assert!(graph_still::apply(&mut f.s, &proposal).is_err(), "the file appeared after review");
    assert!(again(&f, json!({"path":path,"at_seconds":2.0,"overwrite":true})).is_ok());
    // Outside the project folder and approved folders, relative, `..`, not PNG, past the end: refused.
    let outside = std::env::temp_dir().join(format!("appa still outside {}.png", std::process::id()));
    assert!(again(&f, json!({"path":outside,"at_seconds":1.0})).unwrap_err().contains("outside"));
    assert!(again(&f, json!({"path":"thumb.png","at_seconds":1.0})).is_err());
    assert!(again(&f, json!({"path":f.root.join("Stills/../../x.png"),"at_seconds":1.0})).is_err());
    assert!(again(&f, json!({"path":f.root.join("thumb.jpg"),"at_seconds":1.0})).unwrap_err().contains("PNG"));
    assert!(again(&f, json!({"path":f.root.join("late.png"),"at_seconds":86000.0})).unwrap_err().contains("past the end"));
    assert!(again(&f, json!({"path":f.root.join("none.png")})).is_err(), "a time is required");
    assert!(!outside.exists());
}

/// Through the runtime: project.context -> still.save -> review -> apply; no project change, no undo.
#[test]
fn runtime_saves_the_still_after_review() {
    let mut f = fixture("runtime");
    let path = f.root.join("thumb.png");
    let graph = json!({"format":"appa.workflow","version":1,"id":"still","name":"Still","nodes":[
        {"id":"project","type":"project.context","type_version":"1","settings":{},"skills":[]},
        {"id":"still","type":"still.save","type_version":"1","settings":{"path":path,"at_seconds":0.5},"skills":[]},
        {"id":"review","type":"review.native","type_version":"1","settings":{},"skills":[]},
        {"id":"apply","type":"native.apply","type_version":"1","settings":{},"skills":[]}],
      "edges":[{"from":{"node":"project","port":"project"},"to":{"node":"still","port":"project"}},
               {"from":{"node":"still","port":"proposal"},"to":{"node":"review","port":"proposal"}},
               {"from":{"node":"review","port":"reviewed"},"to":{"node":"apply","port":"reviewed"}}],
      "outputs":[{"name":"still","node":"apply","port":"result"}]});
    let request = |s: &mut Session, p: Value| graph_runtime::request(s, &p).unwrap();
    let action = |s: &mut Session, op: &str, extra: Value| {
        let i = graph_runtime::request(s, &json!({"op":"inspect"})).unwrap();
        let mut p = json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        graph_runtime::request(s, &p).unwrap()
    };
    let bound = request(&mut f.s, json!({"op":"inspect"}));
    let started = request(
        &mut f.s,
        json!({"op":"start","run_id":"still","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}),
    );
    assert_eq!(started["ok"], true, "{started}");
    let waiting = action(&mut f.s, "poll", json!({}))["snapshot"].clone();
    assert_eq!(waiting["status"], "awaiting_review", "{waiting}");
    assert!(!path.exists(), "nothing is written before review");
    assert_eq!(action(&mut f.s, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let i = request(&mut f.s, json!({"op":"inspect"}));
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply").unwrap()["review_token"].clone();
    let undo = f.s.history.undo.len();
    let applied = action(&mut f.s, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(action(&mut f.s, "poll", json!({}))["snapshot"]["status"], "succeeded");
    assert_eq!(&std::fs::read(&path).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(f.s.history.undo.len(), undo, "a still changes no project data");
}
