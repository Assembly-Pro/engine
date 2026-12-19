//! Direct edits: planner rules (plumbing, id, name), save as workflow stripping, and journal auto-archiving.
use assembly_engine::workflow::{graph_direct, graph_runtime, node_registry};
use assembly_engine::{FsServices, Session};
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
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-direct-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"direct","title":"Direct","durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":[{"word":"Hello","start":0,"end":1,"speaker":0}]})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let mut session = Session::new(Arc::new(FsServices));
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn ok(s: &mut Session, p: Value) -> Value {
    let v = graph_runtime::request(s, &p).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
fn graph(id: &str, nodes: Vec<Value>, edges: Vec<Value>) -> Value {
    json!({"format":"appa.workflow","version":1,"id":id,"name":"Proposed by the assistant","nodes":nodes,"edges":edges,"outputs":[]})
}
fn gain_proposal(s: &Session) -> Value {
    let track = s.active_sequence().unwrap().audio_tracks[0].id.0;
    graph(
        "ai-draft",
        vec![
            node("project", "project.context", json!({})),
            node("tracks", "project.tracks", json!({})),
            node("gain", "audio.gain.plan", json!({"target_track":track,"volume_db":-6})),
        ],
        vec![edge("project", "project", "tracks", "project"), edge("tracks", "tracks", "gain", "tracks")],
    )
}

#[test]
fn plan_inserts_review_and_apply_names_the_run_and_validates() {
    let mut f = fixture();
    let proposal = gain_proposal(&f.session);
    let planned = ok(&mut f.session, json!({"op":"plan_direct","graph":proposal}));
    assert_eq!(planned["valid"], true, "{planned}");
    assert_eq!(planned["inserted"], json!(["gain.review", "gain.apply"]));
    let g = &planned["graph"];
    assert!(g["id"].as_str().unwrap().starts_with(graph_direct::PREFIX));
    assert_eq!(g["name"], "Direct edit: Plan track gain");
    assert!(g["nodes"].as_array().unwrap().iter().any(|n| n["id"] == "gain.apply" && n["type"] == "native.apply"));
    // Already-wired plumbing is left alone; the planned graph is a fixed point.
    let again = graph_direct::plan(g, 1).unwrap();
    assert!(again.1.is_empty());
    assert_eq!(again.0.nodes.len(), 5);
    // Invalid proposals come back as errors for the assistant, not as failures.
    let broken = ok(&mut f.session, json!({"op":"plan_direct","graph":graph("x", vec![node("gain", "audio.gain.plan", json!({"volume_db":99}))], vec![])}));
    assert_eq!(broken["valid"], false);
    assert!(!broken["errors"].as_array().unwrap().is_empty());
    let unparsable = ok(&mut f.session, json!({"op":"plan_direct","graph":{"format":"other"}}));
    assert_eq!((unparsable["valid"].as_bool(), unparsable["graph"].is_null()), (Some(false), true));
    // Export proposals route to the export apply step; cut suggestions to the cuts review.
    let (export, inserted) = graph_direct::plan(&graph("e", vec![node("plan", "export.plan", json!({}))], vec![]), 7).unwrap();
    assert_eq!(inserted, ["plan.review", "plan.apply"]);
    assert_eq!(export.nodes.iter().find(|n| n.id == "plan.apply").unwrap().node_type, "export.apply");
    assert_eq!(export.id, "direct-7");
    let (cuts, _) = graph_direct::plan(&graph("c", vec![node("cuts", "cleanup.suggest", json!({}))], vec![]), 7).unwrap();
    assert!(cuts.nodes.iter().any(|n| n.id == "cuts.review" && n.node_type == "review.cuts"));
    assert!(cuts.nodes.iter().any(|n| n.id == "cuts.apply" && n.node_type == "cuts.apply"));
}

#[test]
fn every_emitted_action_is_an_audited_registered_editor_action() {
    let mut f = fixture();
    let context = f.session.execute("podcast.assistant.context", json!({})).unwrap();
    let audited: Vec<&str> = context["commands"].as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    for ty in node_registry::catalog() {
        for action in node_registry::contract(&ty.id).unwrap().emits {
            assert!(audited.contains(action), "{} emits unaudited {action}", ty.id);
        }
    }
}

#[test]
fn plan_name_stays_within_the_graph_name_limit() {
    let nodes = (0..20).map(|i| node(&format!("g{i}"), "sound.level.plan", json!({}))).collect();
    let (g, _) = graph_direct::plan(&graph("long", nodes, vec![]), 1).unwrap();
    assert!(g.name.len() <= 256 && g.name.starts_with("Direct edit: Plan sound levels, ") && g.name.ends_with("..."), "{}", g.name);
}

#[test]
fn recipe_strips_ai_results_and_episode_words_and_keeps_rules() {
    let mut registry = node_registry::catalog();
    let pick = registry.iter_mut().find(|t| t.id == "moments.pick").unwrap();
    pick.settings_schema["properties"]["exceptions"] = node_registry::exceptions_schema(&["keep", "skip"]);
    pick.settings_schema["properties"]["scope"] =
        json!({"type":"object","properties":{"from":node_registry::moment_ref_schema(),"to":node_registry::moment_ref_schema()}});
    let run = graph(
        "direct-5",
        vec![node(
            "pick",
            "moments.pick",
            json!({"format":"interview","brief":"tight intro","target_seconds":60,"path":"/tmp/plan-abc.json",
                "scope":{"from":{"quote":"so before we start"},"to":{"quote":"the real problem"}},
                "exceptions":[{"action":"keep","at":{"quote":"that is when it hit me"}},{"action":"skip","at":{"quote":"office move"}}]}),
        )],
        vec![],
    );
    let (recipe, removed) = graph_direct::recipe(&run, "intro-polish", "Interview intro polish", &registry).unwrap();
    assert_eq!((recipe.id.as_str(), recipe.name.as_str()), ("intro-polish", "Interview intro polish"));
    assert_eq!(recipe.nodes[0].settings, json!({"format":"interview","brief":"tight intro","target_seconds":60}));
    assert_eq!(
        removed,
        vec![
            json!({"node":"pick","setting":"path","reason":"ai_result"}),
            json!({"node":"pick","setting":"exceptions","reason":"episode_moment","count":2}),
            json!({"node":"pick","setting":"scope","reason":"episode_moment"}),
        ]
    );
    assert!(serde_json::to_string(&recipe).unwrap().find("before we start").is_none());
    let err = graph_direct::recipe(&run, "direct-6", "x", &registry).unwrap_err();
    assert_eq!(err.code, "invalid_id");
    // Track IDs belong to the old episode; gain itself is a reusable preference.
    let mut f = fixture();
    let proposal = gain_proposal(&f.session);
    let clean = ok(&mut f.session, json!({"op":"recipe","graph":proposal,"id":"gain","name":"Gain"}));
    assert_eq!((clean["valid"].as_bool(), clean["removed"].as_array().map(Vec::len)), (Some(false), Some(1)));
    assert_eq!(clean["graph"]["nodes"][2]["settings"], json!({"volume_db":-6}));
    assert_eq!(clean["required_bindings"], json!([{"node":"gain","setting":"target_track","reason":"fresh_input"}]));
    let bound = graph_direct::bind_recipe(&clean["graph"], &json!({"gain":{"target_track":42}}), &node_registry::catalog()).unwrap();
    assert_eq!(bound.nodes[2].settings, json!({"volume_db":-6,"target_track":42}));
}

fn start(s: &mut Session, run_id: &str, g: Value) -> Value {
    let state = ok(s, json!({"op":"inspect"}));
    graph_runtime::request(
        s,
        &json!({"op":"start","run_id":run_id,"graph":g,"binding":state["binding"],"expected_project_revision":state["project_revision"],"expected_previous_run_revision":state["snapshot"]["revision"]}),
    )
    .unwrap()
}
fn context(id: &str) -> Value {
    json!({"format":"appa.workflow","version":1,"id":id,"name":"Context","nodes":[node("context","project.context",json!({}))],"edges":[],"outputs":[]})
}
fn runs(s: &mut Session) -> Vec<String> {
    ok(s, json!({"op":"inspect"}))["runs"].as_array().unwrap().iter().map(|r| r["run_id"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn full_journal_archives_the_oldest_finished_direct_run_only_for_direct_runs() {
    let mut f = fixture();
    // Direct graph stamps are deliberately out of start order: "oldest" follows the stamp.
    for (run, stamp) in [("d-a", 30), ("d-b", 10), ("d-c", 20)] {
        assert_eq!(start(&mut f.session, run, context(&format!("direct-{stamp}")))["ok"], true);
    }
    for n in 0..29 {
        assert_eq!(start(&mut f.session, &format!("saved-{n}"), context("saved"))["ok"], true);
    }
    assert_eq!(runs(&mut f.session).len(), 32);
    // A saved-workflow run never makes room.
    assert_eq!(start(&mut f.session, "saved-more", context("saved"))["error"]["code"], "limit");
    let started = start(&mut f.session, "d-new", context("direct-40"));
    assert_eq!(started["ok"], true, "{started}");
    let after = runs(&mut f.session);
    assert_eq!(after.len(), 32);
    assert!(!after.contains(&"d-b".to_owned()) && after.contains(&"d-a".to_owned()) && after.contains(&"d-c".to_owned()));
    let archive = f.root.join("episode.assembly.fcgraph-runs/archive");
    assert_eq!(std::fs::read_dir(&archive).unwrap().count(), 1, "archived run is kept on disk");
    // Next direct run archives the next oldest (stamp 20), never the active one.
    assert_eq!(start(&mut f.session, "d-newer", context("direct-50"))["ok"], true);
    let after = runs(&mut f.session);
    assert!(!after.contains(&"d-c".to_owned()) && after.contains(&"d-new".to_owned()));
}

/// Analysis on demand: a step whose `needs` the footage log's analysis lacks gets a scoped `footage.analyze` before it;
/// covered needs (a full analysis, or coverage runs over the step's ranges) insert nothing.
#[test]
fn plan_inserts_scoped_analysis_only_when_needs_are_missing() {
    use sha2::{Digest, Sha256};
    let root = std::env::temp_dir().join(format!("appa-direct-analyze-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (footage, analysis) = (root.join("Footage"), root.join("analysis"));
    std::fs::create_dir_all(&footage).unwrap();
    std::fs::create_dir_all(&analysis).unwrap();
    std::fs::write(footage.join("Cam A.mov"), "cam").unwrap();
    let ranges = json!([{"clip":"Cam A.mov","start":10.0,"end":20.0}]);
    let proposal = graph(
        "p",
        vec![node("log", "footage.log", json!({"folder":footage,"analysis_dir":analysis})), node("cleanup", "cleanup.suggest", json!({"ranges":ranges}))],
        vec![edge("log", "footage_log", "cleanup", "footage_log")],
    );
    assert_eq!(node_registry::contract("cleanup.suggest").unwrap().needs, ["pauses", "fillers"]);
    let (g, inserted) = graph_direct::plan(&proposal, 1).unwrap();
    assert_eq!(inserted[0], "cleanup.analyze");
    let analyze = g.nodes.iter().find(|n| n.id == "cleanup.analyze").unwrap();
    assert_eq!((analyze.node_type.as_str(), &analyze.settings), ("footage.analyze", &json!({"plugins":["transcribe","pauses","fillers"],"ranges":ranges})));
    let wired = |from: &str, to: &str| g.edges.iter().any(|e| e.from.node == from && e.to.node == to && e.to.port == "footage_log");
    assert!(wired("log", "cleanup.analyze") && wired("cleanup.analyze", "cleanup") && !wired("log", "cleanup"));
    assert!(graph_direct::plan(&json!(g), 2).unwrap().1.iter().all(|id| id != "cleanup.analyze"), "a planned graph is a fixed point");
    let picture = graph(
        "picture",
        vec![node("log", "footage.log", json!({"folder":footage,"analysis_dir":analysis})), node("frame", "shot.frame", json!({"ranges":ranges}))],
        vec![edge("log", "footage_log", "frame", "footage_log")],
    );
    let (picture, _) = graph_direct::plan(&picture, 2).unwrap();
    assert_eq!(
        picture.nodes.iter().find(|n| n.id == "frame.analyze").unwrap().settings["plugins"],
        json!(["faces"]),
        "Face detection does not request unrelated speech or description work"
    );
    // Coverage runs from the file's current bytes over the step's range: only the uncovered kind and its explicit prerequisite are asked for.
    let fp = format!("{:x}", Sha256::digest(b"3\ncamcam"));
    std::fs::create_dir_all(analysis.join("coverage/pauses")).unwrap();
    let runs = json!([{"start":0.0,"end":15.0,"fingerprint":fp,"version":"1"},{"start":15.0,"end":30.0,"fingerprint":fp,"version":"1"}]);
    std::fs::write(analysis.join("coverage/pauses/Cam A.json"), runs.to_string()).unwrap();
    let (g, _) = graph_direct::plan(&proposal, 3).unwrap();
    assert_eq!(
        g.nodes.iter().find(|n| n.id == "cleanup.analyze").unwrap().settings["plugins"],
        json!(["transcribe", "pauses", "fillers"]),
        "Coverage records alone do not replace the saved analysis artifact"
    );
    std::fs::create_dir_all(analysis.join("tags/pauses")).unwrap();
    std::fs::write(analysis.join("tags/pauses/Cam A.jsonl"), "").unwrap();
    let (g, _) = graph_direct::plan(&proposal, 4).unwrap();
    assert_eq!(g.nodes.iter().find(|n| n.id == "cleanup.analyze").unwrap().settings["plugins"], json!(["transcribe", "fillers"]));
    // An empty/legacy manifest cannot establish full-stage provenance; fillers still needs analysis.
    std::fs::write(analysis.join("manifest.json"), "{}").unwrap();
    let (g, _) = graph_direct::plan(&proposal, 5).unwrap();
    assert_eq!(g.nodes.iter().find(|n| n.id == "cleanup.analyze").unwrap().settings["plugins"], json!(["transcribe", "fillers"]));
    // A finished full analysis names the current input fingerprints and retains both actual tag artifacts.
    let manifest = json!({"plugins":{"pauses":{"version":"1","files":{"Cam A.mov":fp}},"fillers":{"version":"1","files":{"Cam A.mov":fp}}}});
    std::fs::write(analysis.join("manifest.json"), manifest.to_string()).unwrap();
    let (g, _) = graph_direct::plan(&proposal, 6).unwrap();
    assert_eq!(
        g.nodes.iter().find(|n| n.id == "cleanup.analyze").unwrap().settings["plugins"],
        json!(["transcribe", "fillers"]),
        "A full-stage manifest still requires its saved artifact"
    );
    std::fs::create_dir_all(analysis.join("tags/fillers")).unwrap();
    std::fs::write(analysis.join("tags/fillers/Cam A.jsonl"), "").unwrap();
    let (g, inserted) = graph_direct::plan(&proposal, 7).unwrap();
    assert_eq!(inserted, ["cleanup.review", "cleanup.apply"]);
    assert!(g.nodes.iter().all(|n| n.node_type != "footage.analyze"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn recipe_removes_source_bindings_and_editorial_results_but_preserves_nested_style() {
    let registry = node_registry::catalog();
    let old = graph(
        "old-episode",
        vec![
            node("log", "footage.log", json!({"folder":"/episodes/first/media","analysis_dir":"/episodes/first/analysis"})),
            node(
                "build",
                "multicam.build",
                json!({"cameras":"first-host.mov, first-guest.mov","mics":"first.wav","angle_names":"Old Host,Old Guest","audio":"mics","name":"Interview cameras"}),
            ),
            node(
                "frame",
                "shot.frame",
                json!({"two_up":{"mode":"composed","angle":"first-wide.mov","left":"first-host.mov","right":"first-guest.mov","match_face_size":true},"reserve":{"bottom_px":180},"clips":["first-host.mov"],"ranges":[{"clip":"first-host.mov","start":10,"end":20}],"framing":"tight","punch_ins":"on","punch_in_scale":1.2}),
            ),
            node(
                "switch",
                "multicam.switch",
                json!({"style":"calm","min_shot_s":5,"two_up_angle":"first-wide.mov","open_on":"Old Host","speakers":"first.wav=Old Host","exceptions":"[{\"start\":10,\"end\":20,\"angle\":\"Old Guest\"}]"}),
            ),
            node("clean", "cleanup.suggest", json!({"keep_ranges":"[[10,20]]","min_pause_seconds":1.2,"keep_pause_seconds":0.25,"keep_laughter":true})),
            node(
                "edit",
                "judgment.edit",
                json!({"instruction":"Tighten the introduction","scope":"between","scope_from":"old episode words","scope_to":"more old words","path":"/episodes/first/edit.json","decided_for":"first-transcript","target_seconds":60}),
            ),
            node(
                "assemble",
                "assemble.sequence",
                json!({"name":"Episode One","orientation":"vertical","layout":"stacked","second_source":"first-guest.mov","moments":[{"source":"first-host.mov","in":10,"out":20}],"speed":[{"moment":1,"rate":1.5}],"transitions":"cut","target_seconds":60}),
            ),
            node("color", "color.apply", json!({"look":"builtin:warm","style_kit":"/shared/series-style.json","strength":0.8,"match_to":"Old Host"})),
            node("export", "export.plan", json!({"format":"h264","range":"custom","start_seconds":10,"end_seconds":20,"width":1080,"height":1920})),
        ],
        vec![],
    );
    let (clean, removed) = graph_direct::recipe(&old, "interview", "Interview", &registry).unwrap();
    let settings = |id: &str| &clean.nodes.iter().find(|n| n.id == id).unwrap().settings;
    assert_eq!(settings("log"), &json!({}));
    assert_eq!(settings("build"), &json!({"audio":"mics","name":"Interview cameras"}));
    assert_eq!(
        settings("frame"),
        &json!({"two_up":{"mode":"composed","match_face_size":true},"reserve":{"bottom_px":180},"framing":"tight","punch_ins":"on","punch_in_scale":1.2})
    );
    assert_eq!(settings("switch"), &json!({"style":"calm","min_shot_s":5}));
    assert_eq!(settings("clean"), &json!({"min_pause_seconds":1.2,"keep_pause_seconds":0.25,"keep_laughter":true}));
    assert_eq!(settings("edit"), &json!({"instruction":"Tighten the introduction","target_seconds":60}));
    assert_eq!(settings("assemble"), &json!({"orientation":"vertical","layout":"stacked","transitions":"cut","target_seconds":60}));
    assert_eq!(settings("color"), &json!({"look":"builtin:warm","style_kit":"/shared/series-style.json","strength":0.8}));
    assert_eq!(settings("export"), &json!({"format":"h264","width":1080,"height":1920}));
    assert!(removed.iter().any(|v| v["node"] == "frame" && v["setting"] == "two_up.left"));
    let encoded = serde_json::to_string(&clean).unwrap();
    for stale in ["/episodes/first", "first-host", "Old Host", "Episode One", "old episode words", "first-transcript"] {
        assert!(!encoded.contains(stale), "Retained {stale}: {encoded}");
    }
    let (again, removals) = graph_direct::recipe(&json!(clean), "interview", "Interview", &registry).unwrap();
    assert_eq!(again, clean, "Sanitization is idempotent");
    assert!(removals.is_empty());
}

#[test]
fn bind_recipe_merges_fresh_cameras_into_retained_style_and_demands_required_inputs() {
    let registry = node_registry::catalog();
    let old = graph(
        "series",
        vec![
            node("project", "project.context", json!({})),
            node("log", "footage.log", json!({"folder":"/first","analysis_dir":"/first-analysis"})),
            node(
                "frame",
                "shot.frame",
                json!({"framing":"tight","headroom":0.1,"two_up":{"mode":"composed","left":"first-host","right":"first-guest","match_face_size":true}}),
            ),
        ],
        vec![edge("project", "project", "frame", "project"), edge("log", "footage_log", "frame", "footage_log")],
    );
    let missing = graph_direct::bind_recipe(&old, &json!({}), &registry).unwrap_err();
    assert_eq!(missing.code, "missing_binding");
    let (clean, _) = graph_direct::recipe(&old, "series", "Series", &registry).unwrap();
    let required = graph_direct::required_bindings(&clean, &registry).unwrap();
    for side in ["two_up.left", "two_up.right"] {
        assert!(required.iter().any(|v| v["node"] == "frame" && v["setting"] == side));
    }
    for mapping in [json!({}), json!({"left":"second-host"}), json!({"left":"second-host","right":""})] {
        let inputs = json!({"log":{"folder":"/second","analysis_dir":"/second-analysis"},"frame":{"two_up":mapping}});
        assert_eq!(graph_direct::bind_recipe(&old, &inputs, &registry).unwrap_err().code, "missing_binding");
    }
    let rebound = graph_direct::bind_recipe(
        &old,
        &json!({"log":{"folder":"/second","analysis_dir":"/second-analysis"},"frame":{"two_up":{"left":"second-host","right":"second-guest"}}}),
        &registry,
    )
    .unwrap();
    assert!(rebound.compile("second-project", &registry).is_ok());
    assert_eq!(
        rebound.nodes[2].settings,
        json!({"framing":"tight","headroom":0.1,"two_up":{"mode":"composed","left":"second-host","right":"second-guest","match_face_size":true}})
    );
    assert!(!serde_json::to_string(&rebound).unwrap().contains("first"));
    for (bindings, code) in [
        (json!([]), "invalid_binding"),
        (json!({"no-such-step":{}}), "unknown_node"),
        (json!({"log":42}), "invalid_binding"),
        (json!({"log":{"folder":17,"analysis_dir":"/second"},"frame":{"two_up":{"left":"second-host","right":"second-guest"}}}), "invalid_settings"),
        (
            json!({"log":{"folder":"/second","analysis_dir":"/second-analysis","unknown":true},"frame":{"two_up":{"left":"second-host","right":"second-guest"}}}),
            "invalid_settings",
        ),
        (json!({"frame":{"two_up":{"decided_for":"old-transcript"}}}), "episode_result"),
    ] {
        assert_eq!(graph_direct::bind_recipe(&old, &bindings, &registry).unwrap_err().code, code, "{bindings}");
    }
    let decision =
        graph("decision", vec![node("pick", "moments.pick", json!({"format":"interview","target_seconds":60,"path":"/first-decisions.json"}))], vec![]);
    assert_eq!(graph_direct::bind_recipe(&decision, &json!({"pick":{"path":"/old-decisions-again.json"}}), &registry).unwrap_err().code, "episode_result");
    let mut deep = json!(true);
    for _ in 0..40 {
        deep = json!({"nested":deep});
    }
    assert_eq!(graph_direct::bind_recipe(&old, &json!({"frame":{"two_up":deep}}), &registry).unwrap_err().code, "limit");
}

#[test]
fn reusable_saves_require_explicit_project_scope() {
    assert!(graph_direct::validate_scope(&json!({"scope":"project"})).is_ok());
    assert_eq!(graph_direct::validate_scope(&json!({})).unwrap_err().code, "missing_scope");
    for scope in ["global", "show", "series", "workflow", "folder", ""] {
        assert_eq!(graph_direct::validate_scope(&json!({"scope":scope})).unwrap_err().code, "unsupported_scope");
    }
}

#[test]
fn fresh_episode_rebinding_runs_after_the_first_episodes_inputs_are_removed() {
    let mut first = fixture();
    let mut second = fixture();
    let first_media = first.root.join("first-camera.wav");
    let second_media = second.root.join("second-camera.wav");
    std::fs::rename(first.root.join("voice.wav"), &first_media).unwrap();
    std::fs::write(&second_media, assembly_media::wav::write_wav16(&vec![0.25; 4 * 8000], 1, 8000)).unwrap();
    let analysis = |root: &std::path::Path, camera: &str| {
        let dir = root.join("analysis");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("footage-log.md"), format!("# {camera}\n")).unwrap();
        std::fs::write(dir.join("footage-log-full.md"), format!("A fresh description of {camera}\n")).unwrap();
        std::fs::write(dir.join("sync-map.csv"), format!("mic,camera\nvoice,{camera}\n")).unwrap();
        dir
    };
    let first_analysis = analysis(&first.root, "first-camera.wav");
    let second_analysis = analysis(&second.root, "second-camera.wav");
    let mut original = graph(
        "episode-template",
        vec![node("media", "media.file", json!({"path":first_media})), node("log", "footage.log", json!({"folder":first.root,"analysis_dir":first_analysis}))],
        vec![],
    );
    original["outputs"] =
        json!([{"name":"media","node":"media","port":"media"},{"name":"log","node":"log","port":"footage_log"},{"name":"sync","node":"log","port":"sync_map"}]);
    let run_to_completion = |s: &mut Session, id: &str, g: Value| {
        let mut reply = start(s, id, g);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while reply["snapshot"]["status"] == "preparing" {
            assert!(std::time::Instant::now() < deadline, "{reply}");
            std::thread::sleep(std::time::Duration::from_millis(2));
            let snap = &reply["snapshot"];
            let project_revision = s.revision;
            reply = ok(s, json!({"op":"poll","run_id":id,"expected_run_revision":snap["revision"],"expected_project_revision":project_revision}));
        }
        assert_eq!(reply["snapshot"]["status"], "succeeded", "{reply}");
        reply["snapshot"].clone()
    };
    let first_done = run_to_completion(&mut first.session, "first-episode", original.clone());
    let recipe = graph_direct::execute(&first.session, &json!({"graph":original,"id":"series-inputs","name":"Series inputs"}), "recipe");
    assert_eq!(recipe["valid"], false, "An unbound reusable draft must not pretend it can run");
    assert_eq!(recipe["required_bindings"].as_array().unwrap().len(), 3);
    let reply = graph_direct::execute(
        &second.session,
        &json!({"graph":recipe["graph"],"bindings":{"media":{"path":second_media},"log":{"folder":second.root,"analysis_dir":second_analysis}}}),
        "bind_recipe",
    );
    assert_eq!(reply["valid"], true, "{reply}");
    assert!(reply["required_bindings"].as_array().unwrap().is_empty());
    std::fs::remove_file(&first_media).unwrap();
    std::fs::remove_dir_all(&first_analysis).unwrap();
    let second_done = run_to_completion(&mut second.session, "second-episode", reply["graph"].clone());
    let old = &first_done["outputs"];
    let new = &second_done["outputs"];
    assert_eq!(new["media"]["payload"]["path"], json!(std::fs::canonicalize(&second_media).unwrap()));
    assert_ne!(new["media"]["payload"]["sha256"], old["media"]["payload"]["sha256"]);
    assert_eq!(
        std::fs::canonicalize(new["sync"]["payload"]["file"]["path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(second_analysis.join("sync-map.csv")).unwrap()
    );
    assert_ne!(new["sync"]["payload"]["file"]["sha256"], old["sync"]["payload"]["file"]["sha256"]);
    assert!(!serde_json::to_string(&second_done).unwrap().contains("first-camera"));
}

#[test]
fn recipe_keeps_placement_treatments_and_rebinds_only_the_new_sources_and_moments() {
    let registry = node_registry::catalog();
    let original = graph(
        "placements",
        vec![
            node("project", "project.context", json!({})),
            node(
                "picture",
                "media.place",
                json!({"items":[{"item":101,"name":"old-portrait","when":{"quote":"old guest introduction"},"duration":4,"fit":"framed","motion":"portrait","opacity":85}]}),
            ),
            node(
                "music",
                "audio.place",
                json!({"items":[{"item":102,"when":{"quote":"old opening words"},"until":{"quote":"old closing words"},"volume_db":-20,"fade_in":0.8,"fade_out":1.5,"role":"music"}],"duck_under_speech":true,"duck_amount_db":12}),
            ),
        ],
        vec![edge("project", "project", "picture", "project"), edge("project", "project", "music", "project")],
    );
    let (clean, removed) = graph_direct::recipe(&original, "placements", "Placement treatments", &registry).unwrap();
    assert_eq!(clean.nodes[1].settings, json!({"items":[{"duration":4,"fit":"framed","motion":"portrait","opacity":85}]}));
    assert_eq!(
        clean.nodes[2].settings,
        json!({"items":[{"volume_db":-20,"fade_in":0.8,"fade_out":1.5,"role":"music"}],"duck_under_speech":true,"duck_amount_db":12})
    );
    assert!(removed.iter().any(|r| r["node"] == "picture" && r["setting"] == "items.0.when"));
    assert_eq!(
        graph_direct::required_bindings(&clean, &registry).unwrap(),
        vec![
            json!({"node":"picture","setting":"items.0.item","reason":"fresh_input"}),
            json!({"node":"picture","setting":"items.0.when_seconds","reason":"fresh_input"}),
            json!({"node":"music","setting":"items.0.item","reason":"fresh_input"}),
            json!({"node":"music","setting":"items.0.when_seconds","reason":"fresh_input"}),
        ]
    );
    let rebound = graph_direct::bind_recipe(
        &json!(clean),
        &json!({"picture":{"items":[{"item":201,"when_seconds":12}]},"music":{"items":[{"item":202,"when_seconds":0,"until_seconds":30}]}}),
        &registry,
    )
    .unwrap();
    assert!(rebound.compile("second-episode", &registry).is_ok());
    assert_eq!(rebound.nodes[1].settings, json!({"items":[{"item":201,"when_seconds":12,"duration":4,"fit":"framed","motion":"portrait","opacity":85}]}));
    assert_eq!(
        rebound.nodes[2].settings,
        json!({"items":[{"item":202,"when_seconds":0,"until_seconds":30,"volume_db":-20,"fade_in":0.8,"fade_out":1.5,"role":"music"}],"duck_under_speech":true,"duck_amount_db":12})
    );
    assert!(!serde_json::to_string(&rebound).unwrap().contains("old"));
    // Explicitly replacing one row by two keeps the first treatment and accepts the new second row.
    let expanded = graph_direct::bind_recipe(
        &json!(clean),
        &json!({"picture":{"items":[{"item":201,"when_seconds":12},{"item":203,"when_seconds":20}]},"music":{"items":[{"item":202,"when_seconds":0}]}}),
        &registry,
    )
    .unwrap();
    assert_eq!(expanded.nodes[1].settings["items"][0]["fit"], "framed");
    assert_eq!(expanded.nodes[1].settings["items"][1], json!({"item":203,"when_seconds":20}));
}

#[test]
fn recipe_removes_old_map_facts_and_requires_fresh_adapter_selections() {
    let registry = node_registry::catalog();
    let original = graph(
        "facts",
        vec![
            node(
                "map",
                "graphic.create",
                json!({"brief":"Explain the current episode's route","mode":"reusable_design","places":[{"name":"Episode One Island","lat":12.5,"lon":32.0}],"layout":"full_screen","figure_color":"#AA2200","blur_behind":30}),
            ),
            node("cutout", "subject.cutout", json!({"clips":[123],"background":"replace","background_item":456,"edge_softness":3})),
            node("stabilize", "clip.stabilize", json!({"clips":[123],"smoothness":25})),
            node(
                "assemble",
                "assemble.sequence",
                json!({"layout":"stacked","second_source":"old-guest.mov","moments":[{"source":"old-host.mov","in":10,"out":20}]}),
            ),
        ],
        vec![],
    );
    let (clean, removed) = graph_direct::recipe(&original, "facts", "Fresh episode choices", &registry).unwrap();
    assert_eq!(
        clean.nodes[0].settings,
        json!({"brief":"Explain the current episode's route","mode":"reusable_design","layout":"full_screen","figure_color":"#AA2200","blur_behind":30})
    );
    assert!(removed.iter().any(|r| r["node"] == "map" && r["setting"] == "places" && r["reason"] == "episode_content"));
    let required = graph_direct::required_bindings(&clean, &registry).unwrap();
    for (node, setting) in [("cutout", "clips"), ("cutout", "background_item"), ("stabilize", "clips"), ("assemble", "moments"), ("assemble", "second_source")]
    {
        assert!(required.iter().any(|v| v["node"] == node && v["setting"] == setting), "{required:?}");
    }
    assert!(!serde_json::to_string(&clean).unwrap().contains("Episode One Island"));
}
