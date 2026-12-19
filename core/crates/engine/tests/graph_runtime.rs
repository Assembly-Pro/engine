use assembly_engine::workflow::graph_runtime;
use assembly_engine::{FsServices, Services, Session};
use serde_json::{Value, json};
use std::{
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
    fail: Arc<AtomicUsize>,
}
struct FailingWrites {
    fail: Arc<AtomicUsize>,
}
impl Services for FailingWrites {
    fn read_file(&self, p: &str) -> std::io::Result<Vec<u8>> {
        FsServices.read_file(p)
    }
    fn file_size(&self, p: &str) -> std::io::Result<u64> {
        FsServices.file_size(p)
    }
    fn read_range(&self, p: &str, o: u64, l: usize) -> std::io::Result<Vec<u8>> {
        FsServices.read_range(p, o, l)
    }
    fn write_file(&self, p: &str, b: &[u8]) -> std::io::Result<()> {
        if p.contains(".fcgraph-runs/") && p.ends_with(".json") {
            let count = self.fail.load(Ordering::SeqCst);
            if count > 0 && self.fail.fetch_sub(1, Ordering::SeqCst) == 1 {
                return Err(std::io::Error::other("injected journal failure"));
            }
        }
        FsServices.write_file(p, b)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture(title: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":title,"title":title,"durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[
        {"id":"editorial","kind":"cut","start":2,"end":3,"label":"Repeat thought","source":"ai","status":"approved"},
        {"id":"pacing","kind":"cut","start":4,"end":4.5,"label":"Pause trim","source":"code","status":"approved"}]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"),serde_json::to_vec(&json!({"words":[{"word":"Hello","start":0,"end":1,"speaker":0},{"word":"repeated","start":2,"end":3,"speaker":0},{"word":"world","start":3,"end":6,"speaker":0}]})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let fail = Arc::new(AtomicUsize::new(0));
    let mut session = Session::new(Arc::new(FailingWrites { fail: fail.clone() }));
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session, fail }
}

fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn ok(s: &mut Session, p: Value) -> Value {
    let v = request(s, p);
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn inspect(s: &mut Session) -> Value {
    ok(s, json!({"op":"inspect"}))
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = inspect(s);
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn start(s: &mut Session, g: Value) -> Value {
    let bound = inspect(s);
    ok(s, json!({"op":"start","run_id":"generic-test","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":g}))["snapshot"]
        .clone()
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
fn gain(s: &Session, branches: bool) -> Value {
    let track = s.active_sequence().unwrap().audio_tracks[0].id.0;
    let mut nodes = vec![
        node("project", "project.context", json!({})),
        node("tracks", "project.tracks", json!({})),
        node("gain", "audio.gain.plan", json!({"target_track":track,"volume_db":-6})),
        node("review", "review.native", json!({})),
        node("apply", "native.apply", json!({})),
    ];
    let mut edges = vec![
        edge("project", "project", "tracks", "project"),
        edge("tracks", "tracks", "gain", "tracks"),
        edge("gain", "proposal", "review", "proposal"),
        edge("review", "reviewed", "apply", "reviewed"),
    ];
    let mut outputs = vec![json!({"name":"gain_result","node":"apply","port":"result"})];
    if branches {
        nodes.push(node("independent", "project.context", json!({})));
        nodes.push(node("gain2", "audio.gain.plan", json!({"target_track":track,"volume_db":-9})));
        nodes.push(node("review2", "review.native", json!({})));
        nodes.push(node("apply2", "native.apply", json!({})));
        edges.extend([
            edge("tracks", "tracks", "gain2", "tracks"),
            edge("gain2", "proposal", "review2", "proposal"),
            edge("review2", "reviewed", "apply2", "reviewed"),
        ]);
        outputs.extend([json!({"name":"gain2_result","node":"apply2","port":"result"}), json!({"name":"independent","node":"independent","port":"project"})]);
    }
    json!({"format":"appa.workflow","version":1,"id":"gain-test","name":"Gain","nodes":nodes,"edges":edges,"outputs":outputs})
}
fn cuts() -> Value {
    json!({"format":"appa.workflow","version":1,"id":"cuts-test","name":"Saved cuts","nodes":[node("source","episode.context",json!({})),node("suggest","cuts.suggest",json!({"include_pacing":false,"max_duration_seconds":120})),node("review","review.cuts",json!({})),node("apply","cuts.apply",json!({}))],"edges":[edge("source","context","suggest","context"),edge("suggest","suggestions","review","suggestions"),edge("review","reviewed","apply","reviewed")],"outputs":[{"name":"edited","node":"apply","port":"result"}]})
}
fn approve(s: &mut Session, id: &str, decisions: Value) {
    let r = action(s, "review", json!({"node_id":id,"decisions":decisions}));
    assert_eq!(r["ok"], true, "{r}");
}
fn apply(s: &mut Session, id: &str) -> Value {
    let i = inspect(s);
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == id).unwrap()["review_token"].clone();
    action(s, "apply", json!({"node_id":id,"review_token":token}))
}
#[test]
fn gain_graph_waits_then_uses_one_native_undo_and_survives_save_reopen() {
    let mut f = fixture("Gain");
    let g = gain(&f.session, false);
    let before = f.session.project.clone();
    let undo = f.session.history.undo.len();
    let snap = start(&mut f.session, g);
    assert_eq!(snap["status"], "awaiting_review");
    assert_eq!(snap["waiting"][0]["effect"], "review");
    assert_eq!(snap["waiting"][0]["preview"]["proposal"]["kind"], "track-gain");
    assert_eq!(f.session.project, before);
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(f.session.project, before);
    let applied = apply(&mut f.session, "apply");
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["snapshot"]["status"], "succeeded");
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -6.0);
    assert_eq!(f.session.history.undo.len(), undo + 1);
    let after = f.session.project.clone();
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before);
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "stale");
    f.session.redo().unwrap();
    assert_eq!(f.session.project, after);
    f.session.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_eq!(inspect(&mut reopened)["snapshot"]["status"], "succeeded");
    assert_eq!(action(&mut reopened, "apply", json!({"node_id":"apply","review_token":"old"}))["error"]["code"], "already_applied");
}
#[test]
fn cuts_graph_uses_actual_saved_analysis_and_later_never_applies() {
    let mut f = fixture("Cuts");
    let source = f.session.state.active_sequence.unwrap();
    let original = f.session.project.sequence(source).unwrap().clone();
    let snap = start(&mut f.session, cuts());
    assert_eq!(snap["waiting"][0]["preview"]["candidates"].as_array().unwrap().len(), 1);
    approve(&mut f.session, "review", json!({"editorial":"later"}));
    let continued = apply(&mut f.session, "apply");
    assert_eq!(continued["ok"], true);
    assert_eq!(continued["snapshot"]["outputs"]["edited"]["payload"]["changed"], false);
    assert_eq!(f.session.project.sequence(source).unwrap(), &original);
    let current = inspect(&mut f.session);
    ok(
        &mut f.session,
        json!({"op":"start","run_id":"second-cut-review","graph":cuts(),"binding":current["binding"],"expected_project_revision":current["project_revision"],"expected_previous_run_revision":current["snapshot"]["revision"]}),
    );
    approve(&mut f.session, "review", json!({"editorial":"approved"}));
    let result = apply(&mut f.session, "apply");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(f.session.active_sequence().unwrap().duration(), assembly_time::Tick::from_seconds_f64(5.0));
    assert_eq!(f.session.project.sequence(source).unwrap(), &original);
}
#[test]
fn branch_fanout_keeps_independent_outputs_and_demands_fresh_native_confirmation() {
    let mut f = fixture("Branches");
    let g = gain(&f.session, true);
    let snap = start(&mut f.session, g);
    assert_eq!(snap["waiting"].as_array().unwrap().len(), 2);
    assert!(snap["outputs"]["independent"].is_object());
    approve(&mut f.session, "review", json!({"approved":true}));
    approve(&mut f.session, "review2", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    let i = inspect(&mut f.session);
    let waiting = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply2").unwrap();
    assert!(waiting["review_token"].is_null());
    assert_eq!(apply(&mut f.session, "apply2")["error"]["code"], "review_required");
    approve(&mut f.session, "apply2", json!({"approved":true}));
    let i = inspect(&mut f.session);
    assert_eq!(i["snapshot"]["waiting"][0]["preview"]["proposal"]["before_volume_db"], -6.0);
    assert_eq!(apply(&mut f.session, "apply2")["ok"], true);
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -9.0);
    assert_eq!(inspect(&mut f.session)["snapshot"]["outputs"].as_object().unwrap().len(), 3);
    f.session.undo().unwrap();
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -6.0);
}
#[test]
fn stale_inputs_and_bad_track_cannot_mutate_native_state() {
    let mut f = fixture("Stale");
    let g = gain(&f.session, false);
    start(&mut f.session, g);
    approve(&mut f.session, "review", json!({"approved":true}));
    f.session.execute("file.newBin", json!({"name":"Manual"})).unwrap();
    let before = f.session.project.clone();
    assert_eq!(apply(&mut f.session, "apply")["error"]["code"], "stale_inputs");
    assert_eq!(f.session.project, before);
    assert_eq!(action(&mut f.session, "resume", json!({}))["ok"], true);
    assert_eq!(inspect(&mut f.session)["snapshot"]["waiting"][0]["effect"], "review");
    let mut bad = gain(&f.session, false);
    bad["nodes"][2]["settings"]["target_track"] = json!(u64::MAX);
    let failed = action(&mut f.session, "configure", json!({"graph":bad}));
    assert_eq!(failed["ok"], true, "{failed}");
    assert_eq!(failed["snapshot"]["status"], "failed");
    assert_eq!(failed["snapshot"]["run"]["states"]["gain"]["status"], "Failed");
    assert!(failed["snapshot"]["run"]["states"]["gain"]["message"].as_str().unwrap().contains("invalid_reference"));
    assert_eq!(f.session.project, before);
}
#[test]
fn library_cas_and_empty_draft_are_real_and_separate_from_runs() {
    let mut f = fixture("Library");
    let draft = json!({"format":"appa.workflow","version":1,"id":"blank","name":"Blank","nodes":[],"edges":[],"outputs":[]});
    let saved = ok(&mut f.session, json!({"op":"save","expected_library_revision":0,"expected_project_path":f.root.join("episode.assembly"),"graph":draft}));
    assert_eq!(saved["library_revision"], 1);
    assert_eq!(
        request(&mut f.session, json!({"op":"save","expected_library_revision":0,"expected_project_path":f.root.join("episode.assembly"),"graph":draft}))["error"]
            ["code"],
        "revision_conflict"
    );
    assert_eq!(ok(&mut f.session, json!({"op":"load","graph_id":"blank"}))["graph"]["nodes"], json!([]));
    assert!(inspect(&mut f.session)["snapshot"].is_null());
    let bound = inspect(&mut f.session);
    assert_eq!(
        request(
            &mut f.session,
            json!({"op":"start","run_id":"blank","binding":bound["binding"],"expected_project_revision":bound["project_revision"],"graph":draft})
        )["error"]["code"],
        "empty_graph"
    );
}
#[test]
fn durable_intent_failure_before_and_after_publication_is_not_replayed() {
    for fail in [1, 2] {
        let mut f = fixture("Failure");
        let g = gain(&f.session, false);
        start(&mut f.session, g);
        approve(&mut f.session, "review", json!({"approved":true}));
        let before = f.session.project.clone();
        f.fail.store(fail, Ordering::SeqCst);
        let result = apply(&mut f.session, "apply");
        assert_eq!(result["error"]["code"], "journal_io");
        if fail == 1 {
            assert_eq!(f.session.project, before);
            assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "awaiting_review");
        } else {
            assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -6.0);
            assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "uncertain");
            assert_eq!(action(&mut f.session, "apply", json!({"node_id":"apply","review_token":"old"}))["error"]["code"], "uncertain_apply");
            let undo = f.session.history.undo.len();
            assert_eq!(action(&mut f.session, "reconcile", json!({"node_id":"apply"}))["ok"], true);
            assert_eq!(f.session.history.undo.len(), undo);
            assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "succeeded");
        }
    }
}

