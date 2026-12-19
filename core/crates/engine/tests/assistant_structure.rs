//! Structural Run authorization must not grant design approval or discard later review choices.
use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime;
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
    let root = std::env::temp_dir().join(format!("appa-assistant-structure-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"structure","title":"Structure","durationSeconds":6,
        "sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let transcript = json!({"words":[{"word":"Hello","start":0.5,"end":1.0,"speaker":0},
        {"word":"this","start":1.1,"end":1.5,"speaker":0},{"word":"episode","start":1.6,"end":2.0,"speaker":0}]});
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&transcript).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn request(s: &mut Session, params: Value) -> Value {
    graph_runtime::request(s, &params).unwrap()
}
fn inspect(s: &mut Session) -> Value {
    let out = request(s, json!({"op":"inspect"}));
    assert_eq!(out["ok"], true, "{out}");
    out
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let current = inspect(s);
    let mut params = json!({"op":op,"run_id":current["snapshot"]["run_id"],
        "expected_run_revision":current["snapshot"]["revision"],"expected_project_revision":current["project_revision"]});
    params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, params)
}
fn start(s: &mut Session, graph: &Value, checkpoint: Value) -> Value {
    let bound = inspect(s);
    request(
        s,
        json!({"op":"start","run_id":"assistant-structure","graph":graph,
        "binding":bound["binding"],"expected_project_revision":bound["project_revision"],"structure_review":checkpoint}),
    )
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
fn decided(f: &mut Fixture, edit: Value) -> Value {
    let context = request(&mut f.session, json!({"op":"judgment_context","settings":{"instruction":"Mark this episode"}}));
    assert_eq!(context["ok"], true, "{context}");
    let path = f.root.join(format!("decision-{}.json", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, serde_json::to_vec(&json!({"version":1,"edits":[edit]})).unwrap()).unwrap();
    json!({"instruction":"Mark this episode","path":path,"decided_for":context["context"]["fingerprint"]})
}
fn marker(f: &mut Fixture) -> Value {
    decided(f, json!({"action":"markers.add","at":{"quote":"Hello this episode"}}))
}
/// The later gain has its own source binding and explicit review. Costly finishing
/// depends on that gain, so these tests never dispatch picture work or export.
fn graph(s: &Session, judgment: Value) -> Value {
    let track = s.active_sequence().unwrap().audio_tracks[0].id.0;
    json!({"format":"appa.workflow","version":1,"id":"assistant-structure","name":"Structure then finish",
        "review_mode":"normal","reviews":{"later":"now"},"nodes":[
            node("project","project.context",json!({})), node("structure","judgment.edit",judgment),
            node("structure.review","review.native",json!({})), node("structure.apply","native.apply",json!({})),
            node("later.project","project.context",json!({})), node("later.tracks","project.tracks",json!({})),
            node("later","audio.gain.plan",json!({"target_track":track,"volume_db":-6})),
            node("later.review","review.native",json!({})), node("later.apply","native.apply",json!({})),
            node("finish.project","native.result_context",json!({})), node("finish","clip.stabilize",json!({})),
            node("finish.review","review.native",json!({})), node("finish.apply","native.apply",json!({}))],
        "edges":[edge("project","project","structure","project"),
            edge("structure","proposal","structure.review","proposal"),edge("structure.review","reviewed","structure.apply","reviewed"),
            edge("later.project","project","later.tracks","project"),edge("later.tracks","tracks","later","tracks"),
            edge("later","proposal","later.review","proposal"),edge("later.review","reviewed","later.apply","reviewed"),
            edge("later.apply","result","finish.project","result"),edge("finish.project","project","finish","project"),
            edge("finish","proposal","finish.review","proposal"),edge("finish.review","reviewed","finish.apply","reviewed")],"outputs":[]})
}

#[test]
fn run_builds_real_structure_automatically_and_keeps_the_later_explicit_review() {
    let mut f = fixture();
    let settings = marker(&mut f);
    let graph = graph(&f.session, settings);
    let markers = f.session.active_sequence().unwrap().markers.len();
    let started = start(&mut f.session, &graph, Value::Null);
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["snapshot"]["status"], "awaiting_structure_review", "{started}");
    assert_eq!(started["snapshot"]["run"]["states"]["structure.apply"]["status"], "Succeeded");
    assert_eq!(f.session.active_sequence().unwrap().markers.len(), markers + 1);
    assert_eq!(started["snapshot"]["run"]["states"]["later"]["attempt"], 0);
    assert_eq!(started["snapshot"]["run"]["states"]["finish"]["attempt"], 0);
    let approved = action(&mut f.session, "approve_structure", json!({"approved":true}));
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(approved["snapshot"]["run"]["states"]["later.review"]["status"], "AwaitingReview");
    let waiting = approved["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "later.review").unwrap();
    assert_eq!(waiting["review"], "now");
    assert_eq!(approved["snapshot"]["run"]["states"]["later.apply"]["attempt"], 0);
    assert_eq!(approved["snapshot"]["run"]["states"]["finish"]["attempt"], 0);
}

#[test]
fn caller_cannot_replace_the_structural_checkpoint_with_an_unrelated_gain() {
    let mut f = fixture();
    let settings = marker(&mut f);
    let graph = graph(&f.session, settings);
    let before = f.session.project.clone();
    let rejected = start(&mut f.session, &graph, json!({"after_nodes":["later.apply"]}));
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(rejected["error"]["code"], "invalid_checkpoint");
    assert_eq!(f.session.project, before);
    assert!(inspect(&mut f.session)["snapshot"].is_null());
}

#[test]
fn configuring_a_pending_gain_as_structure_expands_the_checkpoint_and_revokes_approval() {
    let mut f = fixture();
    let settings = marker(&mut f);
    let mut graph = graph(&f.session, settings);
    let started = start(&mut f.session, &graph, Value::Null);
    assert_eq!(started["snapshot"]["status"], "awaiting_structure_review", "{started}");
    let approved = action(&mut f.session, "approve_structure", json!({"approved":true}));
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(approved["snapshot"]["structure_review"]["approved"], true);
    let settings = marker(&mut f);
    let later = graph["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"] == "later").unwrap();
    later["type"] = json!("judgment.edit");
    later["settings"] = settings;
    let input = graph["edges"].as_array_mut().unwrap().iter_mut().find(|e| e["to"]["node"] == "later").unwrap();
    *input = edge("later.project", "project", "later", "project");
    let configured = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(configured["ok"], true, "{configured}");
    let checkpoint = &configured["snapshot"]["structure_review"];
    assert_eq!(checkpoint["approved"], false);
    for apply in ["structure.apply", "later.apply"] {
        assert!(checkpoint["after_nodes"].as_array().unwrap().contains(&json!(apply)), "{checkpoint}");
    }
    assert_eq!(configured["snapshot"]["run"]["states"]["later.review"]["status"], "AwaitingReview");
    assert_eq!(configured["snapshot"]["run"]["states"]["finish"]["attempt"], 0);
    assert_eq!(action(&mut f.session, "approve_structure", json!({"approved":true}))["error"]["code"], "review_required");
}

#[test]
fn judgment_that_imports_a_graphic_still_waits_for_design_review() {
    let mut f = fixture();
    let scene = json!({"version":1,"width":640,"height":360,"fps":30,"duration":2,"source":{},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[200,100],"position":[320,180],"fill":[0.1,0.2,0.3,1.0]}]});
    let settings = decided(&mut f, json!({"action":"podcast.graphic.importScene","at":{"quote":"Hello this episode"},"params":{"scene":scene}}));
    let graph = graph(&f.session, settings);
    let before = f.session.project.clone();
    let started = start(&mut f.session, &graph, Value::Null);
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["snapshot"]["run"]["states"]["structure.review"]["status"], "AwaitingReview", "{started}");
    let waiting = started["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "structure.review").unwrap();
    assert_eq!(waiting["review"], "now");
    assert_eq!(started["snapshot"]["run"]["states"]["structure.apply"]["attempt"], 0);
    assert_eq!(started["snapshot"]["run"]["states"]["finish"]["attempt"], 0);
    assert_eq!(f.session.project, before, "the graphic preview must not reach the actual project");
}

#[test]
fn cheap_saved_graphic_placement_does_not_add_a_structural_checkpoint() {
    let f = fixture();
    let mut value = graph(&f.session, json!({"instruction":"Mark this episode"}));
    let finish = value["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"] == "finish").unwrap();
    finish["type"] = json!("graphic.place");
    let graph = assembly_engine::workflow::graph_definition::parse(&value).unwrap();
    assert!(graph_runtime::structure_review::recommendation(&graph).is_none());
}
