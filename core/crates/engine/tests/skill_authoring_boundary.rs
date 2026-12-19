//! Exact saved guidance exposed to the real Assistant authoring query, without a provider call.
use assembly_engine::{
    Session,
    workflow::skills::{Library, SkillPackage, composition_guidance},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn host(session: &mut Session, args: Value) -> Value {
    let result = session.execute("workflow.graph", args).unwrap();
    assert_eq!(result["ok"], true, "{result}");
    result
}
fn save(session: &mut Session, graph: &Value) {
    let current = host(session, json!({"op":"list"}));
    host(session, json!({"op":"save","graph":graph,"expected_library_revision":current["library_revision"],"expected_project_path":current["project_path"]}));
}
fn query(session: &mut Session, id: &Value) -> Value {
    let response = session.execute("podcast.assistant.query", json!({"id":"workflow.graph","params":{"op":"load","graph_id":id}})).unwrap();
    assert_eq!(response["result"]["ok"], true, "{response}");
    response["result"]["graph"].clone()
}
#[test]
fn assistant_authoring_query_receives_exact_pinned_guidance_until_explicit_update() {
    // The canonical workflow fixture lives in the outer Assembly Pro repo (`apps/editor/docs/workflow-fixtures`);
    // read at run time so a standalone engine checkout still compiles, and skip when it is absent.
    let fixture_json = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/workflow-fixtures/modular-valid.json");
    if !fixture_json.is_file() {
        eprintln!("SKIP skill authoring boundary: {} not found (outer-repo fixture)", fixture_json.display());
        return;
    }
    let fixture = Fixture(std::env::temp_dir().join(format!("appa-skill-authoring-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst))));
    std::fs::create_dir(&fixture.0).unwrap();
    let mut session = Session::default();
    session.execute("file.newSequence", json!({"video":1,"audio":1})).unwrap();
    let project = fixture.0.join("episode.assembly");
    session.execute("file.saveAs", json!({"path":project})).unwrap();
    let original = composition_guidance().unwrap();
    let mut metadata = original.metadata.clone();
    metadata.id = "personal-authoring-fixture".into();
    metadata.required_capabilities.clear();
    let mut files = original.files.clone();
    files.insert("SKILL.md".into(), "Keep the lecturer's exact meaning.".into());
    let first = SkillPackage::from_text(metadata, files).unwrap();
    let id = first.metadata.id.clone();
    let mut library = Library::default();
    library.install(first.clone()).unwrap();
    let library_path = fixture.0.join("personal-library.json");
    library.save(&library_path).unwrap();
    let mut graph: Value = serde_json::from_slice(&std::fs::read(&fixture_json).unwrap()).unwrap();
    graph["skills"] = serde_json::to_value(std::collections::BTreeMap::from([(id.clone(), first.clone())])).unwrap();
    graph["nodes"][0]["skills"] = json!([id]);
    save(&mut session, &graph);
    let bound = host(&mut session, json!({"op":"inspect"}));
    host(
        &mut session,
        json!({"op":"start","run_id":"pinned-guidance-proof","graph":graph,"binding":bound["binding"],"expected_project_revision":bound["project_revision"]}),
    );
    let mut changed = first.files.clone();
    changed.insert("SKILL.md".into(), "Use the revised editorial instruction.".into());
    let second = SkillPackage::from_text(first.metadata.clone(), changed).unwrap();
    library.install(second.clone()).unwrap();
    library.save(&library_path).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":project})).unwrap();
    let loaded = query(&mut reopened, &graph["id"]);
    assert_eq!(loaded["skills"][&id], serde_json::to_value(&first).unwrap());
    assert_eq!(loaded["skills"][&id]["files"]["references/manual-edits.md"], first.files["references/manual-edits.md"]);
    assert_eq!(loaded["skills"][&id]["files"]["LICENSE"], first.files["LICENSE"]);
    assert_eq!(Library::load(&library_path).unwrap().packages.as_slice(), std::slice::from_ref(&second));
    graph["skills"][&id] = serde_json::to_value(&second).unwrap();
    save(&mut reopened, &graph);
    assert_eq!(query(&mut reopened, &graph["id"])["skills"][&id], serde_json::to_value(&second).unwrap());
    let run = host(&mut reopened, json!({"op":"inspect","run_id":"pinned-guidance-proof"}));
    assert_eq!(run["snapshot"]["graph"]["skills"][&id], serde_json::to_value(&first).unwrap());
    assert_ne!(first.digest, second.digest);
}