#[test]
fn project_bindings_prevent_equal_revision_cross_project_start_and_save() {
    let mut a = fixture("Project A");
    let mut b = fixture("Project B");
    let bound = inspect(&mut a.session);
    let graph = gain(&b.session, false);
    let revision = b.session.revision;
    let result =
        request(&mut b.session, json!({"op":"start","run_id":"cross-project","expected_project_revision":revision,"binding":bound["binding"],"graph":graph}));
    assert_eq!(result["error"]["code"], "stale_binding");
    let result =
        request(&mut b.session, json!({"op":"save","expected_library_revision":0,"expected_project_path":bound["binding"]["project_path"],"graph":graph}));
    assert_eq!(result["error"]["code"], "project_conflict");
    assert!(inspect(&mut b.session)["snapshot"].is_null());
}

#[test]
fn configure_invalidates_only_dependent_nodes_and_replaces_its_own_landed_result() {
    let mut f = fixture("Configure branches");
    let mut graph = gain(&f.session, true);
    start(&mut f.session, graph.clone());
    graph["nodes"][6]["settings"]["volume_db"] = json!(-8);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["run"]["states"]["gain2"]["attempt"], 2);
    for id in ["project", "tracks", "gain", "review", "independent"] {
        assert_eq!(result["snapshot"]["run"]["states"][id]["attempt"], 1, "{id}");
    }
    approve(&mut f.session, "review", json!({"approved":true}));
    let original = f.session.project.clone();
    let undo = f.session.history.undo.len();
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -6.0);
    // Feedback "quieter": the run's own edit is still on top, so it is stepped back and redone, not stacked.
    graph["nodes"][2]["settings"]["volume_db"] = json!(-12);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(f.session.project, original);
    assert!(result["snapshot"]["intents"]["apply"].is_null());
    assert_eq!(result["snapshot"]["run"]["states"]["gain"]["attempt"], 2);
    assert_eq!(result["snapshot"]["run"]["states"]["independent"]["attempt"], 1);
    assert_eq!(result["snapshot"]["status"], "awaiting_review", "always stops for review before touching the timeline again");
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -12.0);
    assert_eq!(f.session.history.undo.len(), undo + 1, "replaced, one Undo item");
}

#[test]
fn configure_after_hand_edits_keeps_them_and_names_them() {
    let mut f = fixture("Hand edits");
    let mut graph = gain(&f.session, false);
    start(&mut f.session, graph.clone());
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    let track = f.session.active_sequence().unwrap().audio_tracks[0].id.0;
    f.session.execute("timeline.setTrack", json!({"track":track,"name":"Host"})).unwrap();
    let label = f.session.history.undo.last().unwrap().0.clone();
    let before = f.session.project.clone();
    graph["nodes"][2]["settings"]["volume_db"] = json!(-12);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["error"]["code"], "hand_edits_present", "{result}");
    let message = result["error"]["message"].as_str().unwrap();
    assert!(message.contains(&format!("({label})")) && message.contains("one-off fix"), "{message}");
    assert_eq!(f.session.project, before);
    assert!(inspect(&mut f.session)["snapshot"]["intents"]["apply"].is_object());
}

#[test]
fn direct_raw_edit_waits_for_a_pending_review() {
    let mut f = fixture("Review gate");
    let g = gain(&f.session, false);
    start(&mut f.session, g);
    let raw = |s: &mut Session| {
        let c = s.execute("podcast.assistant.context", json!({})).unwrap();
        s.execute(
            "podcast.assistant.apply",
            json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":[{"id":"edit.deselectAll","params":{}}]}),
        )
    };
    let e = raw(&mut f.session).unwrap_err().to_string();
    assert!(e.contains("Finish or cancel the review first"), "{e}");
    assert_eq!(action(&mut f.session, "cancel", json!({}))["ok"], true);
    raw(&mut f.session).unwrap();
}

#[test]
fn failed_branch_is_saved_without_obscuring_independent_artifacts_or_native_success() {
    let mut f = fixture("Failed branch");
    let mut graph = gain(&f.session, true);
    graph["nodes"][6]["settings"]["target_track"] = json!(u64::MAX);
    let initial = start(&mut f.session, graph);
    assert_eq!(initial["status"], "failed");
    assert_eq!(initial["run"]["states"]["gain2"]["status"], "Failed");
    assert!(initial["outputs"]["independent"].is_object());
    assert_eq!(initial["waiting"].as_array().unwrap().len(), 1);
    approve(&mut f.session, "review", json!({"approved":true}));
    let result = apply(&mut f.session, "apply");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["run"]["states"]["apply"]["status"], "Succeeded");
    assert_eq!(result["snapshot"]["status"], "failed");
    assert!(result["snapshot"]["intents"]["apply"].is_object());
    assert_eq!(result["snapshot"]["result_states"]["apply"], "unchanged");
    let inspected = inspect(&mut f.session);
    assert_eq!(inspected["snapshot"]["run"]["states"]["apply"]["status"], "Succeeded");
    assert!(inspected["snapshot"]["outputs"]["gain_result"].is_object());
}

#[test]
fn another_graph_run_archives_exact_receipts_and_ignores_unrelated_completed_result_edits() {
    let mut f = fixture("Multiple runs");
    let source = f.session.state.active_sequence.unwrap();
    let graph = gain(&f.session, false);
    start(&mut f.session, graph);
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    let version = f.session.state.active_sequence.unwrap();
    let old = inspect(&mut f.session)["snapshot"].clone();
    let old_bytes = serde_json::to_vec(&old["intents"]).unwrap();
    f.session.execute("file.newBin", json!({"name":"Unrelated manual work"})).unwrap();
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "succeeded");
    let bound = inspect(&mut f.session);
    let second = ok(
        &mut f.session,
        json!({"op":"start","run_id":"second-cuts","expected_previous_run_revision":old["revision"],"expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":cuts()}),
    );
    assert_eq!(second["snapshot"]["run_id"], "second-cuts");
    let historical = ok(&mut f.session, json!({"op":"inspect","run_id":"generic-test"}));
    assert_eq!(serde_json::to_vec(&historical["snapshot"]["intents"]).unwrap(), old_bytes);
    assert_eq!(historical["snapshot"]["status"], "succeeded");
    assert_eq!(historical["active_run_id"], "second-cuts");
    approve(&mut f.session, "review", json!({"editorial":"approved"}));
    let result = apply(&mut f.session, "apply");
    assert_eq!(result["ok"], true, "{result}");
    // The gain run made a version; the original stays as it was.
    assert_eq!(f.session.project.sequence(version).unwrap().audio_tracks[0].volume_db, -6.0);
    assert_eq!(f.session.project.sequence(source).unwrap().audio_tracks[0].volume_db, 0.0);
    let historical = ok(&mut f.session, json!({"op":"inspect","run_id":"generic-test"}));
    assert_eq!(historical["snapshot"]["result_states"]["apply"], "unchanged");
    assert_eq!(serde_json::to_vec(&historical["snapshot"]["intents"]).unwrap(), old_bytes);
    let raw: Value = serde_json::from_slice(&std::fs::read(f.root.join("episode.assembly.fcgraph-workflow.json")).unwrap()).unwrap();
    assert_eq!(raw["version"], 3);
    assert_eq!(raw["runs"].as_object().unwrap().len(), 2);
    assert_eq!(raw["active_run_id"], "second-cuts");
    assert_eq!(
        request(&mut f.session, json!({"op":"cancel","run_id":"generic-test","expected_run_revision":old["revision"]}))["error"]["code"],
        "revision_conflict"
    );
}

#[test]
fn unfinished_or_uncertain_runs_need_explicit_resolution_before_new_start() {
    let mut f = fixture("New run guards");
    let graph = gain(&f.session, false);
    start(&mut f.session, graph.clone());
    let bound = inspect(&mut f.session);
    let result = request(
        &mut f.session,
        json!({"op":"start","run_id":"second","binding":bound["binding"],"expected_project_revision":bound["project_revision"],"expected_previous_run_revision":bound["snapshot"]["revision"],"graph":graph}),
    );
    assert_eq!(result["error"]["code"], "run_incomplete");
    approve(&mut f.session, "review", json!({"approved":true}));
    f.fail.store(2, Ordering::SeqCst);
    assert_eq!(apply(&mut f.session, "apply")["error"]["code"], "journal_io");
    let bound = inspect(&mut f.session);
    let result = request(
        &mut f.session,
        json!({"op":"start","run_id":"second","binding":bound["binding"],"expected_project_revision":bound["project_revision"],"expected_previous_run_revision":bound["snapshot"]["revision"],"graph":graph}),
    );
    assert_eq!(result["error"]["code"], "uncertain_apply");
}

#[test]
fn empty_saved_project_binds_null_sequence_and_reports_real_input_failures() {
    let mut f = fixture("Empty project");
    f.session.execute("file.newProject", json!({"name":"Empty","force":true})).unwrap();
    f.session.execute("file.saveAs", json!({"path":f.root.join("empty.assembly")})).unwrap();
    let bound = inspect(&mut f.session);
    assert!(bound["binding"]["sequence"].is_null());
    assert_eq!(bound["tracks"], json!([]));
    let graph = json!({"format":"appa.workflow","version":1,"id":"empty-source","name":"Empty source","nodes":[node("context","project.context",json!({})),node("tracks","project.tracks",json!({}))],"edges":[edge("context","project","tracks","project")],"outputs":[{"name":"context","node":"context","port":"project"}]});
    let result = start(&mut f.session, graph);
    assert_eq!(result["run"]["states"]["context"]["status"], "Succeeded");
    assert_eq!(result["run"]["states"]["tracks"]["status"], "Failed");
    assert_eq!(result["status"], "failed");
    assert!(result["outputs"]["context"]["payload"]["sequence"].is_null());
}

#[test]
fn legacy_single_run_journal_migrates_on_mutation_and_catalog_library_shapes_match_ui() {
    let mut f = fixture("Legacy migration");
    let catalog = ok(&mut f.session, json!({"op":"catalog"}));
    assert!(catalog["templates"].as_array().unwrap().len() >= 3);
    assert_eq!(catalog["limits"]["max_groups"], 16, "the group bound reaches the AI authoring prompt");
    assert_eq!(
        catalog["node_types"].as_array().unwrap().iter().find(|node| node["id"] == "audio.gain.plan").unwrap()["settings_schema"]["properties"]["target_track"]
            ["x-options-source"],
        "tracks"
    );
    let graph = gain(&f.session, false);
    let snap = start(&mut f.session, graph.clone());
    let file = f.root.join("episode.assembly.fcgraph-workflow.json");
    std::fs::write(&file, serde_json::to_vec(&snap).unwrap()).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    inspect(&mut f.session);
    assert_eq!(std::fs::read(&file).unwrap(), bytes, "read must not rewrite legacy files");
    assert_eq!(action(&mut f.session, "cancel", json!({}))["ok"], true);
    let migrated: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(migrated["version"], 3);
    let path = f.root.join("episode.assembly");
    let saved = ok(&mut f.session, json!({"op":"save","expected_project_path":path,"expected_library_revision":0,"graph":graph}));
    assert_eq!(saved["graph"]["id"], "gain-test");
    let listed = ok(&mut f.session, json!({"op":"list"}));
    assert_eq!(listed["graphs"], json!([{"id":"gain-test","name":"Gain"}]));
}

