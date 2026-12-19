//! Plan requests with a stubbed AI (no live AI) and review modes in the runner.
use assembly_engine::workflow::{graph_direct, graph_runtime, plan_request, review_mode};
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
fn fixture(name: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-plan-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet =
        json!({"version":2,"episode":{"id":name,"title":"Plan","durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":[{"word":"Hello","start":0,"end":1,"speaker":0}]})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let mut session = Session::new(Arc::new(FsServices));
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
/// Two independent track-gain tools reading the same tracks (plain tools: no AI point).
fn gains(s: &Session, count: usize) -> Value {
    let track = s.active_sequence().unwrap().audio_tracks[0].id.0;
    let mut nodes = vec![node("project", "project.context", json!({})), node("tracks", "project.tracks", json!({}))];
    let mut edges = vec![edge("project", "project", "tracks", "project")];
    for i in 1..=count {
        nodes.push(node(&format!("gain{i}"), "audio.gain.plan", json!({"target_track":track,"volume_db":-(i as i64) * 3})));
        edges.push(edge("tracks", "tracks", &format!("gain{i}"), "tracks"));
    }
    json!({"format":"appa.workflow","version":1,"id":"plan","name":"Proposed","nodes":nodes,"edges":edges,"outputs":[]})
}
fn reply(graph: &Value) -> String {
    format!("I will lower the voice track.\nBEGIN_STEP_LIST\n{graph}\nEND_STEP_LIST\n")
}
fn ask(request: &str) -> Value {
    json!({"request":request})
}
/// Start a planned graph directly (the editor's own settings, e.g. `auto`, which the planner refuses from the AI).
fn start(s: &mut Session, mut graph: Value, mode: &str, reviews: Value) -> Value {
    graph["reviews"] = reviews;
    let (planned, _) = graph_direct::plan(&graph, 1).unwrap();
    let inspect = graph_runtime::request(s, &json!({"op":"inspect"})).unwrap();
    let started = graph_runtime::request(
        s,
        &json!({"op":"start","graph":planned,"run_id":"r1","binding":inspect["binding"],"expected_project_revision":s.revision,"review_mode":mode}),
    )
    .unwrap();
    assert_eq!(started["ok"], true, "{started}");
    started["snapshot"].clone()
}

#[test]
fn valid_plan_waits_for_a_separate_explicit_run() {
    let mut f = fixture("valid");
    let graph = gains(&f.session, 1);
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let jobs = f.session.jobs.len();
    let mut prompts = vec![];
    let out = plan_request::request_plan(&mut f.session, &ask("make the voice quieter"), |prompt| {
        prompts.push(prompt.to_owned());
        Ok(reply(&graph))
    })
    .unwrap();
    assert_eq!((out["valid"].as_bool(), out["started"].as_bool(), out["attempt"].as_u64()), (Some(true), Some(false), Some(1)), "{out}");
    assert_eq!(out["proposed"], true);
    assert_eq!(prompts.len(), 1);
    assert!(out["snapshot"].is_null());
    assert!(out["graph"]["id"].as_str().unwrap().starts_with(graph_direct::PREFIX));
    assert_eq!(out["graph"]["name"], "Direct edit: Plan track gain");
    assert_eq!(out["review_mode"], "normal");
    assert_eq!(out["graph"]["review_mode"], "normal");
    assert!(out["structure_review"].is_null(), "cheap edits do not need a structural checkpoint");
    assert_eq!(out["inserted"], json!(["gain1.review", "gain1.apply"]));
    assert!(out["steps"].as_array().unwrap().iter().any(|s| s["id"] == "gain1" && s["name"] == "Plan track gain"));
    let gain = out["steps"].as_array().unwrap().iter().find(|s| s["id"] == "gain1").unwrap();
    assert_eq!(gain["settings"], graph["nodes"][2]["settings"]);
    assert_eq!(gain["skills"], json!([]));
    assert_eq!((f.session.project.clone(), f.session.revision, f.session.jobs.len()), (before, revision, jobs));
    let inspect = graph_runtime::request(&mut f.session, &json!({"op":"inspect"})).unwrap();
    assert!(inspect["snapshot"].is_null(), "planning must not persist a run: {inspect}");
    let started = graph_runtime::request(
        &mut f.session,
        &json!({"op":"start","graph":out["graph"],"run_id":"explicit-run","binding":inspect["binding"],
            "expected_project_revision":revision,"expected_previous_run_revision":inspect["snapshot"]["revision"]}),
    )
    .unwrap();
    assert_eq!(started["ok"], true, "{started}");
    let snap = &started["snapshot"];
    // Normal mode: a plain tool's review is collected for the end, and the end review is ready (nothing else moves).
    assert_eq!(snap["review"], json!({"mode":"normal","now":[],"end":["gain1.review"],"end_ready":true}));
    // Planning a later proposal must leave the waiting run intact.
    let proposed = plan_request::request_plan(&mut f.session, &ask("louder"), |_| Ok(reply(&graph))).unwrap();
    assert_eq!((proposed["valid"].as_bool(), proposed["started"].as_bool()), (Some(true), Some(false)));
    assert!(proposed["start_error"].is_null());
    let after = graph_runtime::request(&mut f.session, &json!({"op":"inspect"})).unwrap();
    assert_eq!(&after["snapshot"], snap);
}

#[test]
fn legacy_start_flags_cannot_start_production_or_override_editor_review_settings() {
    let mut f = fixture("legacy-start");
    let mut graph = gains(&f.session, 1);
    graph["review_mode"] = json!("overnight");
    graph["reviews"] = json!({"gain1":"now"});
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let jobs = f.session.jobs.len();
    for flag in [Value::Null, json!(false), json!(true), json!("true"), json!({"op":"start"})] {
        let out = plan_request::submit(&mut f.session, &json!({"reply":reply(&graph),"start":flag,"review_mode":"careful"}));
        assert_eq!((out["valid"].as_bool(), out["started"].as_bool()), (Some(true), Some(false)), "{out}");
        assert_eq!(out["review_mode"], "careful");
        assert_eq!(out["graph"]["review_mode"], "careful");
        assert_eq!(out["graph"]["reviews"]["gain1"], "now");
        assert!(out["snapshot"].is_null() && out["start_error"].is_null());
    }
    assert_eq!((f.session.project.clone(), f.session.revision, f.session.jobs.len()), (before, revision, jobs));
    let inspect = graph_runtime::request(&mut f.session, &json!({"op":"inspect"})).unwrap();
    assert!(inspect["snapshot"].is_null(), "{inspect}");
}

#[test]
fn hostile_plan_inputs_return_errors_without_starting_work() {
    let mut f = fixture("hostile");
    let graph = gains(&f.session, 1);
    let before = f.session.project.clone();
    let revision = f.session.revision;
    for params in [Value::Null, json!([]), json!(false), json!(3), json!("plan")] {
        assert!(plan_request::prompt(&mut f.session, &params).is_err());
        assert!(plan_request::request_plan(&mut f.session, &params, |_| panic!("invalid input must not call AI")).is_err());
        let out = plan_request::submit(&mut f.session, &params);
        assert_eq!((out["valid"].as_bool(), out["started"].as_bool()), (Some(false), Some(false)), "{out}");
    }
    for bad_reply in [
        "é BEGIN_STEP_LIST {",
        "BEGIN_STEP_LIST [] END_STEP_LIST",
        "BEGIN_STEP_LIST {broken} END_STEP_LIST",
        "BEGIN_STEP_LIST {} END_STEP_LIST BEGIN_STEP_LIST {} END_STEP_LIST",
        "BEGIN_STEP_LIST {\"nodes\":42} END_STEP_LIST",
    ] {
        let out = plan_request::submit(&mut f.session, &json!({"reply":bad_reply,"start":true,"attempt":u64::MAX}));
        assert_eq!((out["valid"].as_bool(), out["started"].as_bool()), (Some(false), Some(false)), "{out}");
    }
    for mode in [json!("sometimes"), json!(true), json!(-1), json!([]), json!({})] {
        assert!(plan_request::prompt(&mut f.session, &json!({"request":"quieter","review_mode":mode})).is_err());
        let out = plan_request::submit(&mut f.session, &json!({"reply":reply(&graph),"start":true,"review_mode":mode}));
        assert_eq!(out["errors"][0]["code"], "invalid_review_mode", "{out}");
        assert_eq!(out["started"], false);
    }
    assert_eq!((f.session.project.clone(), f.session.revision), (before, revision));
    assert!(f.session.jobs.is_empty());
    let inspect = graph_runtime::request(&mut f.session, &json!({"op":"inspect"})).unwrap();
    assert!(inspect["snapshot"].is_null(), "{inspect}");
}

#[test]
fn mixed_structural_and_costly_finishing_proposal_exposes_its_checkpoint() {
    let mut f = fixture("checkpoint");
    let graph = json!({"format":"appa.workflow","version":1,"id":"finish","name":"Finish","nodes":[
        node("project","project.context",json!({})),
        node("structure","judgment.edit",json!({"instruction":"Tighten repeated thoughts"})),
        node("finish","clip.stabilize",json!({"clips":[1]}))],
        "edges":[edge("project","project","structure","project"),edge("project","project","finish","project")],"outputs":[]});
    let out = plan_request::submit(&mut f.session, &json!({"request":"edit the interview","reply":reply(&graph)}));
    assert_eq!(out["valid"], true, "{out}");
    assert_eq!(out["structure_review"], json!({"after_nodes":["structure.apply"]}));
    assert_eq!(out["started"], false);
    // The recommendation is run state, never a change to the public workflow file.
    assert!(out["graph"]["structure_review"].is_null());
    let short = plan_request::submit(&mut f.session, &json!({"request":"a short","format":"shorts","reply":reply(&graph)}));
    assert_eq!(short["valid"], true, "{short}");
    assert_eq!(short["structure_review"], out["structure_review"], "the work determines the checkpoint, not the format label");
    let inspect = graph_runtime::request(&mut f.session, &json!({"op":"inspect"})).unwrap();
    assert!(inspect["snapshot"].is_null(), "{inspect}");
}

#[test]
fn finishing_cannot_be_hidden_before_the_proposed_structural_checkpoint() {
    let mut f = fixture("bad-checkpoint");
    let graph = json!({"format":"appa.workflow","version":1,"id":"backwards","name":"Backwards","nodes":[
        node("project","project.context",json!({})), node("finish","clip.stabilize",json!({"clips":[1]})),
        node("finish.review","review.native",json!({})), node("finish.apply","native.apply",json!({})),
        node("structure","assemble.sequence",json!({"moments":[{"source":"voice","in":0,"out":1}]}))],
        "edges":[edge("project","project","finish","project"),edge("project","project","structure","project"),
            edge("finish","proposal","finish.review","proposal"),edge("finish.review","reviewed","finish.apply","reviewed"),
            edge("finish.apply","result","structure","media")],"outputs":[]});
    // Port types and settings are valid; the unsafe stage order is what must fail.
    assert_eq!(graph_direct::execute(&f.session, &json!({"graph":graph}), "plan_direct")["valid"], true);
    let out = plan_request::submit(&mut f.session, &json!({"request":"edit this episode","reply":reply(&graph),"start":true}));
    assert_eq!((out["valid"].as_bool(), out["started"].as_bool(), out["retry"].as_bool()), (Some(false), Some(false), Some(true)), "{out}");
    assert_eq!(out["errors"][0]["field"], "structure_review");
    assert_eq!(out["errors"][0]["code"], "invalid_checkpoint");
    let inspect = graph_runtime::request(&mut f.session, &json!({"op":"inspect"})).unwrap();
    assert!(inspect["snapshot"].is_null(), "{inspect}");
}

#[test]
fn invalid_plans_go_back_to_the_ai_with_their_errors() {
    let mut f = fixture("retry");
    let good = gains(&f.session, 1);
    let mut bad = good.clone();
    bad["nodes"][2]["settings"]["volume_db"] = json!(99);
    let mut prompts = vec![];
    let out = plan_request::request_plan(&mut f.session, &ask("quieter voice"), |prompt| {
        prompts.push(prompt.to_owned());
        Ok(if prompts.len() == 1 {
            "No block here.".to_owned()
        } else if prompts.len() == 2 {
            reply(&bad)
        } else {
            reply(&good)
        })
    })
    .unwrap();
    assert_eq!((out["valid"].as_bool(), out["started"].as_bool(), out["attempt"].as_u64()), (Some(true), Some(false), Some(3)), "{out}");
    assert!(!prompts[0].contains("WAS REJECTED"));
    assert!(prompts[1].contains("YOUR PREVIOUS STEP LIST WAS REJECTED") && prompts[1].contains("missing_block"));
    assert!(prompts[2].contains("invalid_settings") && prompts[2].contains("\"volume_db\":99"));
    // Out of attempts: the last errors come back and nothing starts.
    let mut g = fixture("exhausted");
    let mut calls = 0;
    let out = plan_request::request_plan(&mut g.session, &ask("quieter"), |_| {
        calls += 1;
        Ok("still no block".to_owned())
    })
    .unwrap();
    assert_eq!(calls, plan_request::MAX_ATTEMPTS);
    assert_eq!((out["valid"].as_bool(), out["started"].as_bool(), out["retry"].as_bool()), (Some(false), Some(false), Some(false)));
    // The AI may not grant itself auto review.
    let mut auto = good.clone();
    auto["reviews"] = json!({"gain1":"auto"});
    let refused = plan_request::submit(&mut g.session, &json!({"reply":reply(&auto),"attempt":1}));
    assert_eq!(refused["errors"][0]["code"], "auto_review");
    // Nor place draft designs: only the workflow author may set allow_draft.
    let mut draft = good.clone();
    draft["nodes"].as_array_mut().unwrap().push(
        json!({"id":"lt","type":"graphic.place","type_version":"1","settings":{"design":"lower-third","allow_draft":true,"when":[{"seconds":1}]},"skills":[]}),
    );
    let refused = plan_request::submit(&mut g.session, &json!({"reply":reply(&draft),"attempt":1}));
    assert_eq!(refused["errors"][0]["code"], "allow_draft", "{refused}");
}

#[test]
fn prompt_loads_the_matching_skills_and_real_context() {
    let mut f = fixture("prompt");
    let p = plan_request::prompt(&mut f.session, &json!({"request":"tighten the pauses in the intro"})).unwrap();
    assert_eq!(p["proposal_only"], true, "mixed UI/engine clients must know submitting cannot start production");
    assert_eq!(p["skills"], json!(["base-playbook", "format-interview"]));
    let text = p["prompt"].as_str().unwrap();
    for part in [
        "BASE PLAYBOOK",
        "FORMAT GUIDE (skill format-interview)",
        "SHOW GUIDE: none",
        "REVIEW MODE: Normal",
        "Never make costly finishing a prerequisite of structural apply steps",
        "SHOW LIBRARY",
        "\"audio.gain.plan\"",
        "judgment.edit",
        "BEGIN_STEP_LIST",
        "REQUEST FROM THE EDITOR\ntighten the pauses in the intro",
    ] {
        assert!(text.contains(part), "missing {part}");
    }
    assert_eq!(p["transcript_included"], true);
    assert!(text.contains("<transcript>") && text.contains("Hello"));
    // No show guide is bundled: a named show without an installed pack gets none (tests/show_pack.rs loads one).
    let m = plan_request::prompt(&mut f.session, &json!({"request":"a hype reel to music","show":"Northwind","review_mode":"overnight"})).unwrap();
    assert_eq!(m["skills"], json!(["base-playbook", "format-montage"]));
    assert_eq!(m["show"], Value::Null);
    let text = m["prompt"].as_str().unwrap();
    assert!(text.contains("SHOW GUIDE: none") && text.contains("REVIEW MODE: Overnight") && text.contains("TRANSCRIPT: not included"));
    for (request, format, guide) in [
        ("a 45 second teaser for the intro", None, "cold open of about 45 seconds"),
        ("three shorts from the episode", None, "vertical 9:16"),
        ("cut it", Some("short"), "vertical 9:16"),
        ("make it shorter", None, "Hooks: the first 30 seconds"),
    ] {
        let p = plan_request::prompt(&mut f.session, &json!({"request":request,"format":format})).unwrap();
        assert!(p["prompt"].as_str().unwrap().contains(guide), "{request}: {}", p["skills"]);
    }
    assert!(plan_request::prompt(&mut f.session, &json!({"request":"x","review_mode":"sometimes"})).is_err());
    assert!(plan_request::prompt(&mut f.session, &json!({"request":"  "})).is_err());
}

#[test]
fn planner_gets_selected_episode_identity_and_actual_media_references() {
    let mut f = fixture("first-episode");
    let second = fixture("second-episode");
    let mut sheet: Value = serde_json::from_slice(&std::fs::read(second.root.join("edits.json")).unwrap()).unwrap();
    sheet["episode"]["sources"][0]["id"] = json!("second-microphone");
    std::fs::write(second.root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let imported = f.session.execute("podcast.episode.import", json!({"path":second.root})).unwrap();
    let prompt = plan_request::prompt(&mut f.session, &ask("edit this episode")).unwrap();
    let text = prompt["prompt"].as_str().unwrap();
    let section = |name: &str| -> Value {
        let line = text.split_once(&format!("{name}\n")).unwrap().1.lines().next().unwrap();
        serde_json::from_str(line).unwrap()
    };
    let project = section("PROJECT");
    assert_eq!(project["path"], json!(f.session.path));
    assert_eq!(project["revision"], f.session.revision);
    assert_eq!(project["sequence"]["id"], imported["sequence"]);
    let footage = section("FOOTAGE");
    assert_eq!(footage["selected_episode"]["id"], "second-episode");
    assert_eq!(footage["selected_episode"]["sequence"], imported["sequence"]);
    assert_eq!(footage["selected_episode"]["source_sequence"], imported["sequence"]);
    assert_eq!(footage["selected_episode"]["media_path"], json!(second.root.join("voice.wav")));
    assert_eq!(footage["episode_sources"].as_array().unwrap().len(), 1);
    assert_eq!(footage["episode_sources"][0]["id"], "second-microphone");
    let item = footage["items"].as_array().unwrap().iter().find(|item| item["media"]["File"]["path"] == json!(second.root.join("voice.wav"))).unwrap();
    assert!(item["id"].is_u64());
    assert!(text.contains("production begins only after the editor presses Run"));
    // No active episode must not borrow sources from another imported episode.
    f.session.state.active_sequence = None;
    let empty = plan_request::prompt(&mut f.session, &ask("edit this episode")).unwrap();
    let line = empty["prompt"].as_str().unwrap().split_once("FOOTAGE\n").unwrap().1.lines().next().unwrap();
    let footage: Value = serde_json::from_str(line).unwrap();
    assert!(footage["selected_episode"].is_null());
    assert_eq!(footage["episode_sources"], json!([]));
}

#[test]
fn review_timing_follows_mode_step_setting_and_ai_points() {
    let g = json!({"format":"appa.workflow","version":1,"id":"t","name":"T","nodes":[
        node("project","project.context",json!({})), node("judge","judgment.edit",json!({"instruction":"x"})),
        node("tracks","project.tracks",json!({})), node("gain","audio.gain.plan",json!({}))],
        "edges":[edge("project","project","judge","project"),edge("project","project","tracks","project"),edge("tracks","tracks","gain","tracks")],"outputs":[]});
    let (mut graph, inserted) = graph_direct::plan(&g, 1).unwrap();
    assert!(inserted.contains(&"judge.review".to_owned()) && inserted.contains(&"gain.apply".to_owned()));
    use review_mode::{Mode, Review};
    let at = |graph: &_, id| review_mode::timing(graph, id);
    // Normal: the AI decision step reviews now (its apply too); the plain tool at the end.
    assert_eq!([at(&graph, "judge.review"), at(&graph, "judge.apply"), at(&graph, "gain.review")], [Review::Now, Review::Now, Review::End]);
    // Per-step settings are honored in Normal ...
    graph.reviews.insert("judge".into(), Review::End);
    graph.reviews.insert("gain".into(), Review::Auto);
    assert_eq!([at(&graph, "judge.review"), at(&graph, "gain.review"), at(&graph, "gain.apply")], [Review::End, Review::Auto, Review::Auto]);
    // ... ignored in Careful (stop at every AI step, plain tools at the final review) ...
    graph.review_mode = Some(Mode::Careful);
    assert_eq!([at(&graph, "judge.review"), at(&graph, "gain.review")], [Review::Now, Review::End]);
    // ... and Overnight collects everything at the end except steps the editor marked auto.
    graph.review_mode = Some(Mode::Overnight);
    graph.reviews.insert("judge".into(), Review::Now);
    assert_eq!([at(&graph, "judge.review"), at(&graph, "gain.review")], [Review::End, Review::Auto]);
    // Unknown steps in `reviews` are rejected; the fields round-trip.
    let mut bad = json!(graph);
    bad["reviews"]["nobody"] = json!("now");
    assert!(assembly_engine::workflow::graph_definition::parse(&bad).and_then(|g| g.validate_structure()).is_err());
    let again = assembly_engine::workflow::graph_definition::parse(&json!(graph)).unwrap();
    assert_eq!(again, graph);
    // A file without the new fields serializes without them.
    let (plain, _) = graph_direct::plan(&g, 1).unwrap();
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("reviews") && !text.contains("review_mode"));
}

#[test]
fn auto_review_lands_a_trusted_plain_edit_without_stopping() {
    let mut f = fixture("auto");
    let graph = gains(&f.session, 1);
    let snap = start(&mut f.session, graph, "normal", json!({"gain1":"auto"}));
    assert_eq!(snap["status"], "succeeded", "{snap}");
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -3.0);
    // Careful ignores the earned trust: the same step waits for the final review.
    let mut g = fixture("careful");
    let graph = gains(&g.session, 1);
    let snap = start(&mut g.session, graph, "careful", json!({"gain1":"auto"}));
    assert_eq!(snap["review"], json!({"mode":"careful","now":[],"end":["gain1.review"],"end_ready":true}));
}

#[test]
fn overnight_collects_every_review_in_order_and_a_fix_reruns_only_what_follows() {
    let mut f = fixture("overnight");
    let graph = gains(&f.session, 2);
    let snap = start(&mut f.session, graph, "overnight", json!({"gain1":"now"}));
    let order: Vec<&str> =
        snap["run"]["plan"]["steps"].as_array().unwrap().iter().filter_map(|s| s["id"].as_str()).filter(|id| id.ends_with(".review")).collect();
    assert_eq!(order.len(), 2);
    assert_eq!(snap["review"], json!({"mode":"overnight","now":[],"end":order,"end_ready":true}));
    let attempts = |snap: &Value| (snap["run"]["states"]["gain1.review"]["attempt"].clone(), snap["run"]["states"]["gain2.review"]["attempt"].clone());
    let before = attempts(&snap);
    let revise =
        json!({"op":"revise","run_id":"r1","expected_run_revision":snap["revision"],"expected_project_revision":f.session.revision,"node_id":"gain1.review"});
    let revised = graph_runtime::request(&mut f.session, &revise).unwrap();
    assert_eq!(revised["ok"], true, "{revised}");
    let after = attempts(&revised["snapshot"]);
    assert_ne!(after.0, before.0, "the fixed decision reruns");
    assert_eq!(after.1, before.1, "the other decision is untouched");
    assert_eq!(revised["snapshot"]["review"]["end"].as_array().unwrap().len(), 2);
}

/// The Assistant Lab's propose_plan fixture (tools/assistant-lab/assets/teaser-proposal.json) is the planner's own
/// output: the bundled teaser workflow (review and apply steps left out, the planner adds them) as the AI's reply.
/// `APPA_PLAN_FIXTURE=<path> cargo test -p assembly-engine --test plan_request teaser_lab_fixture -- --ignored`.
#[test]
#[ignore = "writes the Assistant Lab fixture when APPA_PLAN_FIXTURE is set"]
fn teaser_lab_fixture() {
    let Some(path) = std::env::var_os("APPA_PLAN_FIXTURE") else { return };
    let mut f = fixture("teaser");
    let mut graph: Value = serde_json::from_str(include_str!("../src/workflow/templates/teaser.json")).unwrap();
    let keep = |id: &str| !id.starts_with("review-") && !id.starts_with("apply-");
    let mut nodes: Vec<Value> = graph["nodes"].as_array().unwrap().iter().filter(|n| keep(n["id"].as_str().unwrap())).cloned().collect();
    // The template leaves the footage folder for the editor; the planner needs the episode's own folders.
    for n in nodes.iter_mut().filter(|n| n["type"] == "footage.log") {
        n["settings"] = json!({"folder":f.root,"analysis_dir":f.root.join("analysis")});
    }
    let edges: Vec<Value> = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| keep(e["from"]["node"].as_str().unwrap()) && keep(e["to"]["node"].as_str().unwrap()))
        .cloned()
        .collect();
    graph = json!({"format":"appa.workflow","version":1,"id":"plan","name":"Teaser intro","nodes":nodes,"edges":edges,"outputs":[]});
    let out = plan_request::submit(&mut f.session, &json!({"reply":reply(&graph),"request":"cut a teaser","attempt":1}));
    assert_eq!(out["valid"], true, "{out}");
    std::fs::write(path, serde_json::to_string_pretty(&json!({"_fixture":"plan_submit output (crates/engine/tests/plan_request.rs teaser_lab_fixture) for the bundled teaser workflow on the plan_request test episode","proposal":out})).unwrap()).unwrap();
}
