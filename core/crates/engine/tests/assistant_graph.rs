use assembly_engine::{Session, assistant_graph};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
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
    let root = std::env::temp_dir().join(format!("appa-assistant-graph-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let mut session = Session::default();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn graph() -> Value {
    json!({"format":"appa.workflow","version":1,"id":"authored-graph","name":"Authored graph","nodes":[{"id":"source","type":"project.context","type_version":"1","settings":{},"skills":[]}],"edges":[],"outputs":[{"name":"project","node":"source","port":"project"}],"layout":{"positions":{"source":{"x":80,"y":80}}},"skills":{}})
}
fn request(session: &mut Session, params: Value) -> Value {
    let value = session.execute("workflow.graph", params).unwrap();
    assert_eq!(value["ok"], true, "{value}");
    value
}
fn proposal(session: &mut Session, graph: Value) -> Value {
    let library = request(session, json!({"op":"list"}));
    json!({"commands":[{"id":"workflow.graph","params":{"op":"save","graph":graph,"expected_library_revision":library["library_revision"],"expected_project_path":library["project_path"]}}]})
}
#[test]
fn preview_is_read_only_and_confirmed_apply_saves_the_same_human_canvas_graph() {
    let mut f = fixture();
    let graph = graph();
    let proposed = proposal(&mut f.session, graph.clone());
    let native = f.session.project.clone();
    let revision = f.session.revision;
    let history = f.session.history.undo.len();
    let project = std::fs::read(f.root.join("episode.assembly")).unwrap();
    let preview = assistant_graph::preview(&mut f.session, &proposed).unwrap();
    assert_eq!(preview["summary"]["action"], "add");
    assert_eq!(preview["after_graph"], graph);
    assert!(!f.root.join("episode.assembly.fcgraphs.json").exists());
    assert_eq!(std::fs::read(f.root.join("episode.assembly")).unwrap(), project);
    let applied = assistant_graph::apply(&mut f.session, &proposed).unwrap();
    assert_eq!(applied["applied"], 1);
    let loaded = request(&mut f.session, json!({"op":"load","graph_id":"authored-graph"}));
    // Native layout coordinates serialize as f64; compare the complete typed graph.
    assert_eq!(
        assembly_engine::workflow::graph_definition::parse(&loaded["graph"]).unwrap(),
        assembly_engine::workflow::graph_definition::parse(&graph).unwrap()
    );
    assert_eq!(f.session.project, native);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), history);
    assert_eq!(std::fs::read(f.root.join("episode.assembly")).unwrap(), project);
    assert!(assistant_graph::apply(&mut f.session, &proposed).is_err(), "Repeated proposal fails library CAS");
    // Human API can save the same representation; Assistant then reports a genuine update.
    let human = proposal(&mut f.session, graph.clone());
    request(&mut f.session, human["commands"][0]["params"].clone());
    let next = proposal(&mut f.session, graph.clone());
    let before = std::fs::read(f.root.join("episode.assembly.fcgraphs.json")).unwrap();
    assert_eq!(assistant_graph::preview(&mut f.session, &next).unwrap()["summary"]["action"], "update");
    assert_eq!(std::fs::read(f.root.join("episode.assembly.fcgraphs.json")).unwrap(), before);
}
#[test]
fn stale_library_and_project_bindings_cannot_save_or_mutate_native_state() {
    let mut f = fixture();
    let stale = proposal(&mut f.session, graph());
    let human = proposal(&mut f.session, graph());
    request(&mut f.session, human["commands"][0]["params"].clone());
    assert!(assistant_graph::preview(&mut f.session, &stale).is_err());
    let mut wrong = proposal(&mut f.session, graph());
    wrong["commands"][0]["params"]["expected_project_path"] = json!(f.root.join("other.assembly"));
    let native = f.session.project.clone();
    let bytes = std::fs::read(f.root.join("episode.assembly.fcgraphs.json")).unwrap();
    assert!(assistant_graph::apply(&mut f.session, &wrong).is_err());
    assert_eq!(std::fs::read(f.root.join("episode.assembly.fcgraphs.json")).unwrap(), bytes);
    assert_eq!(f.session.project, native);
}
#[test]
fn bad_ports_cycles_unavailable_types_and_empty_ai_drafts_are_rejected() {
    let mut f = fixture();
    let native = f.session.project.clone();
    let mut port = graph();
    port["outputs"][0]["port"] = json!("missing");
    let mut cycle = graph();
    cycle["edges"] = json!([{"from":{"node":"source","port":"project"},"to":{"node":"source","port":"project"}}]);
    let mut unavailable = graph();
    unavailable["nodes"][0]["type"] = json!("unavailable.fake");
    let mut empty = graph();
    empty["nodes"] = json!([]);
    empty["outputs"] = json!([]);
    empty["layout"]["positions"] = json!({});
    for invalid in [port, cycle, unavailable, empty] {
        let proposed = proposal(&mut f.session, invalid);
        assert!(assistant_graph::preview(&mut f.session, &proposed).is_err());
        assert!(assistant_graph::apply(&mut f.session, &proposed).is_err());
    }
    assert!(!f.root.join("episode.assembly.fcgraphs.json").exists());
    assert_eq!(f.session.project, native);
}
#[test]
fn assistant_graph_envelope_cannot_mix_native_commands_review_or_execution() {
    let mut f = fixture();
    let original = proposal(&mut f.session, graph());
    assert!(assistant_graph::contains(&original));
    for op in ["start", "review", "apply", "resume", "cancel", "configure", "save_decisions"] {
        let mut denied = original.clone();
        denied["commands"][0]["params"]["op"] = json!(op);
        assert!(assistant_graph::preview(&mut f.session, &denied).is_err());
    }
    let mut mixed = original.clone();
    mixed["commands"].as_array_mut().unwrap().push(json!({"id":"file.newBin","params":{"name":"Must not run"}}));
    assert!(assistant_graph::apply(&mut f.session, &mixed).is_err());
    for extra in ["operation", "run_id", "review_token", "shell"] {
        let mut denied = original.clone();
        denied["commands"][0]["params"][extra] = json!("forbidden");
        assert!(assistant_graph::preview(&mut f.session, &denied).is_err());
    }
    let mut string = original.clone();
    string["commands"][0]["params"] = json!("{malformed");
    assert!(assistant_graph::preview(&mut f.session, &string).is_err());
    assert!(f.session.project.items.is_empty());
    assert!(!f.root.join("episode.assembly.fcgraph-workflow.json").exists());
    let metadata = assistant_graph::catalog_variant();
    assert_eq!(metadata["op"], "save");
    assert_eq!(metadata["exclusive"], true);
    assert_eq!(metadata["paramsSchema"]["additionalProperties"], false);
}