#[test]
fn post_publication_failure_keeps_the_successful_native_intent_and_result_durable() {
    let mut f = fixture("Post publication failure");
    let mut graph = gain(&f.session, false);
    graph["nodes"].as_array_mut().unwrap().extend([
        node("result-context", "native.result_context", json!({})),
        node("result-tracks", "project.tracks", json!({})),
        node("missing-gain", "audio.gain.plan", json!({"target_track":u64::MAX,"volume_db":-3})),
    ]);
    graph["edges"].as_array_mut().unwrap().extend([
        edge("apply", "result", "result-context", "result"),
        edge("result-context", "project", "result-tracks", "project"),
        edge("result-tracks", "tracks", "missing-gain", "tracks"),
    ]);
    start(&mut f.session, graph);
    approve(&mut f.session, "review", json!({"approved":true}));
    let result = apply(&mut f.session, "apply");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["status"], "failed");
    for id in ["apply", "result-context", "result-tracks"] {
        assert_eq!(result["snapshot"]["run"]["states"][id]["status"], "Succeeded", "{id}");
    }
    assert_eq!(result["snapshot"]["run"]["states"]["missing-gain"]["status"], "Failed");
    assert_eq!(result["snapshot"]["result_states"]["apply"], "unchanged");
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -6.0);
    let inspected = inspect(&mut f.session);
    assert_eq!(inspected["snapshot"]["run"]["states"]["apply"]["status"], "Succeeded");
    assert!(inspected["snapshot"]["intents"]["apply"].is_object());
    assert_eq!(action(&mut f.session, "apply", json!({"node_id":"apply","review_token":"old"}))["error"]["code"], "already_applied");
}

#[test]
fn cuts_result_context_reads_its_explicit_native_version_and_adjusts_that_version() {
    let mut f = fixture("Cuts then gain");
    let source = f.session.state.active_sequence.unwrap();
    let target = f.session.active_sequence().unwrap().audio_tracks[0].id.0;
    let mut graph = cuts();
    graph["nodes"].as_array_mut().unwrap().extend([
        node("edited-context", "cuts.result_context", json!({})),
        node("edited-tracks", "project.tracks", json!({})),
        node("gain-plan", "audio.gain.plan", json!({"target_track":target,"volume_db":-4})),
        node("gain-review", "review.native", json!({})),
        node("gain-apply", "native.apply", json!({})),
    ]);
    graph["edges"].as_array_mut().unwrap().extend([
        edge("apply", "result", "edited-context", "result"),
        edge("edited-context", "project", "edited-tracks", "project"),
        edge("edited-tracks", "tracks", "gain-plan", "tracks"),
        edge("gain-plan", "proposal", "gain-review", "proposal"),
        edge("gain-review", "reviewed", "gain-apply", "reviewed"),
    ]);
    start(&mut f.session, graph);
    approve(&mut f.session, "review", json!({"editorial":"approved"}));
    let result = apply(&mut f.session, "apply");
    assert_eq!(result["ok"], true, "{result}");
    let edited = f.session.state.active_sequence.unwrap();
    assert_ne!(edited, source);
    let waiting = inspect(&mut f.session);
    assert_eq!(waiting["snapshot"]["waiting"][0]["preview"]["proposal"]["sequence"], edited.0);
    approve(&mut f.session, "gain-review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "gain-apply")["ok"], true);
    assert_eq!(f.session.project.sequence(edited).unwrap().audio_tracks[0].volume_db, -4.0);
    assert_eq!(f.session.project.sequence(source).unwrap().audio_tracks[0].volume_db, 0.0);
}

fn media_graph(path: &std::path::Path) -> Value {
    json!({"format":"appa.workflow","version":1,"id":"media-inspection","name":"Inspect media","nodes":[node("media","media.file",json!({"path":path}))],"edges":[],"outputs":[{"name":"media","node":"media","port":"media"}]})
}
static ASYNC_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn poll_preparation(s: &mut Session) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let result = action(s, "poll", json!({}));
        assert_eq!(result["ok"], true, "{result}");
        if result["snapshot"]["status"] != "preparing" {
            return result["snapshot"].clone();
        }
        assert!(std::time::Instant::now() < until, "Preparation exceeded test timeout");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
fn run_file(f: &Fixture, id: &str) -> PathBuf {
    let index: Value = serde_json::from_slice(&std::fs::read(f.root.join("episode.assembly.fcgraph-workflow.json")).unwrap()).unwrap();
    f.root.join("episode.assembly.fcgraph-runs").join(index["runs"][id]["file"].as_str().unwrap())
}
#[test]
fn async_media_failure_fix_and_explicit_retry_use_a_new_attempt_without_native_edits() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = fixture("Async retry");
    let path = f.root.join("later.wav");
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    let snap = start(&mut f.session, media_graph(&path));
    assert_eq!(snap["status"], "preparing");
    assert_eq!(snap["run"]["states"]["media"]["status"], "Preparing");
    let failed = poll_preparation(&mut f.session);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["run"]["states"]["media"]["attempt"], 1);
    std::fs::copy(f.root.join("voice.wav"), &path).unwrap();
    let result = action(&mut f.session, "retry", json!({"node_id":"media"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["run"]["states"]["media"]["attempt"], 2);
    let done = poll_preparation(&mut f.session);
    assert_eq!(done["status"], "succeeded");
    assert_eq!(done["outputs"]["media"]["kind"], "media-file");
    assert_eq!(done["outputs"]["media"]["payload"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(f.session.project, before);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
}
#[test]
fn interrupted_media_job_requires_resume_and_cancel_never_accepts_late_output() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = fixture("Async restart");
    let media = f.root.join("voice.wav");
    let initial = start(&mut f.session, media_graph(&media));
    let owner: assembly_engine::workflow::graph_jobs::Owner = serde_json::from_value(initial["jobs"]["media"]["owner"].clone()).unwrap();
    let job = initial["jobs"]["media"]["job_id"].as_str().unwrap();
    assembly_engine::workflow::graph_jobs::global().discard(job, &owner).unwrap();
    let file = run_file(&f, "generic-test");
    let mut persisted: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    persisted["jobs"]["media"]["job_id"] = json!("lost-process-worker");
    std::fs::write(&file, serde_json::to_vec(&persisted).unwrap()).unwrap();
    let i = inspect(&mut f.session);
    assert_eq!(i["snapshot"]["jobs"]["media"]["state"], "interrupted");
    assert_eq!(i["snapshot"]["run"]["states"]["media"]["attempt"], 1);
    let resumed = action(&mut f.session, "resume", json!({}));
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert_eq!(resumed["snapshot"]["run"]["states"]["media"]["attempt"], 2);
    let before = f.session.project.clone();
    let cancelled = action(&mut f.session, "cancel", json!({}));
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    assert_eq!(cancelled["snapshot"]["status"], "cancelled");
    let polled = action(&mut f.session, "poll", json!({}));
    assert_eq!(polled["snapshot"]["status"], "cancelled");
    assert!(polled["snapshot"]["outputs"].as_object().unwrap().is_empty());
    assert_eq!(f.session.project, before);
}
#[test]
fn external_native_change_discards_async_completion_instead_of_attaching_stale_output() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = fixture("Async stale");
    let media = f.root.join("voice.wav");
    start(&mut f.session, media_graph(&media));
    f.session.execute("file.newBin", json!({"name":"Manual content"})).unwrap();
    let before = f.session.project.clone();
    let result = action(&mut f.session, "poll", json!({}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["status"], "stale");
    assert_eq!(result["snapshot"]["run"]["states"]["media"]["status"], "Failed");
    assert!(result["snapshot"]["outputs"].as_object().unwrap().is_empty());
    assert_eq!(f.session.project, before);
}
#[test]
fn large_history_uses_separate_bounded_run_files_and_preserves_archived_bytes() {
    let mut f = fixture("Large history");
    let sequence = f.session.state.active_sequence.unwrap();
    f.session
        .edit("Synthetic large saved analysis", |project, _| {
            let record = project.podcast_episodes.get_mut(&sequence).unwrap();
            let mut sheet: Value = serde_json::from_str(&record.documents["edits.json"]).unwrap();
            sheet["synthetic_padding"] = json!("x".repeat(1_100_000));
            record.documents.insert("edits.json".into(), serde_json::to_string(&sheet).unwrap().into());
            Ok(())
        })
        .unwrap();
    let graph = json!({"format":"appa.workflow","version":1,"id":"large-context","name":"Large saved context","nodes":[node("context","episode.context",json!({}))],"edges":[],"outputs":[{"name":"context","node":"context","port":"context"}]});
    let mut first_file = None;
    let mut first_bytes = None;
    for number in 0..5 {
        let bound = inspect(&mut f.session);
        let run_id = format!("large-{number}");
        let previous = bound["snapshot"]["revision"].clone();
        let result = ok(
            &mut f.session,
            json!({"op":"start","run_id":run_id,"graph":graph,"binding":bound["binding"],"expected_project_revision":bound["project_revision"],"expected_previous_run_revision":previous}),
        );
        assert_eq!(result["snapshot"]["status"], "succeeded");
        if number == 0 {
            let file = run_file(&f, "large-0");
            first_bytes = Some(std::fs::read(&file).unwrap());
            first_file = Some(file);
        }
    }
    assert_eq!(std::fs::read(first_file.unwrap()).unwrap(), first_bytes.unwrap());
    let index = std::fs::read(f.root.join("episode.assembly.fcgraph-workflow.json")).unwrap();
    assert!(index.len() < 20_000);
    let total: u64 = std::fs::read_dir(f.root.join("episode.assembly.fcgraph-runs")).unwrap().map(|entry| entry.unwrap().metadata().unwrap().len()).sum();
    assert!(total > 4 * 1024 * 1024);
    let historical = ok(&mut f.session, json!({"op":"inspect","run_id":"large-0"}));
    assert_eq!(historical["snapshot"]["outputs"]["context"]["payload"]["documents"]["edits.json"]["synthetic_padding"].as_str().unwrap().len(), 1_100_000);
}

/// One run whose steps together hold more than 4 MiB (a full episode: the transcript in the episode context, review
/// stills on every graphic step) saves, reloads and keeps going. Each step's own results stay under 4 MiB.
#[test]
fn one_run_snapshot_may_pass_four_mib() {
    let mut f = fixture("Big run");
    let sequence = f.session.state.active_sequence.unwrap();
    f.session
        .edit("Synthetic large saved analysis", |project, _| {
            let record = project.podcast_episodes.get_mut(&sequence).unwrap();
            let mut sheet: Value = serde_json::from_str(&record.documents["edits.json"]).unwrap();
            sheet["synthetic_padding"] = json!("x".repeat(1_100_000));
            record.documents.insert("edits.json".into(), serde_json::to_string(&sheet).unwrap().into());
            Ok(())
        })
        .unwrap();
    let ids = ["a", "b", "c", "d", "e"];
    let nodes: Vec<Value> = ids.iter().map(|id| node(id, "episode.context", json!({}))).collect();
    let outputs: Vec<Value> = ids.iter().map(|id| json!({"name":id,"node":id,"port":"context"})).collect();
    let graph = json!({"format":"appa.workflow","version":1,"id":"big-run","name":"Big run","nodes":nodes,"edges":[],"outputs":outputs});
    let snap = start(&mut f.session, graph);
    assert_eq!(snap["status"], "succeeded", "{}", snap["status"]);
    let size = std::fs::metadata(run_file(&f, "generic-test")).unwrap().len();
    assert!(size > 5 * 1024 * 1024, "{size}");
    let again = inspect(&mut f.session);
    assert_eq!(again["snapshot"]["outputs"]["e"]["payload"]["documents"]["edits.json"]["synthetic_padding"].as_str().unwrap().len(), 1_100_000);
}

#[test]
fn os_lock_child() {
    use std::io::Read;
    let Some(path) = std::env::var_os("APPA_GRAPH_LOCK_CHILD") else { return };
    let path = PathBuf::from(path);
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).unwrap();
    file.try_lock().unwrap();
    std::fs::write(path.with_extension("ready"), b"locked").unwrap();
    let _ = std::io::stdin().read_exact(&mut [0_u8]);
}
#[test]
fn killed_process_releases_permanent_sidecar_lock_without_manual_cleanup() {
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut f = fixture("OS lock release");
    let lock = f.root.join("episode.assembly.fcgraphs.json.lock");
    let ready = lock.with_extension("ready");
    let mut child = Child(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "os_lock_child", "--nocapture"])
            .env("APPA_GRAPH_LOCK_CHILD", &lock)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !ready.exists() {
        assert!(std::time::Instant::now() < until, "Child did not acquire lock");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let graph = gain(&f.session, false);
    let path = f.root.join("episode.assembly");
    let request_body = json!({"op":"save","expected_project_path":path,"expected_library_revision":0,"graph":graph});
    assert_eq!(request(&mut f.session, request_body.clone())["error"]["code"], "journal_busy");
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    assert!(lock.exists(), "Permanent lock file remains on disk");
    assert_eq!(ok(&mut f.session, request_body)["library_revision"], 1);
}

#[test]
fn keep_all_and_zero_candidates_continue_without_native_edit_or_undo() {
    for empty in [false, true] {
        let mut f = fixture("No cuts");
        let mut g = cuts();
        if empty {
            g["nodes"][1]["settings"]["max_duration_seconds"] = json!(0.01);
        }
        let before = f.session.project.clone();
        let undo = f.session.history.undo.len();
        let revision = f.session.revision;
        let snap = start(&mut f.session, g);
        let candidates = snap["waiting"][0]["preview"]["candidates"].as_array().unwrap();
        let decisions: serde_json::Map<_, _> = candidates.iter().map(|c| (c["id"].as_str().unwrap().to_owned(), json!("skipped"))).collect();
        approve(&mut f.session, "review", json!(decisions));
        let result = apply(&mut f.session, "apply");
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["snapshot"]["status"], "succeeded");
        assert_eq!(result["snapshot"]["outputs"]["edited"]["payload"]["changed"], false);
        assert_eq!(f.session.project, before);
        assert_eq!(f.session.history.undo.len(), undo);
        assert_eq!(f.session.revision, revision);
    }
}

