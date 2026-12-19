use assembly_engine::{
    Session,
    workflow::graph_jobs::{Completion, JobManager, JobOutput, MAX_ENTRIES, Owner, State, Task},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    session: Session,
    media: PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-jobs-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let media = root.join("synthetic.wav");
    std::fs::write(&media, assembly_media::wav::write_wav16(&vec![0.125; 800], 1, 8000)).unwrap();
    let mut session = Session::default();
    session.execute("file.saveAs", json!({"path":root.join("synthetic.assembly")})).unwrap();
    Fixture { root, session, media }
}
fn owner(s: &Session, attempt: u64) -> Owner {
    let mut project = (*s.project).clone();
    project.last_active_sequence = None;
    let project_hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&project).unwrap()));
    Owner {
        project_path: s.path.clone().unwrap(),
        run_id: "synthetic-run".into(),
        node_id: "media-node".into(),
        attempt,
        input_hash: "a".repeat(64),
        graph_revision: 1,
        project_hash,
    }
}
fn wait(manager: &JobManager, id: &str, owner: &Owner) -> State {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let status = manager.poll(id, owner).unwrap().unwrap();
        if !matches!(status.state, State::Running | State::Cancelling) {
            return status.state;
        }
        assert!(Instant::now() < until, "Preparation did not finish within bounded test timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn candidate_output_preserves_legacy_wire_format_and_content_hashes() {
    let f = fixture();
    let project_bytes = serde_json::to_vec(f.session.project.as_ref()).unwrap();
    let state_bytes = serde_json::to_vec(&f.session.state).unwrap();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    // Construct the pre-boxing persisted representation independently of JobOutput.
    let legacy = json!({
        "kind": "candidate",
        "value": {
            "project": f.session.project.as_ref(),
            "state": &f.session.state,
            "result": {"operation": "setup-buggin", "review_required": true}
        }
    });
    let output: JobOutput = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&output).unwrap(), legacy);
    let JobOutput::Candidate { project, state, result } = output else {
        panic!("Legacy candidate did not deserialize as a native candidate");
    };
    assert_eq!(Sha256::digest(serde_json::to_vec(project.as_ref()).unwrap()), Sha256::digest(&project_bytes));
    assert_eq!(Sha256::digest(serde_json::to_vec(state.as_ref()).unwrap()), Sha256::digest(&state_bytes));
    assert_eq!(result, legacy["value"]["result"]);
    assert_eq!(serde_json::to_vec(f.session.project.as_ref()).unwrap(), project_bytes);
    assert_eq!(serde_json::to_vec(&f.session.state).unwrap(), state_bytes);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
}
#[test]
fn real_pcm_inspection_returns_media_without_native_mutation_and_consumes_once() {
    let f = fixture();
    let manager = JobManager::new();
    let owner = owner(&f.session, 1);
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    let id = manager.start(&f.session, owner.clone(), Task::MediaFile { path: f.media.clone() }).unwrap();
    assert_eq!(wait(&manager, &id, &owner), State::Succeeded);
    let polled = manager.poll(&id, &owner).unwrap().unwrap();
    assert_eq!(polled.stage, "completed");
    assert_eq!(polled.owner, owner);
    match manager.take(&id, &owner).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Media(media)) => {
            assert_eq!(media.path, std::fs::canonicalize(&f.media).unwrap().to_str().unwrap());
            assert!(media.bytes > 0);
            assert_eq!(media.sha256.len(), 64);
            assert!(media.media_info.is_object());
        }
        other => panic!("Unexpected worker output: {other:?}"),
    }
    assert!(manager.take(&id, &owner).unwrap().is_none());
    assert!(manager.poll(&id, &owner).unwrap().is_none());
    assert_eq!(f.session.project, before);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
}
#[test]
fn all_owner_dimensions_are_required_and_wrong_owner_cannot_steal_completion() {
    let f = fixture();
    let manager = JobManager::new();
    let current = owner(&f.session, 1);
    let id = manager.start(&f.session, current.clone(), Task::MediaFile { path: f.media.clone() }).unwrap();
    wait(&manager, &id, &current);
    let mut wrongs = vec![];
    let mut wrong = current.clone();
    wrong.project_path.push_str("-other");
    wrongs.push(wrong);
    let mut wrong = current.clone();
    wrong.run_id.push_str("-other");
    wrongs.push(wrong);
    let mut wrong = current.clone();
    wrong.node_id.push_str("-other");
    wrongs.push(wrong);
    let mut wrong = current.clone();
    wrong.attempt += 1;
    wrongs.push(wrong);
    let mut wrong = current.clone();
    wrong.input_hash = "b".repeat(64);
    wrongs.push(wrong);
    let mut wrong = current.clone();
    wrong.graph_revision += 1;
    wrongs.push(wrong);
    let mut wrong = current.clone();
    wrong.project_hash = "c".repeat(64);
    wrongs.push(wrong);
    for wrong in wrongs {
        assert!(manager.poll(&id, &wrong).is_err());
        assert!(manager.take(&id, &wrong).is_err());
        assert!(manager.cancel(&id, &wrong).is_err());
    }
    assert!(matches!(manager.take(&id, &current).unwrap(), Some(Completion::Succeeded(_))));
}
#[test]
fn cancellation_revokes_completed_but_unconsumed_output() {
    let f = fixture();
    let manager = JobManager::new();
    let owner = owner(&f.session, 1);
    let id = manager.start(&f.session, owner.clone(), Task::MediaFile { path: f.media.clone() }).unwrap();
    wait(&manager, &id, &owner);
    manager.cancel(&id, &owner).unwrap();
    assert_eq!(manager.poll(&id, &owner).unwrap().unwrap().state, State::Cancelled);
    assert!(matches!(manager.take(&id, &owner).unwrap(), Some(Completion::Cancelled)));
}
#[test]
fn retained_job_table_is_bounded_and_consumption_frees_capacity() {
    let f = fixture();
    let manager = JobManager::new();
    let mut jobs = vec![];
    for attempt in 1..=MAX_ENTRIES as u64 {
        let owner = owner(&f.session, attempt);
        let id = manager.start(&f.session, owner.clone(), Task::MediaFile { path: f.media.clone() }).unwrap();
        wait(&manager, &id, &owner);
        jobs.push((id, owner));
    }
    let next = owner(&f.session, MAX_ENTRIES as u64 + 1);
    assert!(manager.start(&f.session, next.clone(), Task::MediaFile { path: f.media.clone() }).is_err());
    for (id, owner) in jobs {
        assert!(manager.take(&id, &owner).unwrap().is_some());
    }
    let id = manager.start(&f.session, next.clone(), Task::MediaFile { path: f.media.clone() }).unwrap();
    wait(&manager, &id, &next);
    assert!(manager.take(&id, &next).unwrap().is_some());
}
#[test]
fn missing_file_failure_is_visible_and_stale_native_owner_never_starts() {
    let mut f = fixture();
    let manager = JobManager::new();
    let owner = owner(&f.session, 1);
    let id = manager.start(&f.session, owner.clone(), Task::MediaFile { path: f.root.join("missing.wav") }).unwrap();
    assert_eq!(wait(&manager, &id, &owner), State::Failed);
    assert!(matches!(manager.take(&id,&owner).unwrap(),Some(Completion::Failed(message)) if message.contains("file")));
    f.session.execute("file.newBin", json!({"name":"Manual edit"})).unwrap();
    assert!(manager.start(&f.session, owner, Task::MediaFile { path: f.media.clone() }).is_err());
}
#[test]
fn process_restart_manager_does_not_invent_or_accept_a_missing_job() {
    let f = fixture();
    let manager = JobManager::new();
    let owner = owner(&f.session, 1);
    assert!(manager.poll("prior-process-job", &owner).unwrap().is_none());
    assert!(manager.take("prior-process-job", &owner).unwrap().is_none());
    manager.cancel("prior-process-job", &owner).unwrap();
}