#[test]
fn provider_json_string_parameters_match_object_semantics_and_keep_strict_guards() {
    let mut f = fixture();
    let object = proposal(&mut f.session, graph());
    let mut string = object.clone();
    string["commands"][0]["params"] = json!(object["commands"][0]["params"].to_string());
    assert_eq!(assistant_graph::preview(&mut f.session, &object).unwrap(), assistant_graph::preview(&mut f.session, &string).unwrap());
    assert!(!f.root.join("episode.assembly.fcgraphs.json").exists());
    for raw in ["{bad JSON", "[]", "null", "42", "\"nested string\""] {
        let mut invalid = object.clone();
        invalid["commands"][0]["params"] = json!(raw);
        assert!(assistant_graph::preview(&mut f.session, &invalid).is_err());
        assert!(assistant_graph::apply(&mut f.session, &invalid).is_err());
    }
    for op in ["start", "review", "apply"] {
        let mut params = object["commands"][0]["params"].clone();
        params["op"] = json!(op);
        let mut invalid = object.clone();
        invalid["commands"][0]["params"] = json!(params.to_string());
        assert!(assistant_graph::preview(&mut f.session, &invalid).is_err());
    }
    assistant_graph::apply(&mut f.session, &string).unwrap();
    let loaded = request(&mut f.session, json!({"op":"load","graph_id":"authored-graph"}));
    assert_eq!(
        assembly_engine::workflow::graph_definition::parse(&loaded["graph"]).unwrap(),
        assembly_engine::workflow::graph_definition::parse(&graph()).unwrap()
    );
    assert!(f.session.project.items.is_empty());
}