#[test]
fn three_media_roots_queue_and_finish_without_capacity_failures() {
    let _guard = ASYNC_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = fixture("Queued roots");
    let nodes: Vec<_> = (0..3).map(|i| node(&format!("media{i}"), "media.file", json!({"path":f.root.join("voice.wav")}))).collect();
    let outputs: Vec<_> = (0..3).map(|i| json!({"name":format!("media{i}"),"node":format!("media{i}"),"port":"media"})).collect();
    let g = json!({"format":"appa.workflow","version":1,"id":"three-roots","name":"Three roots","nodes":nodes,"edges":[],"outputs":outputs});
    start(&mut f.session, g);
    let done = poll_preparation(&mut f.session);
    assert_eq!(done["status"], "succeeded");
    assert_eq!(done["outputs"].as_object().unwrap().len(), 3);
    assert!(done["run"]["states"].as_object().unwrap().values().all(|state| state["status"] == "Succeeded"));
}

#[test]
fn supplied_scene_graph_requires_both_reviews_and_async_apply_publishes_one_undo() {
    let _guard = ASYNC_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = fixture("Scene pipeline");
    let bundle = f.root.join("scene.json");
    std::fs::write(&bundle,serde_json::to_vec(&json!({"version":1,"clock":"timeline","scenes":[{"id":"title","source_id":"source","start":0,"end":1,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":1,"source":{"format":"generated-test-fixture"},"layers":[{"key":"panel","name":"Fixture panel","kind":"rect","rect":[320,160],"position":[960,540],"fill":[0.2,0.3,0.6,1]}]}}]})).unwrap()).unwrap();
    let g = json!({"format":"appa.workflow","version":1,"id":"scene-pipeline","name":"Reviewed supplied scene","nodes":[node("project","project.context",json!({})),node("supplied","artifact.supplied",json!({"path":bundle,"contract":"scene-bundle"})),node("content-review","review.artifact",json!({})),node("plan","scene.plan",json!({})),node("native-review","review.native",json!({})),node("apply","native.apply",json!({}))],"edges":[edge("supplied","artifact","content-review","artifact"),edge("content-review","approved","plan","authored"),edge("project","project","plan","project"),edge("plan","proposal","native-review","proposal"),edge("native-review","reviewed","apply","reviewed")],"outputs":[{"name":"result","node":"apply","port":"result"}]});
    let before = f.session.project.clone();
    let undo = f.session.history.undo.len();
    start(&mut f.session, g);
    let waiting = poll_preparation(&mut f.session);
    assert_eq!(f.session.project, before);
    assert_eq!(waiting["waiting"][0]["node_id"], "content-review");
    let sha = waiting["waiting"][0]["preview"]["artifact"]["sha256"].clone();
    approve(&mut f.session, "content-review", json!({"approved":true,"artifact_sha256":sha}));
    let waiting = poll_preparation(&mut f.session);
    assert_eq!(waiting["waiting"][0]["node_id"], "native-review");
    assert_eq!(f.session.project, before);
    approve(&mut f.session, "native-review", json!({"approved":true}));
    let launched = apply(&mut f.session, "apply");
    assert_eq!(launched["ok"], true, "{launched}");
    assert_eq!(f.session.project, before);
    let done = poll_preparation(&mut f.session);
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(f.session.history.undo.len(), undo + 1);
    assert!(!f.session.project.podcast_graphics.is_empty());
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before);
}

#[test]
fn saved_cut_drafts_survive_reopen_and_configuration_discards_affected_drafts() {
    let mut f = fixture("Saved cut draft");
    start(&mut f.session, cuts());
    assert_eq!(action(&mut f.session, "save_decisions", json!({"node_id":"review","decisions":{"editorial":"later"}}))["ok"], true);
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_eq!(inspect(&mut reopened)["snapshot"]["waiting"][0]["preview"]["decisions"], json!({"editorial":"later"}));
    let mut graph = cuts();
    graph["nodes"][1]["settings"]["include_pacing"] = json!(true);
    let configured = action(&mut reopened, "configure", json!({"graph":graph}));
    assert_eq!(configured["ok"], true, "{configured}");
    assert_eq!(configured["snapshot"]["waiting"][0]["preview"]["decisions"], json!({}));
}
#[test]
fn cut_review_and_apply_reject_external_recording_replacement() {
    for reviewed in [false, true] {
        let mut f = fixture("Replaced recording");
        start(&mut f.session, cuts());
        if reviewed {
            approve(&mut f.session, "review", json!({"editorial":"approved"}));
        }
        let before = f.session.project.clone();
        let undo = f.session.history.undo.len();
        std::fs::write(f.root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.2; 6 * 8000], 1, 8000)).unwrap();
        let result = if reviewed {
            apply(&mut f.session, "apply")
        } else {
            action(&mut f.session, "review", json!({"node_id":"review","decisions":{"editorial":"approved"}}))
        };
        assert_eq!(result["error"]["code"], "stale_recording", "{result}");
        assert_eq!(f.session.project, before);
        assert_eq!(f.session.history.undo.len(), undo);
    }
}
#[test]
fn cumulative_cut_pass_requires_confirmation_and_reuses_prior_manual_finishing() {
    let mut f = fixture("Cumulative passes");
    let original = f.session.state.active_sequence.unwrap();
    start(&mut f.session, cuts());
    approve(&mut f.session, "review", json!({"editorial":"approved"}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    let prior = f.session.state.active_sequence.unwrap();
    let track = f.session.active_sequence().unwrap().audio_tracks[0].id;
    f.session.execute("timeline.setTrack", json!({"track":track.0,"volumeDb":-9})).unwrap();
    let finished = f.session.project.sequence(prior).unwrap().clone();
    f.session.state.active_sequence = Some(original);
    let mut graph = cuts();
    graph["nodes"][1]["settings"]["include_pacing"] = json!(true);
    graph["nodes"].as_array_mut().unwrap().extend([node("project", "project.context", json!({})), node("prior", "cuts.version", json!({"sequence":prior.0}))]);
    graph["edges"].as_array_mut().unwrap().extend([edge("project", "project", "prior", "project"), edge("prior", "history", "suggest", "history")]);
    let current = inspect(&mut f.session);
    let next = ok(
        &mut f.session,
        json!({"op":"start","run_id":"continue-cuts","expected_previous_run_revision":current["snapshot"]["revision"],"expected_project_revision":current["project_revision"],"binding":current["binding"],"graph":graph}),
    );
    let preview = &next["snapshot"]["waiting"][0]["preview"];
    assert_eq!(preview["previous_cut_ids"], json!(["editorial"]));
    assert!(!preview["candidates"].as_array().unwrap().is_empty());
    let decisions: serde_json::Map<String, Value> =
        preview["candidates"].as_array().unwrap().iter().map(|candidate| (candidate["id"].as_str().unwrap().to_owned(), json!("later"))).collect();
    let missing = action(&mut f.session, "review", json!({"node_id":"review","decisions":decisions}));
    assert_eq!(missing["ok"], false);
    let confirmed = action(&mut f.session, "review", json!({"node_id":"review","decisions":decisions,"confirmed_cumulative_cut_ids":["editorial"]}));
    assert_eq!(confirmed["ok"], true, "{confirmed}");
    let undo = f.session.history.undo.len();
    let result = apply(&mut f.session, "apply");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["outputs"]["edited"]["payload"]["sequence"], json!(prior.0));
    assert_eq!(f.session.history.undo.len(), undo);
    assert_eq!(f.session.project.sequence(prior).unwrap(), &finished);
}

fn retention_context_graph(id: &str) -> Value {
    json!({"format":"appa.workflow","version":1,"id":id,"name":"Retained context","nodes":[node("context","project.context",json!({}))],"edges":[],"outputs":[{"name":"context","node":"context","port":"project"}]})
}
fn retention_start(s: &mut Session, id: &str) -> Value {
    let state = inspect(s);
    ok(
        s,
        json!({"op":"start","run_id":id,"graph":retention_context_graph("retained"),"binding":state["binding"],"expected_project_revision":state["project_revision"],"expected_previous_run_revision":state["snapshot"]["revision"]}),
    )
}
fn retention_archive_request(s: &mut Session, id: &str) -> Value {
    let state = ok(s, json!({"op":"inspect","run_id":id}));
    json!({"op":"archive_run","run_id":id,"expected_run_revision":state["snapshot"]["revision"],"expected_journal_revision":state["journal_revision"],"expected_project_path":state["binding"]["project_path"]})
}
#[test]
fn explicit_archive_frees_run_capacity_preserves_exact_bytes_and_never_touches_native_work() {
    let mut f = fixture("Run retention");
    let native = f.session.project.clone();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    for n in 0..32 {
        retention_start(&mut f.session, &format!("retained-{n}"));
    }
    let state = inspect(&mut f.session);
    let blocked = request(
        &mut f.session,
        json!({"op":"start","run_id":"over-limit","graph":retention_context_graph("retained"),"binding":state["binding"],"expected_project_revision":state["project_revision"],"expected_previous_run_revision":state["snapshot"]["revision"]}),
    );
    assert_eq!(blocked["error"]["code"], "limit");
    let file = run_file(&f, "retained-0");
    let bytes = std::fs::read(&file).unwrap();
    let params = retention_archive_request(&mut f.session, "retained-0");
    let archived = ok(&mut f.session, params);
    assert_eq!(std::fs::read(archived["archive_path"].as_str().unwrap()).unwrap(), bytes);
    assert!(!file.exists());
    assert_eq!(archived["runs"].as_array().unwrap().len(), 31);
    assert_eq!(archived["snapshot"]["run_id"], "retained-31");
    retention_start(&mut f.session, "retained-32");
    assert_eq!(inspect(&mut f.session)["runs"].as_array().unwrap().len(), 32);
    assert_eq!(f.session.project, native);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
}
#[test]
fn archive_run_rejects_stale_active_uncertain_and_failed_backup_without_losing_receipts() {
    let mut f = fixture("Archive guards");
    retention_start(&mut f.session, "first");
    retention_start(&mut f.session, "second");
    let good = retention_archive_request(&mut f.session, "first");
    for (field, value, code) in [
        ("expected_journal_revision", json!(999), "revision_conflict"),
        ("expected_run_revision", json!(999), "revision_conflict"),
        ("expected_project_path", json!("/another.assembly"), "project_conflict"),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        assert_eq!(request(&mut f.session, bad)["error"]["code"], code);
    }
    let active = retention_archive_request(&mut f.session, "second");
    assert_eq!(request(&mut f.session, active)["error"]["code"], "active_run");
    let file = run_file(&f, "first");
    let bytes = std::fs::read(&file).unwrap();
    let index = f.root.join("episode.assembly.fcgraph-workflow.json");
    let index_bytes = std::fs::read(&index).unwrap();
    f.fail.store(1, Ordering::SeqCst);
    assert_eq!(request(&mut f.session, good.clone())["error"]["code"], "journal_io");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(std::fs::read(&index).unwrap(), index_bytes);
    let mut uncertain: Value = serde_json::from_slice(&bytes).unwrap();
    uncertain["run"]["states"]["context"]["status"] = json!("Uncertain");
    std::fs::write(&file, serde_json::to_vec(&uncertain).unwrap()).unwrap();
    assert_eq!(request(&mut f.session, good.clone())["ok"], false);
    assert_eq!(std::fs::read(&index).unwrap(), index_bytes);
    std::fs::write(&file, &bytes).unwrap();
    let archive = file.parent().unwrap().join("archive").join(format!(
        "{}.revision-{}.json",
        file.file_stem().unwrap().to_str().unwrap(),
        good["expected_run_revision"].as_u64().unwrap()
    ));
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::write(&archive, b"preserved previous backup").unwrap();
    assert_eq!(request(&mut f.session, good.clone())["error"]["code"], "archive_conflict");
    assert_eq!(std::fs::read(&archive).unwrap(), b"preserved previous backup");
    assert_eq!(std::fs::read(&index).unwrap(), index_bytes);
    std::fs::write(&archive, &bytes).unwrap();
    ok(&mut f.session, good);
}
#[test]
fn explicit_graph_archive_frees_library_capacity_and_preserves_pinned_graph_snapshot() {
    let mut f = fixture("Graph retention");
    let project_path = f.root.join("episode.assembly");
    for n in 0..64 {
        ok(
            &mut f.session,
            json!({"op":"save","expected_project_path":project_path,"expected_library_revision":n,"graph":retention_context_graph(&format!("graph-{n}"))}),
        );
    }
    assert_eq!(
        request(
            &mut f.session,
            json!({"op":"save","expected_project_path":project_path,"expected_library_revision":64,"graph":retention_context_graph("overflow")})
        )["error"]["code"],
        "limit"
    );
    let graph = ok(&mut f.session, json!({"op":"load","graph_id":"graph-0"}))["graph"].clone();
    let params = json!({"op":"archive_graph","graph_id":"graph-0","expected_project_path":project_path,"expected_library_revision":64});
    let mut stale = params.clone();
    stale["expected_library_revision"] = json!(63);
    assert_eq!(request(&mut f.session, stale)["error"]["code"], "revision_conflict");
    let mut wrong = params.clone();
    wrong["expected_project_path"] = json!("/wrong.assembly");
    assert_eq!(request(&mut f.session, wrong)["error"]["code"], "project_conflict");
    let archived = ok(&mut f.session, params);
    let saved: Value = serde_json::from_slice(&std::fs::read(archived["archive_path"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(saved, graph);
    assert_eq!(archived["graphs"].as_array().unwrap().len(), 63);
    assert_eq!(request(&mut f.session, json!({"op":"load","graph_id":"graph-0"}))["error"]["code"], "missing_graph");
    ok(&mut f.session, json!({"op":"save","expected_project_path":project_path,"expected_library_revision":65,"graph":retention_context_graph("replacement")}));
    assert_eq!(ok(&mut f.session, json!({"op":"list"}))["graphs"].as_array().unwrap().len(), 64);
}

#[test]
fn explicitly_cancelled_historical_run_can_be_archived_without_replaying_native_work() {
    let mut f = fixture("Cancelled archive");
    let graph = gain(&f.session, false);
    start(&mut f.session, graph);
    action(&mut f.session, "cancel", json!({}));
    retention_start(&mut f.session, "after-cancel");
    let params = retention_archive_request(&mut f.session, "generic-test");
    let original = std::fs::read(run_file(&f, "generic-test")).unwrap();
    let archived = ok(&mut f.session, params);
    assert_eq!(std::fs::read(archived["archive_path"].as_str().unwrap()).unwrap(), original);
    assert_eq!(archived["snapshot"]["run_id"], "after-cancel");
}

#[test]
fn lecture_navigation_nodes_execute_reviewed_candidates_and_rerun_without_duplicates() {
    let _guard = ASYNC_TEST.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, role, group) in [("lecture.band.plan", "lecture-band", "frame"), ("lecture.chapters.plan", "chapter-card", "chapter")] {
        let mut f = fixture("Lecture navigation pipeline");
        let bundle = f.root.join("navigation.json");
        std::fs::write(&bundle,serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":[{"id":"chapter-one","source_id":"chapter-one","role":role,"start":1,"end":5,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":4,"source":{"format":"generated-test-fixture"},"layers":[{"key":"title","name":"Chapter title","kind":"text","text":"Chapter one","font":"Arial","style":"Regular","size":36,"position":[960,540],"fill":[1,1,1,1]}]}}]})).unwrap()).unwrap();
        let graph = json!({"format":"appa.workflow","version":1,"id":"navigation-pipeline","name":"Reviewed navigation stage","nodes":[node("project","project.context",json!({})),node("supplied","artifact.supplied",json!({"path":bundle,"contract":"scene-bundle"})),node("content-review","review.artifact",json!({})),node("plan",kind,json!({})),node("native-review","review.native",json!({})),node("apply","native.apply",json!({}))],"edges":[edge("supplied","artifact","content-review","artifact"),edge("content-review","approved","plan","authored"),edge("project","project","plan","project"),edge("plan","proposal","native-review","proposal"),edge("native-review","reviewed","apply","reviewed")],"outputs":[{"name":"result","node":"apply","port":"result"}]});
        let before = f.session.project.clone();
        for attempt in 0..2 {
            let inspection = inspect(&mut f.session);
            let mut parameters = json!({"op":"start","run_id":format!("navigation-{attempt}"),"expected_project_revision":inspection["project_revision"],"binding":inspection["binding"],"graph":graph});
            if attempt > 0 {
                parameters["expected_previous_run_revision"] = inspection["snapshot"]["revision"].clone();
            }
            ok(&mut f.session, parameters);
            let waiting = poll_preparation(&mut f.session);
            assert_eq!(waiting["waiting"][0]["node_id"], "content-review", "{waiting}");
            let sha = waiting["waiting"][0]["preview"]["artifact"]["sha256"].clone();
            approve(&mut f.session, "content-review", json!({"approved":true,"artifact_sha256":sha}));
            let waiting = poll_preparation(&mut f.session);
            assert_eq!(waiting["waiting"][0]["node_id"], "native-review", "{waiting}");
            assert_eq!(waiting["waiting"][0]["preview"]["proposal"]["scene_role"], role);
            if attempt == 0 {
                assert_eq!(f.session.project, before);
            }
            approve(&mut f.session, "native-review", json!({"approved":true}));
            assert_eq!(apply(&mut f.session, "apply")["ok"], true);
            let done = poll_preparation(&mut f.session);
            assert_eq!(done["status"], "succeeded", "{done}");
            let seq = f.session.state.active_sequence.unwrap();
            let receipts: Value = serde_json::from_str(&f.session.project.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap();
            assert_eq!(receipts[group].as_array().unwrap().len(), 1);
            assert_eq!(f.session.project.podcast_graphics.len(), 1);
        }
    }
}

#[test]
fn lecture_band_result_context_binds_chapter_cards_after_the_first_native_apply() {
    let _guard = ASYNC_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = fixture("Connected lecture navigation");
    let mut nodes = vec![node("project", "project.context", json!({})), node("band-context", "native.result_context", json!({}))];
    let mut edges = vec![
        edge("project", "project", "band-plan", "project"),
        edge("band-apply", "result", "band-context", "result"),
        edge("band-context", "project", "cards-plan", "project"),
    ];
    for (stage, kind, role) in [("band", "lecture.band.plan", "lecture-band"), ("cards", "lecture.chapters.plan", "chapter-card")] {
        let bundle = f.root.join(format!("{stage}.json"));
        std::fs::write(&bundle, serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":[{"id":stage,"source_id":stage,"role":role,"start":1,"end":5,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":4,"source":{"format":"generated-navigation-fixture"},"layers":[{"key":"title","name":"Chapter title","kind":"text","text":"Chapter one","font":"Arial","style":"Regular","size":36,"position":[960,540],"fill":[1,1,1,1]}]}}]})).unwrap()).unwrap();
        let supplied = format!("{stage}-supplied");
        let content = format!("{stage}-content");
        let plan = format!("{stage}-plan");
        let review = format!("{stage}-review");
        let apply = format!("{stage}-apply");
        nodes.extend([
            node(&supplied, "artifact.supplied", json!({"path":bundle,"contract":"scene-bundle"})),
            node(&content, "review.artifact", json!({})),
            node(&plan, kind, json!({})),
            node(&review, "review.native", json!({})),
            node(&apply, "native.apply", json!({})),
        ]);
        edges.extend([
            edge(&supplied, "artifact", &content, "artifact"),
            edge(&content, "approved", &plan, "authored"),
            edge(&plan, "proposal", &review, "proposal"),
            edge(&review, "reviewed", &apply, "reviewed"),
        ]);
    }
    let graph = json!({"format":"appa.workflow","version":1,"id":"connected-navigation","name":"Connected lecture navigation","nodes":nodes,"edges":edges,"outputs":[{"name":"band","node":"band-apply","port":"result"},{"name":"chapters","node":"cards-apply","port":"result"}]});
    let before = f.session.project.clone();
    start(&mut f.session, graph);
    for id in ["band-content", "cards-content"] {
        let waiting = poll_preparation(&mut f.session);
        let review = waiting["waiting"].as_array().unwrap().iter().find(|review| review["node_id"] == id).unwrap();
        let sha = review["preview"]["artifact"]["sha256"].clone();
        approve(&mut f.session, id, json!({"approved":true,"artifact_sha256":sha}));
    }
    let waiting = poll_preparation(&mut f.session);
    assert_eq!(waiting["waiting"][0]["node_id"], "band-review");
    assert_eq!(f.session.project, before);
    approve(&mut f.session, "band-review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "band-apply")["ok"], true);
    let waiting = poll_preparation(&mut f.session);
    assert_eq!(waiting["waiting"][0]["node_id"], "cards-review", "{waiting}");
    assert_eq!(waiting["waiting"][0]["preview"]["proposal"]["binding"]["project_revision"], f.session.revision);
    approve(&mut f.session, "cards-review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "cards-apply")["ok"], true);
    let done = poll_preparation(&mut f.session);
    assert_eq!(done["status"], "succeeded", "{done}");
    let seq = f.session.state.active_sequence.unwrap();
    let receipts: Value = serde_json::from_str(&f.session.project.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap();
    assert_eq!(receipts["frame"].as_array().unwrap().len(), 1);
    assert_eq!(receipts["chapter"].as_array().unwrap().len(), 1);
}

#[test]
fn inspect_source_media_keeps_real_file_identity_without_a_selected_episode() {
    let mut f = fixture("source-media");
    let sequence = f.session.state.active_sequence.unwrap();
    let item_id = *f.session.project.items.iter().find(|(_, item)| item.as_media().is_some()).unwrap().0;
    f.session.state.active_sequence = None;
    let before = serde_json::to_value(&f.session.project).unwrap();
    let revision = f.session.revision;
    let dirty = f.session.is_dirty();
    let found = inspect(&mut f.session);
    assert!(found["lecture_context"].is_null());
    let sources = found["source_media"].as_array().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["id"], item_id.0);
    assert_eq!(sources[0]["path"], f.root.join("voice.wav").to_string_lossy().as_ref());
    assert_eq!(sources[0]["kind"], "AudioOnly");
    assert_eq!(sources[0]["offline"], false);
    assert_eq!(sources[0]["episode_sequences"], json!([sequence.0]));
    assert_eq!(serde_json::to_value(&f.session.project).unwrap(), before);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.is_dirty(), dirty);
    // Offline source files remain diagnosable; stills and generated assets are not footage.
    let media = Arc::make_mut(&mut f.session.project).items.get_mut(&item_id).unwrap().as_media_mut().unwrap();
    media.offline = true;
    media.info.kind = assembly_media::MediaKind::Movie;
    let found = inspect(&mut f.session);
    assert_eq!(found["source_media"][0]["offline"], true);
    assert_eq!(found["source_media"][0]["kind"], "Movie");
    for kind in [assembly_media::MediaKind::Still, assembly_media::MediaKind::Synthetic] {
        Arc::make_mut(&mut f.session.project).items.get_mut(&item_id).unwrap().as_media_mut().unwrap().info.kind = kind;
        assert_eq!(inspect(&mut f.session)["source_media"], json!([]));
    }
}