#[test]
fn supplied_artifact_job_reads_real_file_bytes_and_returns_reviewable_data_only() {
    let f = fixture();
    let path = f.root.join("scenes.json");
    let payload = json!({"version":1,"clock":"timeline","scenes":[{"id":"panel","start":0,"end":1,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":1,"source":{"format":"generated-test-fixture"},"layers":[{"key":"panel","name":"Fixture panel","kind":"rect","rect":[200,100],"position":[960,540],"fill":[0.2,0.3,0.6,1]}]}}]});
    std::fs::write(&path, serde_json::to_vec(&payload).unwrap()).unwrap();
    let manager = JobManager::new();
    let own = owner(&f.session, 1);
    let before = f.session.project.clone();
    let saved = std::fs::read(f.root.join("synthetic.assembly")).unwrap();
    let job = manager
        .start(
            &f.session,
            own.clone(),
            Task::SuppliedArtifact { path: path.clone(), contract: "scene-bundle".into(), dependencies: std::collections::BTreeMap::new() },
        )
        .unwrap();
    assert_eq!(wait(&manager, &job, &own), State::Succeeded);
    match manager.take(&job, &own).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Artifact(value)) => {
            assert_eq!(value["payload"], payload);
            assert_eq!(value["contract"], "scene-bundle");
            assert_eq!(value["sha256"], format!("{:x}", Sha256::digest(std::fs::read(path).unwrap())));
            assert!(value["summary"].as_str().unwrap().contains("explicit human review"));
            assert!(value.get("approved").is_none());
        }
        other => panic!("Unexpected artifact worker completion: {other:?}"),
    }
    assert_eq!(f.session.project, before);
    assert_eq!(std::fs::read(f.root.join("synthetic.assembly")).unwrap(), saved);
}
#[test]
fn scene_preview_and_fixed_import_complete_only_on_the_captured_candidate() {
    use assembly_engine::workflow::graph_artifacts;
    use std::{collections::BTreeMap, sync::atomic::AtomicBool};
    let mut f = fixture();
    f.session.execute("file.newSequence", json!({"name":"Scene target","width":1920,"height":1080,"fps":30,"video":1,"audio":1})).unwrap();
    f.session.execute("file.save", json!({})).unwrap();
    let path = f.root.join("scene-input.json");
    std::fs::write(&path,serde_json::to_vec(&json!({"version":1,"clock":"timeline","scenes":[{"id":"panel","start":0,"end":1,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":1,"source":{"format":"generated-test-fixture"},"layers":[{"key":"panel","name":"Fixture panel","kind":"rect","rect":[200,100],"position":[960,540],"fill":[0.2,0.3,0.6,1]}]}}]})).unwrap()).unwrap();
    let artifact = graph_artifacts::load(&f.session, &path, "scene-bundle", &BTreeMap::new(), &AtomicBool::new(false)).unwrap();
    let reviewed = graph_artifacts::review(&artifact, &json!({"approved":true,"artifact_sha256":artifact["sha256"]}), &AtomicBool::new(false)).unwrap();
    let binding = json!({"project_path":f.session.path,"sequence":f.session.state.active_sequence.unwrap().0,"project_revision":f.session.revision});
    let manager = JobManager::new();
    let own = owner(&f.session, 1);
    let native = f.session.project.clone();
    let revision = f.session.revision;
    let bytes = std::fs::read(f.root.join("synthetic.assembly")).unwrap();
    let planning = manager.start(&f.session, own.clone(), Task::ScenePlan { reviewed, binding }).unwrap();
    assert_eq!(wait(&manager, &planning, &own), State::Succeeded);
    let proposal = match manager.take(&planning, &own).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Artifact(value)) => value,
        other => panic!("Unexpected scene plan {other:?}"),
    };
    assert_eq!(proposal["kind"], "import-scenes");
    assert!(proposal["preview"].is_object());
    let applying = owner(&f.session, 2);
    let job = manager.start(&f.session, applying.clone(), Task::NativeContent { proposal: proposal.clone() }).unwrap();
    assert_eq!(wait(&manager, &job, &applying), State::Succeeded);
    match manager.take(&job, &applying).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Candidate { project, result, .. }) => {
            assert!(!project.podcast_graphics.is_empty());
            assert_eq!(result["operation"], "import-scenes");
        }
        other => panic!("Unexpected scene candidate {other:?}"),
    }
    assert_eq!(f.session.project, native);
    assert_eq!(f.session.revision, revision);
    assert_eq!(std::fs::read(f.root.join("synthetic.assembly")).unwrap(), bytes);
    // A new runtime owner after explicit reauthorization may use the same semantic
    // scene plan; the isolated candidate reconstructs the complete fresh T3 guard.
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("synthetic.assembly")})).unwrap();
    assert_ne!(reopened.assistant_session_id, f.session.assistant_session_id);
    let restart_owner = owner(&reopened, 3);
    let restarted = manager.start(&reopened, restart_owner.clone(), Task::NativeContent { proposal }).unwrap();
    assert_eq!(wait(&manager, &restarted, &restart_owner), State::Succeeded);
    assert!(
        matches!(manager.take(&restarted,&restart_owner).unwrap(),Some(Completion::Succeeded(JobOutput::Candidate{project,..})) if !project.podcast_graphics.is_empty())
    );
    assert!(reopened.project.podcast_graphics.is_empty());
    assert_eq!(std::fs::read(f.root.join("synthetic.assembly")).unwrap(), bytes);
}

#[test]
fn artifact_review_job_requires_explicit_digest_and_keeps_file_checks_on_worker() {
    use assembly_engine::workflow::graph_artifacts;
    use std::{collections::BTreeMap, sync::atomic::AtomicBool};
    let f = fixture();
    let path = f.root.join("review-input.json");
    std::fs::write(&path,serde_json::to_vec(&json!({"version":1,"clock":"timeline","scenes":[{"id":"panel","start":0,"end":1,"scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":1,"source":{"format":"generated-test-fixture"},"layers":[{"key":"panel","name":"Fixture panel","kind":"rect","rect":[200,100],"position":[960,540],"fill":[0.2,0.3,0.6,1]}]}}]})).unwrap()).unwrap();
    let artifact = graph_artifacts::load(&f.session, &path, "scene-bundle", &BTreeMap::new(), &AtomicBool::new(false)).unwrap();
    let manager = JobManager::new();
    let before = f.session.project.clone();
    let own = owner(&f.session, 1);
    let missing = manager.start(&f.session, own.clone(), Task::ReviewArtifact { artifact: artifact.clone(), decision: json!({}) }).unwrap();
    assert_eq!(wait(&manager, &missing, &own), State::Failed);
    assert!(matches!(manager.take(&missing, &own).unwrap(), Some(Completion::Failed(_))));
    let explicit = owner(&f.session, 2);
    let job = manager
        .start(
            &f.session,
            explicit.clone(),
            Task::ReviewArtifact { artifact: artifact.clone(), decision: json!({"approved":true,"artifact_sha256":artifact["sha256"]}) },
        )
        .unwrap();
    assert_eq!(wait(&manager, &job, &explicit), State::Succeeded);
    match manager.take(&job, &explicit).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Artifact(value)) => {
            assert_eq!(value["approved"], true);
            assert_eq!(value["artifact_sha256"], artifact["sha256"]);
        }
        other => panic!("Unexpected reviewed artifact {other:?}"),
    }
    assert_eq!(f.session.project, before);
}

