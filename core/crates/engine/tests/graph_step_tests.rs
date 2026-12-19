use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime::{self, graph_step_tests};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static NEXT: AtomicUsize = AtomicUsize::new(0);
// Preparation workers are process-global (bounded slots); serialize tests that start them.
static POOL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn pool_guard() -> std::sync::MutexGuard<'static, ()> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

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
    let root = std::env::temp_dir().join(format!("appa-step-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"step-test","title":"Step test","durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[
        {"id":"editorial","kind":"cut","start":2,"end":3,"label":"Repeat thought","source":"ai","status":"approved"},
        {"id":"pacing","kind":"cut","start":4,"end":4.5,"label":"Pause trim","source":"code","status":"approved"}]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"),serde_json::to_vec(&json!({"words":[{"word":"Hello","start":0,"end":1,"speaker":0},{"word":"repeated","start":2,"end":3,"speaker":0},{"word":"world","start":3,"end":6,"speaker":0}]})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, s }
}
fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn ok(s: &mut Session, p: Value) -> Value {
    let v = request(s, p);
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
fn cuts(max: f64) -> Value {
    json!({"format":"appa.workflow","version":1,"id":"cuts-test","name":"Saved cuts","nodes":[node("source","episode.context",json!({})),node("suggest","cleanup.suggest",json!({"saved_cuts":true,"include_pacing":false,"max_duration_seconds":max,"cut_pauses":false,"cut_fillers":false,"cut_repeats":false,"cut_restarts":false})),node("review","review.cuts",json!({})),node("apply","cuts.apply",json!({}))],"edges":[edge("source","context","suggest","context"),edge("suggest","suggestions","review","suggestions"),edge("review","reviewed","apply","reviewed")],"outputs":[{"name":"edited","node":"apply","port":"result"}],"layout":{"positions":{}},"skills":{}})
}
fn derivatives(camera: u64) -> Value {
    json!({"format":"appa.workflow","version":1,"id":"thumbs-test","name":"Thumbnails","nodes":[node("project","project.context",json!({})),node("selections","lecture.selections",json!({})),node("thumbnails","lecture.thumbnails.prepare",json!({"camera_item":camera,"brand_name":"NORTHWIND / MONEY SERIES"})),node("review","review.derivatives",json!({}))],"edges":[edge("project","project","selections","project"),edge("project","project","thumbnails","project"),edge("selections","selections","thumbnails","selections"),edge("thumbnails","collection","review","collection")],"outputs":[{"name":"thumbnails","node":"review","port":"approved"}]})
}
fn start_run(s: &mut Session, g: &Value, run_id: &str) -> Value {
    let bound = ok(s, json!({"op":"inspect"}));
    ok(s, json!({"op":"start","run_id":run_id,"expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":g}))
}
fn test_inspect(s: &mut Session, g: &Value, node_id: &str) -> Value {
    ok(s, json!({"op":"step_test_inspect","graph":g,"node_id":node_id}))
}
fn test_start(s: &mut Session, g: &Value, node_id: &str, run_id: &str, identity: &Value) -> Value {
    let bound = ok(s, json!({"op":"inspect"}));
    request(
        s,
        json!({"op":"step_test_start","graph":g,"node_id":node_id,"run_id":run_id,"binding":bound["binding"],"expected_project_revision":bound["project_revision"],"expected_input_identity":identity}),
    )
}
fn finish(s: &mut Session, mut value: Value) -> Value {
    for _ in 0..600 {
        if value["snapshot"]["status"] != "preparing" {
            return value;
        }
        std::thread::sleep(Duration::from_millis(20));
        let revision = s.revision;
        value = ok(
            s,
            json!({"op":"step_test_poll","run_id":value["snapshot"]["run_id"],"expected_run_revision":value["snapshot"]["revision"],"expected_project_revision":revision}),
        );
    }
    panic!("Step test did not finish: {value}");
}

#[test]
fn cut_suggestion_test_reuses_saved_context_retains_attempts_and_adopts() {
    let mut f = fixture();
    let production = start_run(&mut f.s, &cuts(120.0), "production-1");
    let saved_suggestions = production["snapshot"]["run"]["states"]["suggest"]["results"]["suggestions"]["payload"].clone();
    assert!(saved_suggestions["candidates"].as_array().is_some_and(|c| !c.is_empty()), "{production}");
    let before = f.s.project.clone();
    let undo = f.s.history.undo.len();

    let tweaked = cuts(0.5);
    let inspected = test_inspect(&mut f.s, &tweaked, "suggest");
    assert_eq!(inspected["can_start"], true, "{inspected}");
    assert_eq!(inspected["source_run_id"], "production-1");
    assert_eq!(
        inspected["inputs"],
        json!([{"port":"context","from_step":"source","from_port":"context","from_name":"Episode context","status":"ready","reason":"saved result"}])
    );
    assert_eq!(inspected["missing"], json!([]));
    assert_eq!(inspected["message"], "");

    let started = test_start(&mut f.s, &tweaked, "suggest", "attempt-tight", &inspected["input_identity"]);
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["snapshot"]["status"], "succeeded", "{started}");
    assert_eq!(started["snapshot"]["step_test"]["outcome"]["candidates"], json!([]));
    assert_eq!(started["snapshot"]["step_test"]["source_run_id"], "production-1");
    assert_eq!(started["snapshot"]["previews"], json!([]));
    assert_eq!(started["attempts"].as_array().map(Vec::len), Some(1));

    let same = cuts(120.0);
    let inspected = test_inspect(&mut f.s, &same, "suggest");
    let wide = test_start(&mut f.s, &same, "suggest", "attempt-wide", &inspected["input_identity"]);
    assert_eq!(wide["snapshot"]["step_test"]["outcome"], saved_suggestions, "Same settings reproduce the production result");
    // Settings differ, upstream is identical: attempts are comparable, not outdated.
    assert_eq!(wide["snapshot"]["step_test"]["upstream_identity"], started["snapshot"]["step_test"]["upstream_identity"]);
    assert_ne!(wide["snapshot"]["step_test"]["input_identity"], started["snapshot"]["step_test"]["input_identity"]);

    assert_eq!(f.s.project, before);
    assert_eq!(f.s.history.undo.len(), undo);
    assert_eq!(ok(&mut f.s, json!({"op":"inspect"}))["active_run_id"], "production-1");
    // Step tests never answer production or lecture-experiment inspection.
    assert_eq!(request(&mut f.s, json!({"op":"inspect","run_id":"attempt-tight"}))["error"]["code"], "experiment_run");
    assert_eq!(request(&mut f.s, json!({"op":"experiment_inspect_run","run_id":"attempt-tight"}))["error"]["code"], "invalid_reference");
    assert_eq!(request(&mut f.s, json!({"op":"experiment_list","graph_id":"cuts-test"}))["runs"], json!([]));

    let listed = ok(&mut f.s, json!({"op":"step_test_list","graph":same,"node_id":"suggest"}));
    let attempts = listed["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert!(attempts.iter().all(|a| a["outdated"] == false && a["kind"] == "step_test" && a["status"] == "succeeded"), "{listed}");

    // Persist and reload from disk.
    f.s.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    let old = ok(&mut reopened, json!({"op":"step_test_inspect_run","run_id":"attempt-tight"}));
    assert_eq!(old["snapshot"]["step_test"]["authoring_graph"], tweaked);
    assert_eq!(old["snapshot"]["step_test"]["outcome"]["candidates"], json!([]));

    // Adopt: the existing library save path takes the attempt's authoring graph verbatim.
    let library = ok(&mut reopened, json!({"op":"list"}));
    let saved = ok(
        &mut reopened,
        json!({"op":"save","graph":old["snapshot"]["step_test"]["authoring_graph"],"expected_project_path":library["project_path"],"expected_library_revision":library["library_revision"]}),
    );
    assert_eq!(ok(&mut reopened, json!({"op":"load","graph_id":"cuts-test"}))["graph"], tweaked, "{saved}");

    // Upstream drift: a project edit makes the saved context stale and attempts outdated.
    reopened
        .edit("Unrelated native edit", |project, _| {
            project.name = "Changed".into();
            Ok(())
        })
        .unwrap();
    let stale = test_inspect(&mut reopened, &tweaked, "suggest");
    assert_eq!(stale["can_start"], false);
    assert_eq!(stale["inputs"][0]["status"], "stale");
    assert_eq!(stale["missing"], json!(["Episode context"]));
    assert_eq!(stale["message"], "Needs Episode context; project changed since the saved result.");
    assert!(stale["attempts"].as_array().unwrap().iter().all(|a| a["outdated"] == true), "{stale}");
    let refused = test_start(&mut reopened, &tweaked, "suggest", "attempt-stale", &stale["input_identity"]);
    assert_eq!(refused["error"]["code"], "missing_inputs");
    assert_eq!(refused["error"]["message"], stale["message"]);

    // Tampered attempts are rejected, never shown.
    let path = f.root.join("episode.assembly.fcgraph-runs").join(format!("{:x}.json", Sha256::digest(b"attempt-tight")));
    let mut raw: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    raw["step_test"]["outcome"]["candidates"] = json!([{"id":"forged"}]);
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    assert_eq!(request(&mut reopened, json!({"op":"step_test_inspect_run","run_id":"attempt-tight"}))["error"]["code"], "invalid_journal");
}

#[test]
fn inspect_names_missing_and_unconnected_upstream_without_creating_runs() {
    let mut f = fixture();
    let inspected = test_inspect(&mut f.s, &cuts(120.0), "suggest");
    assert_eq!(inspected["can_start"], false);
    assert_eq!(inspected["source_run_id"], Value::Null);
    assert_eq!(inspected["inputs"][0]["status"], "missing");
    assert_eq!(inspected["inputs"][0]["reason"], "no saved result");
    assert_eq!(inspected["missing"], json!(["Episode context"]));
    assert_eq!(inspected["message"], "Needs Episode context; no saved result.");
    assert_eq!(inspected["attempts"], json!([]));
    let refused = test_start(&mut f.s, &cuts(120.0), "suggest", "attempt", &inspected["input_identity"]);
    assert_eq!(refused["error"]["code"], "missing_inputs");

    let mut unconnected = cuts(120.0);
    unconnected["edges"].as_array_mut().unwrap().remove(0);
    let inspected = test_inspect(&mut f.s, &unconnected, "suggest");
    assert_eq!(inspected["inputs"], json!([{"port":"context","from_step":null,"from_port":null,"from_name":null,"status":"missing","reason":"not connected"}]));
    assert_eq!(inspected["missing"], json!(["context"]));
    assert_eq!(inspected["message"], "Needs context; not connected.");
    assert!(ok(&mut f.s, json!({"op":"inspect"}))["snapshot"].is_null());
}

#[test]
fn unsupported_step_types_are_rejected() {
    let mut f = fixture();
    for id in ["review", "apply", "source"] {
        let rejected = request(&mut f.s, json!({"op":"step_test_inspect","graph":cuts(120.0),"node_id":id}));
        assert_eq!(rejected["error"]["code"], "unsupported_step_test", "{id}: {rejected}");
    }
    assert_eq!(
        graph_step_tests::ALLOWED,
        ["lecture.thumbnails.prepare", "lecture.clips.prepare", "cleanup.suggest", "export.plan", "moments.pick", "assemble.sequence"]
    );
}

#[test]
fn start_refuses_stale_revision_binding_and_identity() {
    let mut f = fixture();
    start_run(&mut f.s, &cuts(120.0), "production-1");
    let g = cuts(60.0);
    let inspected = test_inspect(&mut f.s, &g, "suggest");
    let bound = ok(&mut f.s, json!({"op":"inspect"}));
    let base = json!({"op":"step_test_start","graph":g,"node_id":"suggest","run_id":"attempt","binding":bound["binding"],"expected_project_revision":bound["project_revision"],"expected_input_identity":inspected["input_identity"]});
    let mut wrong = base.clone();
    wrong["expected_project_revision"] = json!(f.s.revision + 1);
    assert_eq!(request(&mut f.s, wrong)["error"]["code"], "revision_conflict");
    let mut wrong = base.clone();
    wrong["binding"]["sequence"] = json!(999_999);
    assert_eq!(request(&mut f.s, wrong)["error"]["code"], "stale_binding");
    // Settings changed after inspect: the inspected identity no longer matches.
    let mut wrong = base.clone();
    wrong["graph"] = cuts(30.0);
    assert_eq!(request(&mut f.s, wrong)["error"]["code"], "stale_inputs");
    let started = request(&mut f.s, base.clone());
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(request(&mut f.s, base)["error"]["code"], "run_exists");
}

#[test]
fn export_plan_test_runs_in_a_worker_against_the_current_binding() {
    let _pool = pool_guard();
    let mut f = fixture();
    let g = json!({"format":"appa.workflow","version":1,"id":"export-test","name":"Export","nodes":[node("project","project.context",json!({})),node("plan","export.plan",json!({"format":"wav","range":"entire"}))],"edges":[edge("project","project","plan","project")],"outputs":[]});
    // The project context is the binding itself, so no saved run is needed.
    let inspected = test_inspect(&mut f.s, &g, "plan");
    assert_eq!(inspected["can_start"], true, "{inspected}");
    assert_eq!(inspected["inputs"][0]["reason"], "current project binding");
    let started = test_start(&mut f.s, &g, "plan", "export-attempt", &inspected["input_identity"]);
    assert_eq!(started["ok"], true, "{started}");
    let done = finish(&mut f.s, started);
    assert_eq!(done["snapshot"]["status"], "succeeded", "{done}");
    assert!(done["snapshot"]["step_test"]["outcome"].is_object());
    assert!(ok(&mut f.s, json!({"op":"inspect"}))["snapshot"].is_null(), "A step test never becomes the active run");
}

fn selection_decisions() -> Value {
    json!({"approved":true,"values":{"selection_method":"Explicit synthetic selection","clips":[],"thumbnails":[{"id":"cover","title":"Source frame","sourceSeconds":0.5,"rationale":"Human supplied source frame"}]}})
}
fn derivative_session() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-step-thumbs-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 2 * 8000], 1, 8000)).unwrap();
    std::fs::write(
        root.join("transcript.json"),
        serde_json::to_vec(
            &json!({"words":[{"word":"Synthetic","start":0,"end":0.4},{"word":"spoken","start":0.5,"end":0.9},{"word":"fixture","start":1,"end":1.5}]}),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"derivative-fixture","title":"Synthetic source","durationSeconds":2,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]})).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("source.assembly")})).unwrap();
    Fixture { root, s }
}
/// Run the production graph until selections are saved; the thumbnails step itself may fail here.
fn run_selections(f: &mut Fixture, g: &Value) {
    let decisions = selection_decisions();
    start_run(&mut f.s, g, "production-thumbs");
    let i = ok(&mut f.s, json!({"op":"inspect"}));
    let reviewed = ok(
        &mut f.s,
        json!({"op":"review","run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"],"node_id":"selections","decisions":decisions}),
    );
    let mut snap = reviewed["snapshot"].clone();
    for _ in 0..600 {
        let states = &snap["run"]["states"];
        if states["selections"]["status"] == "Succeeded" && states["thumbnails"]["status"] != "Preparing" && states["thumbnails"]["status"] != "Pending" {
            return;
        }
        assert_ne!(states["selections"]["status"], "Failed", "{snap}");
        std::thread::sleep(Duration::from_millis(20));
        let i = ok(&mut f.s, json!({"op":"inspect"}));
        snap = ok(
            &mut f.s,
            json!({"op":"poll","run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]}),
        )["snapshot"]
            .clone();
    }
    panic!("Selections did not finish: {snap}");
}

#[test]
fn thumbnail_test_reuses_saved_selections_and_names_changed_upstream() {
    let _pool = pool_guard();
    let mut f = derivative_session();
    let g = derivatives(0);
    run_selections(&mut f, &g);
    let inspected = test_inspect(&mut f.s, &g, "thumbnails");
    assert_eq!(inspected["can_start"], true, "{inspected}");
    assert_eq!(
        inspected["inputs"],
        json!([
            {"port":"project","from_step":"project","from_port":"project","from_name":"Project context","status":"ready","reason":"current project binding"},
            {"port":"selections","from_step":"selections","from_port":"selections","from_name":"Choose lecture excerpts","status":"ready","reason":"saved result"}
        ]),
        "{inspected}"
    );
    let before = f.s.project.clone();
    let started = test_start(&mut f.s, &g, "thumbnails", "thumbs-attempt", &inspected["input_identity"]);
    assert_eq!(started["ok"], true, "{started}");
    let done = finish(&mut f.s, started);
    // Without the trusted native CLI the attempt is retained as an explicit failure; the
    // real-pixel path is proven by the opt-in test below.
    if std::env::var_os("APPA_LECTURE_NATIVE_CLI").is_none() {
        assert_eq!(done["snapshot"]["status"], "failed", "{done}");
        assert!(done["snapshot"]["run"]["states"]["thumbnails"]["message"].as_str().is_some_and(|m| m.contains("native CLI")), "{done}");
        assert!(done["snapshot"]["step_test"]["outcome"].is_null());
    }
    assert_eq!(f.s.project, before);
    assert_eq!(ok(&mut f.s, json!({"op":"inspect"}))["active_run_id"], "production-thumbs");

    // Rewiring the selections step's upstream marks its saved result as changed.
    let mut rewired = g.clone();
    rewired["nodes"].as_array_mut().unwrap().push(node("other", "project.context", json!({})));
    rewired["edges"][0]["from"]["node"] = json!("other");
    let changed = test_inspect(&mut f.s, &rewired, "thumbnails");
    assert_eq!(changed["can_start"], false);
    assert_eq!(changed["inputs"][1]["status"], "stale");
    assert_eq!(changed["message"], "Needs Choose lecture excerpts; changed since the saved result.");
}

#[test]
fn snapshots_without_step_tests_still_load_and_legacy_step_test_fields_default() {
    let mut f = fixture();
    start_run(&mut f.s, &cuts(120.0), "production-1");
    let path = f.root.join("episode.assembly.fcgraph-runs").join(format!("{:x}.json", Sha256::digest(b"production-1")));
    let raw: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(raw.get("step_test").is_none(), "Production snapshots keep their pre-step-test shape");
    let inspected = test_inspect(&mut f.s, &cuts(60.0), "suggest");
    let started = test_start(&mut f.s, &cuts(60.0), "suggest", "attempt", &inspected["input_identity"]);
    assert_eq!(started["ok"], true, "{started}");
    let mut reopened = Session::default();
    f.s.execute("file.save", json!({})).unwrap();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    let listed = ok(&mut reopened, json!({"op":"list_runs"}));
    assert_eq!(listed["runs"].as_array().map(Vec::len), Some(2), "{listed}");
    let mut legacy = started["snapshot"]["step_test"].clone();
    legacy.as_object_mut().unwrap().remove("source_run_id");
    legacy.as_object_mut().unwrap().remove("outcome");
    let parsed: graph_step_tests::StepTest = serde_json::from_value(legacy).unwrap();
    assert!(parsed.source_run_id.is_none() && parsed.outcome.is_none());
}

// Opt-in real-pixel proof: requires APPA_LECTURE_NATIVE_CLI (host worker CLI) and node.
#[test]
#[ignore = "Requires APPA_LECTURE_NATIVE_CLI pointing at a built native CLI"]
fn real_thumbnail_test_produces_sha_verified_png_previews() {
    use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    use std::sync::Arc;
    let _pool = pool_guard();
    let mut f = derivative_session();
    let camera = f.root.join("camera.mov");
    let rate = FrameRate::FPS_30;
    let duration = Tick::from_seconds_f64(2.0);
    let source = Arc::new(GeneratorSource::new(Generator::BarsAndTone, 64, 36, rate, duration));
    let mut project = Project::new("Synthetic camera fixture");
    let media = project.add_item(
        "Synthetic source",
        Label::Blue,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(Generator::BarsAndTone),
            info: source.info().clone(),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        }),
        None,
    );
    let seq = project.new_sequence("Synthetic camera", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
    for kind in [TrackKind::Video, TrackKind::Audio] {
        let clip = project.make_track_item(media, kind, Tick::ZERO, TimeRange::new(Tick::ZERO, duration), rate).unwrap();
        let q = project.sequence_mut(seq).unwrap();
        if kind == TrackKind::Video { q.video_tracks[0].items.push(clip) } else { q.audio_tracks[0].items.push(clip) }
    }
    let provider = move |id| (id == media).then(|| source.clone() as assembly_media::SharedSource);
    assembly_export::export(
        &Arc::new(project),
        seq,
        &assembly_export::ExportSettings { format: assembly_export::Format::ProRes, path: camera.to_string_lossy().into_owned(), ..Default::default() },
        &provider,
        &Default::default(),
    )
    .unwrap();
    let imported = f.s.execute("file.import", json!({"paths":[camera]})).unwrap();
    let camera = assembly_project::ItemId(imported["items"][0].as_u64().unwrap());
    f.s.edit("Place explicit synthetic camera clock", |project, state| {
        let seq = state.active_sequence.unwrap();
        let rate = project.sequence(seq).unwrap().settings.frame_rate;
        let mut clip = project.make_track_item(camera, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, duration), rate).unwrap();
        let dimensions = (project.sequence(seq).unwrap().settings.width, project.sequence(seq).unwrap().settings.height);
        for effect in &mut clip.effects {
            assembly_project::resolve_auto_points(effect, dimensions, (64, 36));
        }
        project.sequence_mut(seq).unwrap().video_tracks[0].items.push(clip);
        Ok(())
    })
    .unwrap();
    f.s.execute("file.save", json!({})).unwrap();
    let g = derivatives(camera.0);
    run_selections(&mut f, &g);
    let before = f.s.project.clone();
    let inspected = test_inspect(&mut f.s, &g, "thumbnails");
    assert_eq!(inspected["can_start"], true, "{inspected}");
    let started = test_start(&mut f.s, &g, "thumbnails", "thumbs-real", &inspected["input_identity"]);
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["snapshot"]["status"], "preparing", "{started}");
    // One running attempt at a time.
    let again = test_start(&mut f.s, &g, "thumbnails", "thumbs-second", &inspected["input_identity"]);
    assert_eq!(again["error"]["code"], "attempt_running", "{again}");
    let done = finish(&mut f.s, started);
    assert_eq!(done["snapshot"]["status"], "succeeded", "{done}");
    let previews = done["snapshot"]["previews"].as_array().unwrap();
    assert_eq!(previews.len(), 1, "{done}");
    let owned = done["snapshot"]["owned_root"].as_str().unwrap();
    for preview in previews {
        let path = preview["path"].as_str().unwrap();
        assert!(path.starts_with(&std::fs::canonicalize(owned).unwrap().to_string_lossy().into_owned()), "{path}");
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), preview["sha256"]);
        assert_eq!((preview["width"].as_u64(), preview["height"].as_u64()), (Some(1920), Some(1080)));
    }
    assert_eq!(f.s.project, before);
    assert_eq!(ok(&mut f.s, json!({"op":"inspect"}))["active_run_id"], "production-thumbs");
}