#[test]
fn configure_edge_rewire_invalidates_the_target_and_its_downstream_only() {
    let mut f = fixture("Configure rewire");
    let mut graph = gain(&f.session, true);
    start(&mut f.session, graph.clone());
    // Edge-only change: feed `tracks` from `independent` instead of `project`; no settings move.
    graph["edges"][0]["from"]["node"] = json!("independent");
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    // `tracks` and every started node downstream of it is invalidated and reruns.
    for id in ["tracks", "gain", "review", "gain2", "review2"] {
        assert_eq!(result["snapshot"]["run"]["states"][id]["attempt"], 2, "{id}");
    }
    // The swapped-in source and the untouched root keep their results.
    for id in ["project", "independent"] {
        assert_eq!(result["snapshot"]["run"]["states"][id]["attempt"], 1, "{id}");
    }
}

#[test]
fn configure_clears_every_apply_authorization_but_keeps_unchanged_review_drafts() {
    let mut f = fixture("Configure authorizations");
    let mut graph = gain(&f.session, true);
    start(&mut f.session, graph.clone());
    approve(&mut f.session, "review", json!({"approved":true}));
    approve(&mut f.session, "review2", json!({"approved":true}));
    let before = inspect(&mut f.session);
    let authorized = before["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply2").unwrap();
    assert!(authorized["review_token"].is_string(), "{authorized}");
    // Reconfigure only branch 1; apply2 is untouched yet loses its apply authorization.
    graph["nodes"][2]["settings"]["volume_db"] = json!(-3);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["run"]["states"]["apply2"]["attempt"], 1);
    let cleared = result["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply2").cloned().unwrap();
    assert!(cleared["review_token"].is_null(), "{cleared}");
    // The unchanged branch keeps its human review draft.
    assert_eq!(result["snapshot"]["review_drafts"]["review2"], json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply2")["error"]["code"], "review_required");
}