#[test]
fn native_export_plan_and_encoding_are_worker_outputs_with_real_progress() {
    use assembly_engine::workflow::graph_export::ExportContext;
    let mut f = fixture();
    f.session.execute("file.newSequence", json!({"name":"Worker export","width":64,"height":64,"fps":30,"video":1,"audio":1})).unwrap();
    let generator = f.session.execute("file.newBarsAndTone", json!({"seconds":0.2,"width":64,"height":64})).unwrap();
    f.session.execute("timeline.place", json!({"item":generator["item"],"track":"V1","audioTrack":"A1","seconds":0})).unwrap();
    f.session.execute("file.save", json!({})).unwrap();
    let native = f.session.project.clone();
    let revision = f.session.revision;
    let saved = std::fs::read(f.root.join("synthetic.assembly")).unwrap();
    let manager = JobManager::new();
    let own = owner(&f.session, 1);
    let binding = json!({"project_path":f.session.path,"sequence":f.session.state.active_sequence.unwrap().0,"project_revision":revision});
    let plan = manager
        .start(&f.session, own.clone(), Task::ExportPlan { binding, settings: json!({"format":"wav","range":"custom","start_seconds":0,"end_seconds":0.1}) })
        .unwrap();
    assert_eq!(wait(&manager, &plan, &own), State::Succeeded);
    let proposal = match manager.take(&plan, &own).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Artifact(value)) => value,
        other => panic!("Unexpected export plan {other:?}"),
    };
    assert_eq!(proposal["kind"], "export-media");
    let ctx = ExportContext {
        output_dir: PathBuf::from(format!("{}.fcgraph-jobs", f.session.path.as_ref().unwrap())).join("worker-export"),
        input_id: "worker-export".into(),
    };
    let export_owner = owner(&f.session, 2);
    let exporting = manager.start(&f.session, export_owner.clone(), Task::Export { proposal, context: ctx }).unwrap();
    assert_eq!(wait(&manager, &exporting, &export_owner), State::Succeeded);
    assert_eq!(manager.poll(&exporting, &export_owner).unwrap().unwrap().progress, Some(1.0));
    match manager.take(&exporting, &export_owner).unwrap().unwrap() {
        Completion::Succeeded(JobOutput::Artifact(value)) => {
            assert_eq!(value["verified"], true);
            assert!(PathBuf::from(value["path"].as_str().unwrap()).is_file());
            assert_eq!(value["sha256"].as_str().unwrap().len(), 64);
        }
        other => panic!("Unexpected export output {other:?}"),
    }
    assert_eq!(f.session.project, native);
    assert_eq!(f.session.revision, revision);
    assert_eq!(std::fs::read(f.root.join("synthetic.assembly")).unwrap(), saved);
}
