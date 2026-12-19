//! `judgment.edit` end to end on a saved episode with a transcript fixture. No AI: the plan files are written here.
use assembly_engine::Session;
use assembly_engine::workflow::{graph_runtime, judgment};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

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
/// 10 s episode: "so before we start" (0.5-1.6), "um" (2.0-2.3), "the real problem" (3.0-4.0), "is time" (4.5-5.2),
/// "I started Northwind" (6.0-7.2), "in 2020" (7.5-8.3).
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-judgment-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"j","title":"Judgment","durationSeconds":10,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let words: Vec<Value> = [
        ("so", 0.5, 0.7),
        ("before", 0.7, 1.0),
        ("we", 1.0, 1.2),
        ("start", 1.2, 1.6),
        ("um", 2.0, 2.3),
        ("the", 3.0, 3.2),
        ("real", 3.2, 3.5),
        ("problem", 3.5, 4.0),
        ("is", 4.5, 4.7),
        ("time", 4.7, 5.2),
        ("I", 6.0, 6.2),
        ("started", 6.2, 6.6),
        ("Northwind", 6.6, 7.2),
        ("in", 7.5, 7.7),
        ("2020", 7.7, 8.3),
    ]
    .into_iter()
    .map(|(w, a, b)| json!({"word":w,"start":a,"end":b,"speaker":0}))
    .collect();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":words})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 10 * 8000], 1, 8000)).unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn inspect(s: &mut Session) -> Value {
    request(s, json!({"op":"inspect"}))
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = inspect(s);
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn binding(s: &Session) -> Value {
    json!({"sequence":s.state.active_sequence.unwrap().0})
}
fn duration(s: &Session) -> Tick {
    s.active_sequence().unwrap().duration()
}
/// What the webview does on Decide: read the context, save the AI's plan as a file, set path + decided_for.
fn decide(f: &mut Fixture, settings: &Value, plan: Value) -> Value {
    let context = request(&mut f.session, json!({"op":"judgment_context","settings":settings}));
    assert_eq!(context["ok"], true, "{context}");
    let path = f.root.join(format!("plan-{}.json", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let mut settings = settings.clone();
    settings["path"] = json!(path);
    settings["decided_for"] = context["context"]["fingerprint"].clone();
    settings
}
fn intro_plan() -> Value {
    json!({"version":1,"edits":[
        {"action":"sequence.extract","from":{"quote":"so before we start"},"to":{"quote":"the real problem","edge":"before"},"note":"false start"},
        {"action":"markers.add","at":{"quote":"I started Northwind"},"params":{"name":"Founding story"}}]})
}
fn graph(settings: Value) -> Value {
    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    json!({"format":"appa.workflow","version":1,"id":"judgment-test","name":"Judgment","nodes":[
        node("project","project.context",json!({})),node("judge","judgment.edit",settings),node("review","review.native",json!({})),node("apply","native.apply",json!({}))],
        "edges":[edge("project","project","judge","project"),edge("judge","proposal","review","proposal"),edge("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"result","node":"apply","port":"result"}]})
}

#[test]
fn decided_plan_previews_then_lands_as_one_undo() {
    let mut f = fixture();
    let settings = decide(&mut f, &json!({"instruction":"drop the false start","scope":"first_seconds","scope_seconds":9}), intro_plan());
    let before = f.session.project.clone();
    let (undo, length) = (f.session.history.undo.len(), duration(&f.session));
    let markers = f.session.active_sequence().unwrap().markers.len();
    let bound = inspect(&mut f.session);
    let snap = request(
        &mut f.session,
        json!({"op":"start","run_id":"judgment-run","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph(settings)}),
    );
    assert_eq!(snap["ok"], true, "{snap}");
    let snap = &snap["snapshot"];
    assert_eq!(snap["status"], "awaiting_review", "{snap}");
    let proposal = &snap["waiting"][0]["preview"]["proposal"];
    assert_eq!(proposal["kind"], "judgment-plan");
    assert_eq!(proposal["edits"][0]["refs"]["from"]["matched"], "so before we start");
    assert_eq!(proposal["edits"][1]["note"], Value::Null);
    assert!(
        snap["waiting"][0]["preview"]["summary"].as_str().unwrap().starts_with("Add marker: 1; Remove passage: 1."),
        "{}",
        snap["waiting"][0]["preview"]["summary"]
    );
    assert_eq!(f.session.project, before, "preview runs on a scratch copy");
    assert_eq!(action(&mut f.session, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let token = inspect(&mut f.session)["snapshot"]["waiting"][0]["review_token"].clone();
    let applied = action(&mut f.session, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["snapshot"]["status"], "succeeded", "{applied}");
    assert_eq!(f.session.history.undo.len(), undo + 1, "one Undo");
    // Removed from 2 frames before "so" (0.4333 s) to 2 frames before "the" (2.9333 s): 2.5 s.
    let removed = (length - duration(&f.session)).seconds();
    assert!((removed - 2.5).abs() < 0.001, "removed {removed}");
    let q = f.session.active_sequence().unwrap();
    assert_eq!(q.markers.len(), markers + 2);
    // Marker text is templated from the step id and transcript words; the AI's "Founding story" name is ignored.
    let marker = q.markers.iter().find(|m| m.name == "Marked (Judge): \"I started Northwind\"").unwrap();
    assert!((marker.start.seconds() - (6.0 - 2.0 / 30.0 - 2.5)).abs() < 0.001, "marker moved with the cut");
    assert_eq!((marker.comment.as_str(), marker.color), ("Step: judge", assembly_project::Label::Forest));
    let cut = q.markers.iter().find(|m| m.name == "Removed (Judge): \"so before we start um\"").unwrap();
    assert!((cut.start.seconds() - (0.5 - 2.0 / 30.0)).abs() < 0.001, "removal marker at the cut point, {}", cut.start.seconds());
    assert_eq!(cut.color, assembly_project::Label::Magenta);
    assert_eq!((q.mark_in, q.mark_out), (None, None), "In/Out restored");
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before);
}

#[test]
fn replay_is_deterministic_and_reresolves_after_an_upstream_edit() {
    let mut f = fixture();
    let settings = decide(&mut f, &json!({"instruction":"tighten"}), intro_plan());
    let first = judgment::plan(&f.session, &binding(&f.session), &settings, "interruptions").unwrap();
    assert_eq!(first, judgment::plan(&f.session, &binding(&f.session), &settings, "interruptions").unwrap());
    // Upstream step removes the "um" pause region (1.8-2.8 s, Out is the last frame removed); the quotes still
    // resolve, now 1 s earlier.
    f.session.execute("markers.setInOut", json!({"in":Tick::from_seconds_f64(1.8).0,"out":Tick::from_seconds_f64(2.8 - 1.0 / 30.0).0})).unwrap();
    f.session.execute("sequence.extract", json!({})).unwrap();
    let again = judgment::plan(&f.session, &binding(&f.session), &settings, "interruptions").unwrap();
    let at = |p: &Value| p["edits"][1]["at_seconds"].as_f64().unwrap();
    assert!((at(&first) - at(&again) - 1.0).abs() < 0.001, "{} {}", at(&first), at(&again));
}

#[test]
fn missing_or_stale_decisions_ask_for_a_fresh_decision() {
    let mut f = fixture();
    let b = binding(&f.session);
    assert_eq!(judgment::plan(&f.session, &b, &json!({"instruction":"x"}), "interruptions").unwrap_err().0, "decision_required");
    let mut settings = decide(&mut f, &json!({"instruction":"x"}), intro_plan());
    settings["decided_for"] = json!("another-episode");
    assert_eq!(judgment::plan(&f.session, &b, &settings, "interruptions").unwrap_err().0, "decision_stale");
    // A corrected transcript word is a changed input: the earlier decision no longer applies.
    let settings = decide(&mut f, &json!({"instruction":"x"}), intro_plan());
    f.session.execute("transcript.editWord", json!({"word":14,"text":"2021"})).unwrap();
    assert_eq!(judgment::plan(&f.session, &b, &settings, "interruptions").unwrap_err().0, "decision_stale");
}

#[test]
fn edits_outside_the_range_or_the_allowed_actions_reject_the_plan() {
    let mut f = fixture();
    let b = binding(&f.session);
    let rejected = |f: &mut Fixture, settings: Value, plan: Value| {
        let settings = decide(f, &settings, plan);
        let (code, message) = judgment::plan(&f.session, &binding(&f.session), &settings, "interruptions").unwrap_err();
        assert_eq!(code, "judgment_plan", "{message}");
        message
    };
    let message = rejected(
        &mut f,
        json!({"instruction":"x","scope":"first_seconds","scope_seconds":5}),
        json!({"version":1,"edits":[{"action":"markers.add","at":{"quote":"I started Northwind"}}]}),
    );
    assert!(message.contains("not spoken in range"), "{message}");
    let message = rejected(&mut f, json!({"instruction":"x"}), json!({"version":1,"edits":[{"action":"edit.clear","at":{"quote":"um"}}]}));
    assert!(message.contains("not an allowed action"), "{message}");
    let message =
        rejected(&mut f, json!({"instruction":"x"}), json!({"version":1,"edits":[{"action":"timeline.razor","at":{"quote":"um"},"params":{"time":0}}]}));
    assert!(message.contains("`time` is not allowed"), "{message}");
    let overlap = json!({"version":1,"edits":[
        {"action":"sequence.extract","from":{"quote":"so"},"to":{"quote":"problem"}},
        {"action":"sequence.lift","from":{"quote":"um"},"to":{"quote":"is time"}}]});
    assert!(rejected(&mut f, json!({"instruction":"x"}), overlap).contains("overlap"));
    // A range given by words.
    let settings = decide(&mut f, &json!({"instruction":"x","scope":"between","scope_from":"the real problem","scope_to":"Northwind"}), intro_plan());
    assert!(judgment::plan(&f.session, &b, &settings, "interruptions").unwrap_err().1.contains("not spoken in range"));
    let ok = decide(
        &mut f,
        &json!({"instruction":"x","scope":"between","scope_from":"the real problem","scope_to":"Northwind"}),
        json!({"version":1,"edits":[{"action":"timeline.razor","at":{"quote":"is time"}}]}),
    );
    let proposal = judgment::plan(&f.session, &b, &ok, "interruptions").unwrap();
    assert!((proposal["scope"]["start_seconds"].as_f64().unwrap() - (3.0 - 2.0 / 30.0)).abs() < 0.001, "{}", proposal["scope"]);
}

#[test]
fn moment_resolve_is_a_vetted_assistant_read() {
    let mut f = fixture();
    let r = f
        .session
        .execute("podcast.assistant.query", json!({"id":"moment.resolve","params":{"refs":[{"quote":"the real problem"},{"quote":"the real problems"}],"ranges":[{"from":{"quote":"so"},"to":{"quote":"start"}}]}}))
        .unwrap();
    let result = &r["result"];
    assert_eq!(result["refs"][0]["matched"], "the real problem");
    assert_eq!(result["refs"][0]["moved_ms"], -67);
    assert_eq!(result["refs"][1]["error"], "not spoken in range");
    assert_eq!(result["ranges"][0]["ok"], true);
    assert!(
        f.session.execute("podcast.assistant.query", json!({"id":"moment.resolve","params":{"refs":[{"quote":"x","frame":3}]}})).unwrap()["result"]["refs"][0]
            ["error"]
            .is_string()
    );
}

#[test]
fn a_rerun_replaces_its_own_markers() {
    let mut f = fixture();
    let plan = json!({"version":1,"edits":[{"action":"markers.add","at":{"quote":"I started Northwind"},"params":{"name":"AI text","color":"Red"}}]});
    let settings = decide(&mut f, &json!({"instruction":"x"}), plan);
    f.session.execute("markers.add", json!({"time":0,"name":"Mine"})).unwrap();
    let proposal = judgment::plan(&f.session, &binding(&f.session), &settings, "tangents").unwrap();
    judgment::apply(&mut f.session, &proposal).unwrap();
    judgment::apply(&mut f.session, &proposal).unwrap();
    let markers = &f.session.active_sequence().unwrap().markers;
    let ours: Vec<_> = markers.iter().filter(|m| m.comment == "Step: tangents").map(|m| m.name.as_str()).collect();
    assert_eq!(ours, ["Marked (Tangents): \"I started Northwind\""]);
    assert!(markers.iter().any(|m| m.name == "Mine"), "other markers stay");
}