#[test]
fn configure_mutates_the_same_run_in_place_without_a_new_journal_entry() {
    let mut f = fixture("Configure in place");
    let mut graph = gain(&f.session, true);
    start(&mut f.session, graph.clone());
    let before = inspect(&mut f.session);
    let run_id = before["snapshot"]["run_id"].clone();
    let runs = before["runs"].as_array().unwrap().len();
    graph["nodes"][6]["settings"]["volume_db"] = json!(-8);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["snapshot"]["run_id"], run_id);
    let after = inspect(&mut f.session);
    assert_eq!(after["runs"].as_array().unwrap().len(), runs);
    assert_eq!(after["active_run_id"], run_id);
}

#[test]
fn configure_is_rejected_while_a_native_apply_is_uncertain() {
    let mut f = fixture("Configure uncertain");
    let graph = gain(&f.session, false);
    start(&mut f.session, graph.clone());
    approve(&mut f.session, "review", json!({"approved":true}));
    f.fail.store(2, Ordering::SeqCst);
    assert_eq!(apply(&mut f.session, "apply")["error"]["code"], "journal_io");
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "uncertain");
    let rejected = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(rejected["error"]["code"], "uncertain_apply", "{rejected}");
}

#[test]
fn declared_groups_survive_the_graph_library_save_and_load() {
    let mut f = fixture("Group library");
    let mut graph = gain(&f.session, false);
    graph["groups"] = json!([
        {"id":"gainpass","name":"Gain pass","kind":"director","nodes":["project","tracks","gain","review","apply"],"root":"project"},
        {"id":"sound","name":"Sound","kind":"stage","nodes":["gain","review","apply"]}
    ]);
    ok(&mut f.session, json!({"op":"save","expected_library_revision":0,"expected_project_path":f.root.join("episode.assembly"),"graph":graph}));
    let loaded = ok(&mut f.session, json!({"op":"load","graph_id":"gain-test"}));
    assert_eq!(loaded["graph"]["groups"], graph["groups"]);
}

#[test]
fn configure_with_a_groups_only_change_reruns_nothing() {
    let mut f = fixture("Configure groups only");
    let mut graph = gain(&f.session, false);
    start(&mut f.session, graph.clone());
    let before = inspect(&mut f.session)["snapshot"]["run"]["states"].clone();
    // Same nodes, edges and skills; only a presentation group is added.
    graph["groups"] = json!([
        {"id":"gainpass","name":"Gain pass","kind":"director","nodes":["project","tracks","gain","review","apply"],"root":"project"},
        {"id":"sound","name":"Sound","kind":"stage","nodes":["gain","review","apply"]}
    ]);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    // No member is invalidated: every attempt counter is untouched.
    for id in ["project", "tracks", "gain", "review", "apply"] {
        assert_eq!(result["snapshot"]["run"]["states"][id]["attempt"], before[id]["attempt"], "{id}");
    }
    assert_eq!(result["snapshot"]["graph"]["groups"][0]["id"], "gainpass");
    assert_eq!(result["snapshot"]["graph"]["groups"][1]["kind"], "stage");
}

/// A graph sent back through the webview (JSON.parse, JSON.stringify) writes -6.0 as -6: the same setting. Configure
/// must not take it for a change and step back the landed result (ep12 v4: AutoDecide undid the placed B-roll, whose
/// durations were 4.0, and the rerun then failed on the wrong sequence).
#[test]
fn configure_treats_a_whole_float_and_its_integer_as_the_same_setting() {
    let mut f = fixture("Configure number forms");
    let mut graph = gain(&f.session, true);
    graph["nodes"][2]["settings"]["volume_db"] = json!(-6.0);
    start(&mut f.session, graph.clone());
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    graph["nodes"][2]["settings"]["volume_db"] = json!(-6);
    graph["nodes"][6]["settings"]["volume_db"] = json!(-8);
    let result = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(result["ok"], true, "{result}");
    assert!(!result["snapshot"]["intents"]["apply"].is_null(), "the landed gain stays");
    assert_eq!(result["snapshot"]["run"]["states"]["gain"]["attempt"], 1);
    assert_eq!(result["snapshot"]["run"]["states"]["gain2"]["attempt"], 2);
}

// --- S1: sound.level.plan -----------------------------------------------------------------------

