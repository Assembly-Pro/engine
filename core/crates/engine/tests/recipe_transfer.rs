//! Cross-project recipe transfer changes only the chosen destination library.
use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    source: Session,
    target: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn request(session: &mut Session, params: Value) -> Value {
    graph_runtime::request(session, &params).unwrap()
}
fn ok(session: &mut Session, params: Value) -> Value {
    let out = request(session, params);
    assert_eq!(out["ok"], true, "{out}");
    out
}
fn saved_project(path: &Path, name: &str) -> Session {
    let mut session = Session::default();
    session.execute("file.newSequence", json!({"name":name,"fps":30})).unwrap();
    session.execute("captions.add", json!({"seconds":0,"durationSeconds":2,"text":name})).unwrap();
    session.execute("file.saveAs", json!({"path":path})).unwrap();
    session
}
fn library(session: &Session) -> PathBuf {
    PathBuf::from(format!("{}.fcgraphs.json", session.path.as_deref().unwrap()))
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
fn old_episode_graph() -> Value {
    json!({"format":"appa.workflow","version":1,"id":"old-episode","name":"Episode one style","nodes":[
        node("project","project.context",json!({})),
        node("log","footage.log",json!({"folder":"/old-episode/media","analysis_dir":"/old-episode/analysis"})),
        node("frame","shot.frame",json!({"framing":"tight","headroom":0.12,
            "two_up":{"mode":"composed","left":"old-host.mov","right":"old-guest.mov","match_face_size":true}})),
        node("decision","judgment.edit",json!({"instruction":"Tighten repeated thoughts","target_seconds":60,
            "scope":"between","scope_from":"old opening words","scope_to":"old closing words",
            "path":"/old-episode/decision.json","decided_for":"old-transcript-fingerprint"}))],
        "edges":[edge("project","project","frame","project"),edge("log","footage_log","frame","footage_log"),
            edge("project","project","decision","project")],"outputs":[]})
}
fn context_graph(id: &str, name: &str) -> Value {
    json!({"format":"appa.workflow","version":1,"id":id,"name":name,
        "nodes":[node("project","project.context",json!({}))],"edges":[],"outputs":[]})
}
fn save(session: &mut Session, graph: Value) {
    let current = ok(session, json!({"op":"list"}));
    ok(
        session,
        json!({"op":"save","graph":graph,"expected_project_path":current["project_path"],
        "expected_library_revision":current["library_revision"]}),
    );
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("appa-recipe-transfer-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let mut source = saved_project(&root.join("source.assembly"), "Source episode");
        let target = saved_project(&root.join("target.assembly"), "Destination episode");
        save(&mut source, old_episode_graph());
        Self { root, source, target }
    }
    fn inspect_source(&mut self) -> Value {
        let path = self.source.path.clone();
        ok(&mut self.target, json!({"op":"inspect_recipe_source","path":path}))
    }
    fn import_request(&self, inspected: &Value, id: &str, name: &str) -> Value {
        json!({"op":"import_recipe","path":inspected["path"],"source_sha256":inspected["source_sha256"],
            "source_graph_id":"old-episode","id":id,"name":name,"scope":"project",
            "expected_session_id":self.target.assistant_session_id,"expected_project_epoch":self.target.assistant_project_epoch,
            "expected_project_path":self.target.path,"expected_project_revision":self.target.revision,"expected_library_revision":0})
    }
}

#[test]
fn import_preserves_source_and_active_run_and_retains_style_without_old_inputs() {
    let mut f = Fixture::new();
    let source_project = std::fs::read(f.source.path.as_ref().unwrap()).unwrap();
    let source_library = std::fs::read(library(&f.source)).unwrap();
    let binding = ok(&mut f.target, json!({"op":"inspect"}));
    ok(
        &mut f.target,
        json!({"op":"start","run_id":"existing-run","graph":context_graph("existing", "Existing run"),
        "binding":binding["binding"],"expected_project_revision":binding["project_revision"]}),
    );
    let before = ok(&mut f.target, json!({"op":"inspect"}));
    let project = f.target.project.clone();
    let revision = f.target.revision;
    let active_sequence = f.target.state.active_sequence;
    let inspected = f.inspect_source();
    assert_eq!(inspected["graphs"], json!([{"id":"old-episode","name":"Episode one style"}]));
    assert_eq!(inspected["source_sha256"].as_str().unwrap().len(), 64);
    let params = f.import_request(&inspected, "series-style", "Series style");
    let imported = ok(&mut f.target, params);
    assert_eq!(imported["project_path"], json!(f.target.path));
    assert_eq!(imported["library_revision"], 1);
    assert_eq!(imported["duplicate"], false);
    assert_eq!(imported["graph"]["id"], "series-style");
    assert_eq!(imported["graph"]["name"], "Series style");
    let settings = |id: &str| &imported["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap()["settings"];
    assert_eq!(settings("frame")["framing"], "tight");
    assert_eq!(settings("frame")["headroom"], 0.12);
    assert_eq!(settings("frame")["two_up"]["match_face_size"], true);
    assert_eq!(settings("decision")["instruction"], "Tighten repeated thoughts");
    assert_eq!(settings("decision")["target_seconds"], 60);
    let text = serde_json::to_string(&imported["graph"]).unwrap();
    for old in ["/old-episode", "old-host.mov", "old-guest.mov", "old opening words", "old closing words", "old-transcript-fingerprint"] {
        assert!(!text.contains(old), "retained old input {old}: {text}");
    }
    assert_eq!(imported["valid"], false, "fresh input requirements must remain visible");
    assert!(!imported["required_bindings"].as_array().unwrap().is_empty());
    assert!(!imported["errors"].as_array().unwrap().is_empty());
    assert_eq!(std::fs::read(f.source.path.as_ref().unwrap()).unwrap(), source_project);
    assert_eq!(std::fs::read(library(&f.source)).unwrap(), source_library);
    assert_eq!(f.target.project, project);
    assert_eq!(f.target.revision, revision);
    assert_eq!(f.target.state.active_sequence, active_sequence);
    assert!(f.target.jobs.is_empty());
    assert_eq!(ok(&mut f.target, json!({"op":"inspect"}))["snapshot"], before["snapshot"]);
    let loaded = ok(&mut f.target, json!({"op":"load","graph_id":"series-style"}));
    assert_eq!(loaded["graph"], imported["graph"]);
}

#[test]
fn inspect_accepts_exact_project_sidecar_library_and_single_graph_without_opening_them() {
    let mut f = Fixture::new();
    let raw = f.root.join("single.json");
    std::fs::write(&raw, serde_json::to_vec(&old_episode_graph()).unwrap()).unwrap();
    let workflow = f.root.join("selected.workflow");
    std::fs::write(&workflow, serde_json::to_vec(&old_episode_graph()).unwrap()).unwrap();
    let paths = [PathBuf::from(f.source.path.as_ref().unwrap()), library(&f.source), raw, workflow];
    let project = f.target.project.clone();
    let revision = f.target.revision;
    let path = f.target.path.clone();
    for source in paths {
        let bytes = std::fs::read(&source).unwrap();
        let inspected = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":source}));
        assert_eq!(inspected["graphs"], json!([{"id":"old-episode","name":"Episode one style"}]));
        assert!(Path::new(inspected["path"].as_str().unwrap()).is_absolute());
        assert_eq!(std::fs::read(source).unwrap(), bytes);
    }
    assert_eq!(f.target.path, path);
    assert_eq!(f.target.project, project);
    assert_eq!(f.target.revision, revision);
    assert!(!library(&f.target).exists());
}

#[test]
fn stale_context_digest_selection_and_scope_cannot_write_the_destination() {
    let mut f = Fixture::new();
    let inspected = f.inspect_source();
    let original = f.import_request(&inspected, "series-style", "Series style");
    let project = f.target.project.clone();
    for patch in [
        json!({"expected_session_id":"another-session"}),
        json!({"expected_project_epoch":f.target.assistant_project_epoch + 1}),
        json!({"expected_project_path":f.source.path}),
        json!({"expected_project_revision":f.target.revision + 1}),
        json!({"expected_library_revision":99}),
        json!({"source_sha256":"0".repeat(64)}),
        json!({"source_graph_id":"unselected-graph"}),
        json!({"scope":"show"}),
        json!({"scope":null}),
    ] {
        let mut params = original.clone();
        params.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        let rejected = request(&mut f.target, params);
        assert_eq!(rejected["ok"], false, "accepted stale or unsupported input {patch}: {rejected}");
        assert!(!library(&f.target).exists());
        assert_eq!(f.target.project, project);
    }
    // The digest also protects against a source library changing after selection.
    save(&mut f.source, context_graph("new-source-graph", "New source graph"));
    assert_eq!(request(&mut f.target, original)["ok"], false);
    assert!(!library(&f.target).exists());
}

#[test]
fn identical_duplicate_is_idempotent_but_names_ids_and_changed_content_cannot_overwrite() {
    let mut f = Fixture::new();
    let inspected = f.inspect_source();
    let params = f.import_request(&inspected, "series-style", "Series style");
    let first = ok(&mut f.target, params.clone());
    let bytes = std::fs::read(library(&f.target)).unwrap();
    let repeat = ok(&mut f.target, params.clone());
    assert_eq!(repeat["duplicate"], true);
    assert_eq!(repeat["library_revision"], first["library_revision"]);
    assert_eq!(repeat["graph"], first["graph"]);
    assert_eq!(std::fs::read(library(&f.target)).unwrap(), bytes);
    for patch in [json!({"id":"another-id"}), json!({"name":"Another name"}), json!({"expected_session_id":"stale-session"})] {
        let mut conflict = params.clone();
        conflict["expected_library_revision"] = first["library_revision"].clone();
        conflict.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert_eq!(request(&mut f.target, conflict)["ok"], false, "{patch}");
        assert_eq!(std::fs::read(library(&f.target)).unwrap(), bytes);
    }
    let mut changed = old_episode_graph();
    changed["nodes"][2]["settings"]["headroom"] = json!(0.2);
    save(&mut f.source, changed);
    let refreshed = f.inspect_source();
    let mut changed_request = f.import_request(&refreshed, "series-style", "Series style");
    changed_request["expected_library_revision"] = first["library_revision"].clone();
    assert_eq!(request(&mut f.target, changed_request)["ok"], false);
    assert_eq!(std::fs::read(library(&f.target)).unwrap(), bytes);
}

#[test]
fn missing_malformed_and_unsupported_sources_leave_library_and_project_unchanged() {
    let mut f = Fixture::new();
    let project = f.target.project.clone();
    for (name, bytes) in [
        ("malformed.json", b"{broken".as_slice()),
        ("array.json", b"[]".as_slice()),
        ("future-library.json", br#"{"version":99,"revision":0,"graphs":{}}"#.as_slice()),
        ("wrong-map.json", br#"{"version":1,"revision":0,"graphs":[]}"#.as_slice()),
    ] {
        let path = f.root.join(name);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(request(&mut f.target, json!({"op":"inspect_recipe_source","path":path}))["ok"], false, "{name}");
    }
    for path in [json!(f.root.join("missing.json")), json!(f.root), json!("relative.json"), Value::Null, json!(42)] {
        assert_eq!(request(&mut f.target, json!({"op":"inspect_recipe_source","path":path}))["ok"], false, "{path}");
    }
    let mismatched = f.root.join("mismatched-library.json");
    std::fs::write(&mismatched, serde_json::to_vec(&json!({"version":1,"revision":0,"graphs":{"wrong-id":old_episode_graph()}})).unwrap()).unwrap();
    assert_eq!(request(&mut f.target, json!({"op":"inspect_recipe_source","path":mismatched}))["ok"], false);
    let oversized = f.root.join("oversized.json");
    let file = std::fs::File::create(&oversized).unwrap();
    file.set_len(32 * 1024 * 1024 + 1).unwrap();
    assert_eq!(request(&mut f.target, json!({"op":"inspect_recipe_source","path":oversized}))["ok"], false);
    for (name, graph) in [
        ("future-graph.json", {
            let mut graph = old_episode_graph();
            graph["version"] = json!(99);
            graph
        }),
        ("unknown-step.json", {
            let mut graph = old_episode_graph();
            graph["nodes"][2]["type"] = json!("missing.tool");
            graph
        }),
    ] {
        let path = f.root.join(name);
        let bytes = serde_json::to_vec(&graph).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let inspected = request(&mut f.target, json!({"op":"inspect_recipe_source","path":path}));
        if inspected["ok"] == true {
            let params = f.import_request(&inspected, "unsupported", "Unsupported");
            assert_eq!(request(&mut f.target, params)["ok"], false, "{name}");
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
    assert_eq!(f.target.project, project);
    assert!(f.target.jobs.is_empty());
    assert!(!library(&f.target).exists());
    assert!(ok(&mut f.target, json!({"op":"inspect"}))["snapshot"].is_null());
}

#[test]
fn input_free_recipe_is_valid_but_import_into_its_own_library_is_rejected() {
    let mut f = Fixture::new();
    let raw = f.root.join("context-only.json");
    std::fs::write(&raw, serde_json::to_vec(&context_graph("context-only", "Context only")).unwrap()).unwrap();
    let inspected = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":raw}));
    let mut params = f.import_request(&inspected, "context-copy", "Context copy");
    params["source_graph_id"] = json!("context-only");
    let imported = ok(&mut f.target, params);
    assert_eq!(imported["valid"], true, "{imported}");
    assert_eq!(imported["required_bindings"], json!([]));
    assert_eq!(imported["errors"], json!([]));
    let path = f.target.path.clone();
    let own = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":path}));
    let mut params = f.import_request(&own, "another-copy", "Another copy");
    params["source_graph_id"] = json!("context-copy");
    params["expected_library_revision"] = imported["library_revision"].clone();
    let before = std::fs::read(library(&f.target)).unwrap();
    assert_eq!(request(&mut f.target, params)["ok"], false);
    assert_eq!(std::fs::read(library(&f.target)).unwrap(), before);
}

#[test]
fn unsupported_node_versions_and_unknown_settings_reject_before_sanitization() {
    let mut f = Fixture::new();
    let mut version = old_episode_graph();
    version["nodes"][2]["type_version"] = json!("99");
    let mut unknown = old_episode_graph();
    unknown["nodes"][2]["settings"]["legacy_payload"] = json!("/old/private.wav");
    let mut nested = old_episode_graph();
    nested["nodes"][2]["settings"]["two_up"]["legacy_payload"] = json!("/old/private.wav");
    let mut wrong_type = old_episode_graph();
    wrong_type["nodes"][2]["settings"]["headroom"] = json!("tight");
    let project = f.target.project.clone();
    for (name, graph, code) in [
        ("node-version.json", version, "unsupported_version"),
        ("unknown-setting.json", unknown, "invalid_settings"),
        ("unknown-nested-setting.json", nested, "invalid_settings"),
        ("wrong-setting-type.json", wrong_type, "invalid_settings"),
    ] {
        let path = f.root.join(name);
        let bytes = serde_json::to_vec(&graph).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let inspected = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":path}));
        let params = f.import_request(&inspected, "bad-import", "Bad import");
        let rejected = request(&mut f.target, params);
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["error"]["code"], code, "{rejected}");
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(!library(&f.target).exists());
        assert_eq!(f.target.project, project);
    }
}

#[test]
fn external_skill_style_and_design_dependencies_are_rejected_without_losing_their_sources() {
    let mut f = Fixture::new();
    let mut skilled = old_episode_graph();
    let package = assembly_engine::workflow::skills::composition_guidance().unwrap();
    let skill_id = package.metadata.id.clone();
    skilled["skills"] = json!({});
    skilled["skills"].as_object_mut().unwrap().insert(skill_id, json!(package));
    let styled = json!({"format":"appa.workflow","version":1,"id":"old-episode","name":"External style",
        "nodes":[node("project","project.context",json!({})),
            node("color","color.apply",json!({"auto_correct":true,"strength":0.8,"style_kit":"/old/private-style.json"}))],
        "edges":[edge("project","project","color","project")],"outputs":[]});
    let designed = json!({"format":"appa.workflow","version":1,"id":"old-episode","name":"Show design",
        "nodes":[node("project","project.context",json!({})),
            node("graphic","graphic.place",json!({"design":"old-show-lower-third"}))],
        "edges":[edge("project","project","graphic","project")],"outputs":[]});
    let project = f.target.project.clone();
    let mut local_look = styled.clone();
    local_look["nodes"][1]["settings"] = json!({"look":"lib:old-episode-look","strength":0.8});
    let mut builtin_look = styled.clone();
    builtin_look["nodes"][1]["settings"] = json!({"look":"builtin:warm","strength":0.8});
    for (name, graph) in [("embedded-skill.json", skilled), ("external-style.json", styled), ("show-design.json", designed), ("project-look.json", local_look)]
    {
        let path = f.root.join(name);
        let bytes = serde_json::to_vec(&graph).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let inspected = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":path}));
        let params = f.import_request(&inspected, "dependency-import", "Dependency import");
        let rejected = request(&mut f.target, params);
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["error"]["code"], "unsupported_recipe_dependency", "{rejected}");
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(!library(&f.target).exists());
        assert_eq!(f.target.project, project);
    }
    let path = f.root.join("builtin-look.json");
    std::fs::write(&path, serde_json::to_vec(&builtin_look).unwrap()).unwrap();
    let inspected = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":path}));
    let params = f.import_request(&inspected, "builtin-style", "Built-in style");
    let imported = ok(&mut f.target, params);
    assert_eq!(imported["graph"]["nodes"][1]["settings"], json!({"look":"builtin:warm","strength":0.8}));
    assert_eq!(f.target.project, project);
}

#[cfg(unix)]
#[test]
fn a_symlink_to_the_destination_library_cannot_be_imported_as_another_source() {
    let mut f = Fixture::new();
    save(&mut f.target, old_episode_graph());
    let bytes = std::fs::read(library(&f.target)).unwrap();
    let alias = f.root.join("source-alias.json");
    std::os::unix::fs::symlink(library(&f.target), &alias).unwrap();
    let inspected = ok(&mut f.target, json!({"op":"inspect_recipe_source","path":alias}));
    let mut params = f.import_request(&inspected, "alias-copy", "Alias copy");
    params["expected_library_revision"] = json!(1);
    let rejected = request(&mut f.target, params);
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(rejected["error"]["code"], "same_source");
    assert_eq!(std::fs::read(library(&f.target)).unwrap(), bytes);
}

#[test]
fn shipped_podcast_workflow_transfers_inline_finishing_and_binds_a_fresh_episode_without_running() {
    let mut f = Fixture::new();
    let first = f.root.join("first-episode");
    let second = f.root.join("second-episode");
    for (folder, prefix) in [(&first, "first"), (&second, "second")] {
        std::fs::create_dir(folder).unwrap();
        let analysis = folder.join("analysis");
        std::fs::create_dir(&analysis).unwrap();
        for role in ["host", "guest"] {
            std::fs::write(folder.join(format!("{prefix}-{role}.wav")), assembly_media::wav::write_wav16(&vec![0.1; 3 * 8000], 1, 8000)).unwrap();
        }
        // Read-only fixture inputs for rebinding, not a claim that analysis or AI was run.
        std::fs::write(analysis.join("footage-log.md"), format!("# {prefix}-host.wav\n# {prefix}-guest.wav\n")).unwrap();
        std::fs::write(analysis.join("footage-log-full.md"), format!("Synthetic interview footage for {prefix}\n")).unwrap();
        std::fs::write(analysis.join("sync-map.csv"), format!("mic,camera\n{prefix}-host.wav,{prefix}-guest.wav\n")).unwrap();
    }
    let old_pick = first.join("first-picked.json");
    std::fs::write(
        &old_pick,
        serde_json::to_vec(&json!({"title":"First episode","format":"interview",
        "clips":[{"source":"first-host.wav","in":0.25,"out":1.5}]}))
        .unwrap(),
    )
    .unwrap();
    let mut source: Value = serde_json::from_str(include_str!("../src/workflow/templates/footage-to-rough-cut.json")).unwrap();
    source["id"] = json!("old-episode");
    source["name"] = json!("Basic podcast with finishing");
    source["review_mode"] = json!("careful");
    source["reviews"] = json!({"plan":"now","color":"now","captions":"end"});
    for n in source["nodes"].as_array_mut().unwrap() {
        match n["id"].as_str().unwrap() {
            "footage" => n["settings"] = json!({"folder":first,"analysis_dir":first.join("analysis")}),
            "pick" => {
                n["settings"] = json!({"format":"interview","brief":"Keep substantive answers and a natural conversational pace",
                "target_seconds":600,"path":old_pick})
            }
            "plan" => {
                n["settings"] = json!({"name":"First episode assembly","orientation":"horizontal","layout":"side_by_side",
                "second_source":"first-guest.wav","transitions":"cut","moments":[{"source":"first-host.wav","in":0.25,"out":1.5}]})
            }
            _ => {}
        }
    }
    let color = json!({"look":"builtin:warm","strength":0.65,"auto_correct":true});
    let captions = json!({"font":"Inter","size":54,"color":"#FFFFFF","background":true,"background_color":"#121212",
        "position":"bottom","outline":2,"max_chars":36,"lines":2,"track":"Podcast captions","section":{"start":0.25,"end":1.5}});
    source["nodes"].as_array_mut().unwrap().extend([
        node("color.project", "native.result_context", json!({})),
        node("color", "color.apply", color.clone()),
        node("color.review", "review.native", json!({})),
        node("color.apply", "native.apply", json!({})),
        node("captions.project", "native.result_context", json!({})),
        node("captions", "captions.add", captions.clone()),
        node("captions.review", "review.native", json!({})),
        node("captions.apply", "native.apply", json!({})),
    ]);
    source["edges"].as_array_mut().unwrap().extend([
        edge("apply", "result", "color.project", "result"),
        edge("color.project", "project", "color", "project"),
        edge("color", "proposal", "color.review", "proposal"),
        edge("color.review", "reviewed", "color.apply", "reviewed"),
        edge("color.apply", "result", "captions.project", "result"),
        edge("captions.project", "project", "captions", "project"),
        edge("captions", "proposal", "captions.review", "proposal"),
        edge("captions.review", "reviewed", "captions.apply", "reviewed"),
    ]);
    source["outputs"].as_array_mut().unwrap().push(json!({"name":"finished_podcast","node":"captions.apply","port":"result"}));
    // Compare the canonical saved representation: layout coordinates serialize as f64.
    source = serde_json::to_value(assembly_engine::workflow::graph_definition::parse(&source).unwrap()).unwrap();
    save(&mut f.source, source.clone());
    let source_project_bytes = std::fs::read(f.source.path.as_ref().unwrap()).unwrap();
    let source_library_bytes = std::fs::read(library(&f.source)).unwrap();
    let target_project = f.target.project.clone();
    let target_revision = f.target.revision;
    let target_sequence = f.target.state.active_sequence;
    let second_media_bytes = std::fs::read(second.join("second-host.wav")).unwrap();
    let inspected = f.inspect_source();
    let params = f.import_request(&inspected, "series-podcast", "Series podcast");
    let imported = ok(&mut f.target, params);
    assert_eq!(imported["valid"], false, "the imported recipe still needs fresh footage: {imported}");
    let imported_graph = &imported["graph"];
    assert_eq!(imported_graph["nodes"].as_array().unwrap().len(), source["nodes"].as_array().unwrap().len());
    for n in source["nodes"].as_array().unwrap() {
        let copied = imported_graph["nodes"].as_array().unwrap().iter().find(|copy| copy["id"] == n["id"]).unwrap();
        assert_eq!(copied["type"], n["type"]);
        assert_eq!(copied["type_version"], n["type_version"]);
    }
    for field in ["edges", "outputs", "groups", "layout", "review_mode", "reviews"] {
        assert_eq!(imported_graph[field], source[field], "lost workflow {field}");
    }
    let settings = |id: &str| &imported_graph["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap()["settings"];
    assert_eq!(settings("color"), &color);
    let mut reusable_captions = captions;
    reusable_captions.as_object_mut().unwrap().remove("section");
    assert_eq!(settings("captions"), &reusable_captions);
    assert!(settings("pick")["path"].is_null(), "AI decisions must regenerate on the new episode");
    assert_eq!(settings("pick")["format"], "interview");
    assert_eq!(settings("pick")["target_seconds"], 600);
    for (step, setting) in [("footage", "folder"), ("footage", "analysis_dir"), ("plan", "second_source")] {
        assert!(imported["required_bindings"].as_array().unwrap().iter().any(|missing| missing["node"] == step && missing["setting"] == setting), "{imported}");
    }
    // Only our disposable episode-one input files are removed; the source project/library stay intact.
    std::fs::remove_dir_all(&first).unwrap();
    let bindings = json!({"footage":{"folder":second,"analysis_dir":second.join("analysis")},"plan":{"second_source":"second-guest.wav"}});
    let rebound = ok(&mut f.target, json!({"op":"bind_recipe","graph":imported_graph,"bindings":bindings}));
    assert_eq!(rebound["valid"], true, "{rebound}");
    assert_eq!(rebound["errors"], json!([]));
    assert_eq!(rebound["required_bindings"], json!([]));
    let bound = &rebound["graph"];
    let settings = |id: &str| &bound["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap()["settings"];
    assert_eq!(settings("footage")["folder"], json!(second));
    assert_eq!(settings("footage")["analysis_dir"], json!(second.join("analysis")));
    assert_eq!(settings("plan")["second_source"], "second-guest.wav");
    assert_eq!(settings("plan")["layout"], "side_by_side");
    assert_eq!(settings("color"), &color);
    assert_eq!(settings("captions"), &reusable_captions);
    assert!(settings("pick")["path"].is_null());
    for field in ["edges", "outputs", "groups", "layout", "review_mode", "reviews"] {
        assert_eq!(bound[field], source[field], "rebinding changed workflow {field}");
    }
    let serialized = serde_json::to_string(bound).unwrap();
    for old in [first.to_str().unwrap(), "first-host.wav", "first-guest.wav", "first-picked.json", "First episode assembly"] {
        assert!(!serialized.contains(old), "retained old episode input {old}: {serialized}");
    }
    let graph = assembly_engine::workflow::graph_definition::parse(bound).unwrap();
    graph.compile(f.target.path.as_deref().unwrap(), &assembly_engine::workflow::node_registry::catalog()).unwrap();
    assert_eq!(std::fs::read(f.source.path.as_ref().unwrap()).unwrap(), source_project_bytes);
    assert_eq!(std::fs::read(library(&f.source)).unwrap(), source_library_bytes);
    assert_eq!(std::fs::read(second.join("second-host.wav")).unwrap(), second_media_bytes);
    assert_eq!(f.target.project, target_project);
    assert_eq!(f.target.revision, target_revision);
    assert_eq!(f.target.state.active_sequence, target_sequence);
    assert!(f.target.jobs.is_empty());
    assert!(ok(&mut f.target, json!({"op":"inspect"}))["snapshot"].is_null());
}