/// A 1 kHz mono sine of `amp` amplitude over `secs` at 48 kHz (silence when `amp` is 0).
fn sine(secs: f64, amp: f32) -> Vec<f32> {
    let sr = 48_000.0;
    (0..(secs * sr) as usize).map(|i| (amp as f64 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / sr).sin()) as f32).collect()
}
/// A saved 4-audio-track sequence: A1 loud dialogue, A2 quiet dialogue, A3 empty, A4 silent clip.
fn sound_fixture(title: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-sound-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let fail = Arc::new(AtomicUsize::new(0));
    let mut session = Session::new(Arc::new(FailingWrites { fail: fail.clone() }));
    session.execute("file.newSequence", json!({"name":title,"audio":4,"video":1,"sampleRate":48000})).unwrap();
    // import_bytes keeps the decoded source in the pool (file.import's streaming probe misreads a
    // bare WAV); the preparation worker forks that pool, so it measures without re-reading disk.
    for (file, amp, track, dialogue) in [("loud.wav", 0.7, "A1", true), ("quiet.wav", 0.01, "A2", true), ("silent.wav", 0.0, "A4", false)] {
        let inter: Vec<f32> = sine(2.0, amp).iter().flat_map(|v| [*v, *v]).collect();
        let bytes = assembly_engine::previews::write_wav_f32(&inter, 48_000);
        let path = root.join(file);
        std::fs::write(&path, &bytes).unwrap();
        let item = assembly_engine::commands::import_bytes(&mut session, path.to_str().unwrap(), bytes.into(), None).unwrap();
        let clip = session.execute("timeline.place", json!({"item":item.0,"audioTrack":track,"seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap();
        if dialogue {
            session.execute("soundCleanup.setType", json!({"clips":[clip],"type":"dialogue"})).unwrap();
        }
    }
    session.execute("edit.deselectAll", json!({})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session, fail }
}
fn sound_graph(settings: Value) -> Value {
    json!({"format":"appa.workflow","version":1,"id":"sound-test","name":"Sound","nodes":[
        node("project","project.context",json!({})),
        node("tracks","project.tracks",json!({})),
        node("sound","sound.level.plan",settings),
        node("review","review.native",json!({})),
        node("apply","native.apply",json!({})),
    ],"edges":[
        edge("project","project","tracks","project"),
        edge("tracks","tracks","sound","tracks"),
        edge("sound","proposal","review","proposal"),
        edge("review","reviewed","apply","reviewed"),
    ],"outputs":[json!({"name":"leveled","node":"apply","port":"result"})]})
}
fn start_raw(s: &mut Session, g: Value) -> Value {
    let bound = inspect(s);
    request(s, json!({"op":"start","run_id":"sound-raw","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":g}))
}
#[test]
fn sound_level_measures_each_track_and_proposes_gain_toward_the_default_target() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = sound_fixture("Levels");
    let snap = start(&mut f.session, sound_graph(json!({"denoise":false})));
    assert_eq!(snap["status"], "preparing");
    let done = poll_preparation(&mut f.session);
    assert_eq!(done["status"], "awaiting_review");
    let preview = &done["waiting"][0]["preview"];
    let proposal = &preview["proposal"];
    assert_eq!(proposal["kind"], "sound_level");
    assert_eq!(proposal["denoise"], false);
    assert_eq!(proposal["target_lufs"], -23.0); // default from prefs.audio.loudness_target(Dialogue)
    assert!(preview["summary"].is_string() && preview["before"].is_string() && preview["after"].is_string());
    let tracks = proposal["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    assert!(tracks[0]["measured_lufs"].as_f64().unwrap() > tracks[1]["measured_lufs"].as_f64().unwrap());
    assert_eq!(tracks[0]["gain_db"], -12.0); // loud: cut, clamped
    assert_eq!(tracks[0]["before_volume_db"], 0.0);
    assert_eq!(tracks[1]["gain_db"], 12.0); // quiet: boost, clamped
    assert_eq!(tracks[2]["skipped"], "empty track");
    assert_eq!(tracks[3]["skipped"], "silent");
}
/// A quiet voice with two near-full-scale peaks (a laugh, a cough): under the target, so it wants a raise, but its
/// peaks are already above -1 dBTP, so the raise is held (0 dB) and the proposal says why, instead of clipping them.
#[test]
fn sound_level_never_raises_a_track_into_clipping() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = sound_fixture("Peaks");
    let root = f.root.clone();
    let s = &mut f.session;
    let mut mono = sine(2.0, 0.01);
    for k in 0..2 {
        for v in &mut mono[k * 48_000 + 12_000..k * 48_000 + 12_480] {
            *v *= 90.0; // 0.9 peaks, 10 ms each
        }
    }
    let inter: Vec<f32> = mono.iter().flat_map(|v| [*v, *v]).collect();
    let bytes = assembly_engine::previews::write_wav_f32(&inter, 48_000);
    let path = root.join("peaky.wav");
    std::fs::write(&path, &bytes).unwrap();
    let item = assembly_engine::commands::import_bytes(s, path.to_str().unwrap(), bytes.into(), None).unwrap();
    s.execute("timeline.place", json!({"item":item.0,"audioTrack":"A3","seconds":0.0})).unwrap();
    s.execute("file.save", json!({})).unwrap();
    let snap = start(s, sound_graph(json!({"target_lufs":-10.0})));
    assert_eq!(snap["status"], "preparing");
    let done = poll_preparation(s);
    let proposal = &done["waiting"][0]["preview"]["proposal"];
    let tracks = proposal["tracks"].as_array().unwrap();
    let peaky = &tracks[2];
    assert!(peaky["measured_lufs"].as_f64().unwrap() < -12.0, "{peaky}");
    assert!(peaky["peak_dbtp"].as_f64().unwrap() > -1.0, "{peaky}");
    assert_eq!(peaky["gain_db"], 0.0, "{peaky}");
    assert!(peaky["held_by_peak"].as_str().unwrap().contains("clip"), "{peaky}");
    assert!(tracks[1]["gain_db"].as_f64().unwrap() > 6.0, "a quiet track with headroom still gets its raise");
    assert!(tracks[1].get("held_by_peak").is_none());
    assert!(proposal["summary"].as_str().unwrap().contains("held below the target"), "{proposal}");
}
#[test]
fn sound_level_apply_sets_volumes_and_denoises_dialogue_in_one_undo() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = sound_fixture("Apply");
    let undo = f.session.history.undo.len();
    start(&mut f.session, sound_graph(json!({"denoise":true,"target_lufs":-23.0})));
    poll_preparation(&mut f.session);
    approve(&mut f.session, "review", json!({"approved":true}));
    let applied = apply(&mut f.session, "apply");
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["snapshot"]["status"], "succeeded");
    {
        let seq = f.session.active_sequence().unwrap();
        assert_eq!(seq.audio_tracks[0].volume_db, -12.0); // loud cut (0 + -12)
        assert_eq!(seq.audio_tracks[1].volume_db, 12.0); // quiet boost (0 + 12)
        assert_eq!(seq.audio_tracks[2].volume_db, 0.0); // empty track untouched
        assert_eq!(seq.audio_tracks[3].volume_db, 0.0); // silent track untouched
        let denoised = seq.audio_tracks.iter().flat_map(|t| &t.items).filter(|it| it.essential.as_ref().is_some_and(|e| e.repair.noise.on)).count();
        assert_eq!(denoised, 2); // the dialogue clips of the two measured tracks
    }
    assert_eq!(f.session.history.undo.len(), undo + 1);
    f.session.undo().unwrap();
    let seq = f.session.active_sequence().unwrap();
    assert_eq!(seq.audio_tracks[0].volume_db, 0.0);
    assert_eq!(seq.audio_tracks[1].volume_db, 0.0);
    assert!(seq.audio_tracks.iter().flat_map(|t| &t.items).all(|it| it.essential.as_ref().is_none_or(|e| !e.repair.noise.on)));
}
#[test]
fn sound_level_apply_refuses_a_stale_proposal() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = sound_fixture("Stale");
    start(&mut f.session, sound_graph(json!({"denoise":false,"target_lufs":-23.0})));
    poll_preparation(&mut f.session);
    approve(&mut f.session, "review", json!({"approved":true}));
    f.session.execute("file.newBin", json!({"name":"Manual"})).unwrap();
    let before = f.session.project.clone();
    assert_eq!(apply(&mut f.session, "apply")["error"]["code"], "stale_inputs");
    assert_eq!(f.session.project, before);
}
#[test]
fn sound_level_settings_schema_rejects_bad_bounds_types_and_fields() {
    let mut f = sound_fixture("Schema");
    for bad in [
        json!({"denoise":false,"target_lufs":-40.0}), // below -30
        json!({"denoise":false,"target_lufs":-5.0}),  // above -8
        json!({"denoise":"yes"}),                     // not a boolean
        json!({"denoise":false,"extra":1}),           // unknown field
    ] {
        let v = start_raw(&mut f.session, sound_graph(bad.clone()));
        assert_eq!(v["ok"], false, "{bad} -> {v}");
        assert_eq!(v["error"]["code"], "invalid_settings", "{bad} -> {v}");
    }
}

#[test]
fn footage_log_node_exposes_both_analysis_artifacts_and_fails_clearly_when_missing() {
    let mut f = fixture("Footage log");
    let analysis = f.root.join("analysis dir");
    std::fs::create_dir(&analysis).unwrap();
    let catalog = ok(&mut f.session, json!({"op":"catalog"}));
    let entry = catalog["node_types"].as_array().unwrap().iter().find(|node| node["id"] == "footage.log").unwrap().clone();
    assert_eq!(entry["outputs"], json!([{"name":"footage_log","kind":"footage-log","required":true},{"name":"sync_map","kind":"sync-map","required":true}]));
    assert_eq!(entry["settings_schema"]["required"], json!(["folder", "analysis_dir"]));
    let graph = |settings: Value| {
        json!({"format":"appa.workflow","version":1,"id":"footage","name":"Footage","nodes":[node("log","footage.log",settings)],"edges":[],
            "outputs":[{"name":"log","node":"log","port":"footage_log"},{"name":"map","node":"log","port":"sync_map"}]})
    };
    let settings = json!({"folder":"/Footage/Episode 1","analysis_dir":analysis});
    let valid = ok(&mut f.session, json!({"op":"validate","graph":graph(settings.clone())}));
    assert_eq!(valid["valid"], true, "{valid}");
    let invalid = ok(&mut f.session, json!({"op":"validate","graph":graph(json!({"folder":"/Footage"}))}));
    assert_eq!(invalid["valid"], false, "analysis_dir is required");
    let missing = start(&mut f.session, graph(settings.clone()));
    assert_eq!(missing["run"]["states"]["log"]["status"], "Failed");
    assert!(missing["run"]["states"]["log"]["message"].as_str().unwrap().contains("Footage analysis output is missing"), "{missing}");
    for (name, body) in [("footage-log.md", "# Footage log\n"), ("footage-log-full.md", "full log\n"), ("sync-map.csv", "mic,camera\n")] {
        std::fs::write(analysis.join(name), body).unwrap();
    }
    let mut ready = fixture("Footage log ready");
    let done = start(&mut ready.session, graph(settings));
    assert_eq!(done["run"]["states"]["log"]["status"], "Succeeded", "{done}");
    assert_eq!(done["outputs"]["log"]["kind"], "footage-log");
    assert_eq!(done["outputs"]["log"]["payload"]["full"]["bytes"], 9);
    assert_eq!(done["outputs"]["map"]["kind"], "sync-map");
    assert_eq!(done["outputs"]["map"]["payload"]["file"]["path"], json!(analysis.join("sync-map.csv")));
}

#[test]
fn moments_pick_is_registered_and_stops_until_moments_are_picked() {
    let mut f = fixture("Pick moments");
    let analysis = f.root.join("analysis dir");
    std::fs::create_dir(&analysis).unwrap();
    for (name, body) in [("footage-log.md", "# Footage log\n"), ("footage-log-full.md", "full log\n"), ("sync-map.csv", "mic,camera\n")] {
        std::fs::write(analysis.join(name), body).unwrap();
    }
    let catalog = ok(&mut f.session, json!({"op":"catalog"}));
    let entry = catalog["node_types"].as_array().unwrap().iter().find(|node| node["id"] == "moments.pick").unwrap().clone();
    assert_eq!(entry["inputs"], json!([{"name":"footage_log","kind":"footage-log","required":true}]));
    assert_eq!(entry["outputs"], json!([{"name":"paper_edit","kind":"paper-edit","required":true}]));
    assert_eq!(entry["effect"], "prepare");
    assert_eq!(entry["settings_schema"]["properties"]["format"]["enum"], json!(["hype", "montage", "interview", "clips", "teaser", "short"]));
    let graph = |settings: Value| {
        json!({"format":"appa.workflow","version":1,"id":"pick","name":"Pick","nodes":[node("log","footage.log",json!({"folder":"/Footage/Episode 1","analysis_dir":analysis})),node("pick","moments.pick",settings)],
            "edges":[edge("log","footage_log","pick","footage_log")],"outputs":[{"name":"edit","node":"pick","port":"paper_edit"}]})
    };
    let empty = json!({"format":"hype","brief":"","target_seconds":60,"path":""});
    assert_eq!(ok(&mut f.session, json!({"op":"validate","graph":graph(empty.clone())}))["valid"], true);
    for format in ["teaser", "short"] {
        assert_eq!(ok(&mut f.session, json!({"op":"validate","graph":graph(json!({"format":format,"target_seconds":45}))}))["valid"], true, "{format}");
    }
    for bad in
        [json!({"format":"trailer","target_seconds":60}), json!({"format":"hype","target_seconds":60,"brief":"x".repeat(4001)}), json!({"format":"hype"})]
    {
        assert_eq!(ok(&mut f.session, json!({"op":"validate","graph":graph(bad.clone())}))["valid"], false, "{bad}");
    }
    let run = start(&mut f.session, graph(empty));
    assert_eq!(run["run"]["states"]["log"]["status"], "Succeeded", "{run}");
    assert_eq!(run["run"]["states"]["pick"]["status"], "Failed");
    assert!(run["run"]["states"]["pick"]["message"].as_str().unwrap().contains("Press Pick moments"), "{run}");
}
#[test]
fn many_independent_preparation_steps_queue_instead_of_failing() {
    let _serial = ASYNC_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = fixture("Async queue");
    let media = f.root.join("voice.wav");
    // More steps than the default worker slots: the overflow waits as "queued" and starts as slots free.
    let ids: Vec<String> = (0..12).map(|i| format!("media{i}")).collect();
    let nodes: Vec<Value> = ids.iter().map(|id| node(id, "media.file", json!({"path":media}))).collect();
    let outputs: Vec<Value> = ids.iter().map(|id| json!({"name":id,"node":id,"port":"media"})).collect();
    let snap =
        start(&mut f.session, json!({"format":"appa.workflow","version":1,"id":"many-media","name":"Many media","nodes":nodes,"edges":[],"outputs":outputs}));
    for id in &ids {
        assert_ne!(snap["run"]["states"][id]["status"], "Failed", "{snap}");
    }
    let done = poll_preparation(&mut f.session);
    assert_eq!(done["status"], "succeeded", "{done}");
    for id in &ids {
        assert_eq!(done["outputs"][id]["kind"], "media-file");
    }
}

#[test]
fn structural_checkpoint_holds_independent_work_until_fresh_explicit_approval() {
    let mut f = fixture("Structure first");
    let mut graph = gain(&f.session, false);
    graph["nodes"].as_array_mut().unwrap().push(node("later", "project.context", json!({})));
    let bound = inspect(&mut f.session);
    let started = ok(
        &mut f.session,
        json!({"op":"start","run_id":"structure-first","graph":graph,
        "binding":bound["binding"],"expected_project_revision":bound["project_revision"],
        "structure_review":{"after_nodes":["apply"]}}),
    );
    assert_eq!(started["snapshot"]["run"]["states"]["later"]["attempt"], 0);
    assert_eq!(action(&mut f.session, "approve_structure", json!({"approved":true}))["error"]["code"], "review_required");
    approve(&mut f.session, "review", json!({"approved":true}));
    let applied = apply(&mut f.session, "apply");
    assert_eq!(applied["snapshot"]["status"], "awaiting_structure_review", "{applied}");
    assert_eq!(applied["snapshot"]["run"]["states"]["later"]["attempt"], 0);
    assert!(graph_runtime::awaiting_review(&f.session));
    assert_eq!(action(&mut f.session, "approve_structure", json!({"approved":false}))["error"]["code"], "review_required");
    let before = inspect(&mut f.session);
    let body = json!({"op":"approve_structure","approved":true,"run_id":"structure-first",
        "expected_run_revision":before["snapshot"]["revision"],"expected_project_revision":before["project_revision"]});
    let approved = ok(&mut f.session, body.clone());
    assert_eq!(approved["snapshot"]["status"], "succeeded", "{approved}");
    assert_eq!(approved["snapshot"]["run"]["states"]["later"]["attempt"], 1);
    assert_eq!(request(&mut f.session, body)["error"]["code"], "revision_conflict");
}

#[test]
fn checkpoint_rejects_hostile_input_and_does_not_start_jobs() {
    for checkpoint in [
        json!({"after_nodes":[]}),
        json!({"after_nodes":["unknown"]}),
        json!({"after_nodes":["gain"]}),
        json!({"after_nodes":["apply","apply"]}),
        json!({"after_nodes":["apply"],"approved":true}),
    ] {
        let mut f = fixture("Invalid checkpoint");
        let graph = gain(&f.session, false);
        let bound = inspect(&mut f.session);
        let rejected = request(
            &mut f.session,
            json!({"op":"start","run_id":"bad-checkpoint","graph":graph,
            "binding":bound["binding"],"expected_project_revision":bound["project_revision"],"structure_review":checkpoint}),
        );
        assert_eq!(rejected["error"]["code"], "invalid_checkpoint", "{rejected}");
        assert!(inspect(&mut f.session)["snapshot"].is_null());
    }
}

#[test]
fn structural_approval_never_approves_an_independent_review() {
    let mut f = fixture("Keep design approvals");
    let graph = gain(&f.session, true);
    let bound = inspect(&mut f.session);
    ok(
        &mut f.session,
        json!({"op":"start","run_id":"reviews-separate","graph":graph,
        "binding":bound["binding"],"expected_project_revision":bound["project_revision"],"structure_review":{"after_nodes":["apply"]}}),
    );
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["snapshot"]["status"], "awaiting_structure_review");
    let continued = action(&mut f.session, "approve_structure", json!({"approved":true}));
    assert_eq!(continued["ok"], true, "{continued}");
    assert_eq!(continued["snapshot"]["run"]["states"]["review2"]["status"], "AwaitingReview");
    assert_eq!(continued["snapshot"]["run"]["states"]["apply2"]["attempt"], 0);
}

#[test]
fn checkpoint_survives_reopen_and_structural_revision_requires_approval_again() {
    let mut f = fixture("Retained checkpoint");
    let mut graph = gain(&f.session, false);
    graph["nodes"].as_array_mut().unwrap().push(node("later", "project.context", json!({})));
    let bound = inspect(&mut f.session);
    ok(
        &mut f.session,
        json!({"op":"start","run_id":"retained","graph":graph,
        "binding":bound["binding"],"expected_project_revision":bound["project_revision"],"structure_review":{"after_nodes":["apply"]}}),
    );
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["ok"], true);
    f.session.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::new(Arc::new(FsServices));
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_eq!(inspect(&mut reopened)["snapshot"]["status"], "awaiting_structure_review");
    assert_eq!(action(&mut reopened, "approve_structure", json!({"approved":true}))["ok"], true);
    // Undo evidence is session-local; revise with the original session that owns it.
    graph["nodes"][2]["settings"]["volume_db"] = json!(-12);
    let changed = action(&mut f.session, "configure", json!({"graph":graph}));
    assert_eq!(changed["ok"], true, "{changed}");
    assert_eq!(changed["snapshot"]["structure_review"]["approved"], false);
    approve(&mut f.session, "review", json!({"approved":true}));
    assert_eq!(apply(&mut f.session, "apply")["snapshot"]["status"], "awaiting_structure_review");
}

#[test]
fn cancellation_and_hand_edits_cannot_release_finishing() {
    for cancel in [false, true] {
        let mut f = fixture("Keep manual draft");
        let mut graph = gain(&f.session, false);
        graph["nodes"].as_array_mut().unwrap().push(node("later", "project.context", json!({})));
        let bound = inspect(&mut f.session);
        ok(
            &mut f.session,
            json!({"op":"start","run_id":"keep-draft","graph":graph,
            "binding":bound["binding"],"expected_project_revision":bound["project_revision"],"structure_review":{"after_nodes":["apply"]}}),
        );
        approve(&mut f.session, "review", json!({"approved":true}));
        assert_eq!(apply(&mut f.session, "apply")["ok"], true);
        if cancel {
            assert_eq!(action(&mut f.session, "cancel", json!({}))["ok"], true);
        } else {
            let track = f.session.active_sequence().unwrap().audio_tracks[0].id.0;
            f.session.execute("timeline.setTrack", json!({"track":track,"name":"Hand edited"})).unwrap();
        }
        let before = f.session.project.clone();
        assert_eq!(action(&mut f.session, "approve_structure", json!({"approved":true}))["ok"], false);
        assert_eq!(f.session.project, before);
        assert_eq!(inspect(&mut f.session)["snapshot"]["run"]["states"]["later"]["attempt"], 0);
    }
}

#[test]
fn scoped_recipe_save_reopens_with_fresh_inputs_required_and_preserves_style() {
    let mut f = fixture("Explicit reuse");
    let graph = gain(&f.session, false);
    let before = f.session.project.clone();
    let path = f.session.path.clone().unwrap();
    let save = json!({"op":"save_recipe","graph":graph,"id":"my-audio-style","name":"My audio style",
        "scope":"project","expected_project_path":path,"expected_library_revision":0});
    for scope in [Value::Null, json!("global"), json!("show")] {
        let mut invalid = save.clone();
        invalid["scope"] = scope;
        assert_eq!(request(&mut f.session, invalid)["ok"], false);
        assert_eq!(ok(&mut f.session, json!({"op":"list"}))["library_revision"], 0);
    }
    let saved = ok(&mut f.session, save);
    assert_eq!(saved["scope"], "project");
    assert_eq!(saved["valid"], false, "missing target track is a saved draft, not runnable");
    assert!(saved["graph"]["nodes"][2]["settings"].get("target_track").is_none());
    assert_eq!(saved["graph"]["nodes"][2]["settings"]["volume_db"], -6);
    assert_eq!(f.session.project, before);
    let loaded = ok(&mut f.session, json!({"op":"load","graph_id":"my-audio-style"}));
    assert_eq!(loaded["graph"], saved["graph"]);
    let mut second = fixture("Fresh second episode");
    let track = second.session.active_sequence().unwrap().audio_tracks[0].id.0;
    let rebound = ok(&mut second.session, json!({"op":"bind_recipe","graph":loaded["graph"],"bindings":{"gain":{"target_track":track}}}));
    assert_eq!(rebound["valid"], true, "{rebound}");
    assert!(inspect(&mut second.session)["snapshot"].is_null(), "binding never starts production");
    assert_eq!(rebound["graph"]["nodes"][2]["settings"]["volume_db"], -6);
}

#[test]
fn deliverable_dispatch_is_read_only_until_confirmation() {
    let mut f = fixture("Deliverables");
    let before = f.session.project.clone();
    let jobs = f.session.jobs.len();
    let available = ok(&mut f.session, json!({"op":"deliverables"}));
    assert!(!available["deliverables"].as_array().unwrap().is_empty());
    assert_eq!(available["session_id"], f.session.assistant_session_id);
    for params in [json!({"op":"export_selected"}), json!({"op":"export_selected","confirmed":true,"cancelled":true})] {
        assert_eq!(ok(&mut f.session, params)["started"], false);
    }
    assert_eq!(f.session.jobs.len(), jobs);
    assert_eq!(f.session.project, before);
}
