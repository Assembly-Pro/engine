use super::super::execution::{Artifact, StepState};
use super::*;
use crate::Job;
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
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("appa-deliverables-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&root).unwrap();
        let mut session = Session::default();
        session.execute("file.newSequence", json!({"name":"Podcast","fps":30})).unwrap();
        session.execute("captions.add", json!({"seconds":0,"durationSeconds":2,"text":"Synthetic editorial content"})).unwrap();
        session.path = Some(root.join("episode.assembly").to_string_lossy().into_owned());
        assert!(session.active_sequence().unwrap().duration().0 > 0);
        Self { root, session }
    }
    fn request(&self) -> Value {
        json!({"op":"export_selected","request_id":"explicit-confirmation-1","confirmed":true,
            "expected_session_id":self.session.assistant_session_id,
            "expected_project_path":self.session.path,"expected_project_epoch":self.session.assistant_project_epoch,
            "expected_project_revision":self.session.revision,"selections":[{
            "deliverable_id":format!("sequence:{}",self.session.state.active_sequence.unwrap().0),
            "preset":"Waveform Audio 48 kHz 16-bit","path":self.root.join("selected.wav")} ]})
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Observable native job, with no thread, codec, destination file or renderer.
fn fake_export(session: &mut Session, params: &Value) -> std::result::Result<Value, String> {
    assert_eq!(params["wait"], false);
    assert_eq!(params["range"], "entire");
    let id = session.jobs.len() as u64 + 1;
    session.jobs.push(Job { id, label: "Injected export".into(), progress: Arc::default(), result: Arc::default() });
    Ok(json!({"job":id,"path":params["path"]}))
}

#[test]
fn enumeration_lists_existing_nonempty_sequences_and_changes_nothing() {
    let mut f = Fixture::new();
    f.session.execute("file.newSequence", json!({"name":"Unbuilt teaser"})).unwrap();
    let project = f.session.project.clone();
    let revision = f.session.revision;
    let journal = f.session.journal.len();
    let out = execute(&mut f.session, &json!({}), None, "deliverables").unwrap();
    assert_eq!(out["deliverables"].as_array().unwrap().len(), 1);
    assert_eq!(out["deliverables"][0]["label"], "Podcast");
    assert!(out["artifacts"].as_array().unwrap().is_empty());
    assert_eq!(out["project_epoch"], f.session.assistant_project_epoch);
    assert_eq!(f.session.project, project);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.journal.len(), journal);
    assert!(f.session.jobs.is_empty());
}

#[test]
fn missing_confirmation_and_cancel_never_dispatch_or_reserve_a_request() {
    let mut f = Fixture::new();
    for patch in [json!({"confirmed":false}), json!({"confirmed":null}), json!({"confirmed":"true"}), json!({"cancelled":true})] {
        let mut request = f.request();
        request.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        let out = export_with(&mut f.session, &request, &mut |_, _| panic!("No export authorized")).unwrap();
        assert_eq!(out["started"], false);
        assert!(f.session.assistant_exports.receipts.is_empty());
        assert!(f.session.jobs.is_empty());
    }
    // Cancel did not consume the later explicit confirmation.
    let request = f.request();
    assert_eq!(export_with(&mut f.session, &request, &mut fake_export).unwrap()["jobs"].as_array().unwrap().len(), 1);
    assert!(!f.root.join("selected.wav").exists());
}

#[test]
fn confirmed_selection_dispatches_native_job_once_and_duplicate_refreshes_actual_state() {
    let mut f = Fixture::new();
    let request = f.request();
    let project = f.session.project.clone();
    let first = export_with(&mut f.session, &request, &mut fake_export).unwrap();
    assert_eq!(first["started"], true);
    assert_eq!(first["dispatch_complete"], true);
    assert_eq!(first["navigation"], "export");
    assert_eq!(first["jobs"][0]["job"], 1);
    assert_eq!(first["jobs"][0]["path"], json!(std::fs::canonicalize(&f.root).unwrap().join("selected.wav")));
    *f.session.jobs[0].progress.status.lock().unwrap() = "Observable progress".into();
    // Timeline changes after a confirmation do not turn that same confirmation into another export.
    f.session.revision += 1;
    let repeat = export_with(&mut f.session, &request, &mut |_, _| panic!("Duplicate dispatch")).unwrap();
    assert_eq!(repeat["duplicate"], true);
    assert_eq!(repeat["jobs"][0]["job"], 1);
    assert_eq!(repeat["jobs"][0]["state"]["status"], "Observable progress");
    assert_eq!(f.session.jobs.len(), 1);
    assert_eq!(f.session.project, project);
    assert!(!f.root.join("selected.wav").exists());
}

#[test]
fn another_confirmation_cannot_dispatch_to_an_active_jobs_unwritten_destination() {
    let mut f = Fixture::new();
    let request = f.request();
    export_with(&mut f.session, &request, &mut fake_export).unwrap();
    assert!(!f.root.join("selected.wav").exists());
    let mut another = request;
    another["request_id"] = "different-confirmation".into();
    assert_eq!(export_with(&mut f.session, &another, &mut |_, _| panic!("Destination already encoding")).unwrap_err().code, "destination_conflict");
    assert_eq!(f.session.jobs.len(), 1);
    // Reopening refreshes context but must not forget a native job still using this destination.
    f.session.assistant_project_epoch += 1;
    another = f.request();
    another["request_id"] = "confirmation-after-reopen".into();
    assert_eq!(export_with(&mut f.session, &another, &mut |_, _| panic!("Old job still owns destination")).unwrap_err().code, "destination_conflict");
    // A completed failed encoder owns no unfinished job or file; a fresh confirmation may retry.
    *f.session.jobs[0].result.lock().unwrap() = Some(Err("Injected job stopped".into()));
    let out = export_with(&mut f.session, &another, &mut fake_export).unwrap();
    assert_eq!(out["jobs"][0]["job"], 2);
    assert_eq!(f.session.jobs.len(), 2);
    assert!(!f.root.join("selected.wav").exists());
}

#[test]
fn stale_context_and_changed_duplicate_payload_are_rejected() {
    let mut f = Fixture::new();
    let request = f.request();
    for field in ["expected_session_id", "expected_project_path", "expected_project_epoch", "expected_project_revision"] {
        let mut stale = request.clone();
        stale[field] = json!("wrong context");
        assert_eq!(export_with(&mut f.session, &stale, &mut |_, _| panic!("Stale export")).unwrap_err().code, "stale_project");
    }
    export_with(&mut f.session, &request, &mut fake_export).unwrap();
    let mut changed = request.clone();
    changed["selections"][0]["path"] = json!(f.root.join("different.wav"));
    assert_eq!(export_with(&mut f.session, &changed, &mut fake_export).unwrap_err().code, "request_conflict");
    f.session.assistant_project_epoch += 1;
    assert_eq!(export_with(&mut f.session, &request, &mut fake_export).unwrap_err().code, "stale_project");
    assert_eq!(f.session.jobs.len(), 1);
}

#[test]
fn missing_preset_destination_and_nonexistent_outputs_do_not_dispatch() {
    let mut f = Fixture::new();
    let original = f.request();
    for patch in [
        json!({"preset":null}),
        json!({"preset":"No such preset"}),
        json!({"path":null}),
        json!({"path":"relative.wav"}),
        json!({"path":f.root.join("missing-dir/out.wav")}),
        json!({"path":f.root.join("wrong.mp4")}),
        json!({"path":f.root.join("../escape.wav")}),
        json!({"deliverable_id":"sequence:999999"}),
        json!({"deliverable_id":"suggestion:teaser"}),
        json!({"deliverable_id":"sequence:0001"}),
        json!({"range":"custom"}),
    ] {
        let mut request = original.clone();
        request["selections"][0].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert!(export_with(&mut f.session, &request, &mut |_, _| panic!("Invalid selection dispatched")).is_err(), "{request}");
        assert!(f.session.assistant_exports.receipts.is_empty());
    }
    std::fs::write(f.root.join("selected.wav"), b"existing user file").unwrap();
    assert_eq!(export_with(&mut f.session, &original, &mut fake_export).unwrap_err().code, "destination_exists");
    assert_eq!(std::fs::read(f.root.join("selected.wav")).unwrap(), b"existing user file");
    assert!(f.session.jobs.is_empty());
}

#[test]
fn all_rows_are_validated_before_dispatch_and_duplicate_rows_fail() {
    let mut f = Fixture::new();
    let mut request = f.request();
    let mut row = request["selections"][0].clone();
    row["path"] = json!(f.root.join("second.wav"));
    request["selections"].as_array_mut().unwrap().push(row);
    assert_eq!(export_with(&mut f.session, &request, &mut |_, _| panic!("Duplicate row dispatched")).unwrap_err().code, "invalid_selection");
    request["selections"][1]["deliverable_id"] = "sequence:999999".into();
    assert_eq!(export_with(&mut f.session, &request, &mut |_, _| panic!("Partially validated dispatch")).unwrap_err().code, "missing_deliverable");
    assert!(f.session.jobs.is_empty());
}

#[test]
fn native_dispatch_failure_is_honest_and_same_confirmation_does_not_retry() {
    let mut f = Fixture::new();
    let request = f.request();
    let out = export_with(&mut f.session, &request, &mut |_, _| Err("Relink missing camera".into())).unwrap();
    assert_eq!(out["started"], false);
    assert_eq!(out["errors"][0]["message"], "Relink missing camera");
    assert!(out["navigation"].is_null());
    let repeat = export_with(&mut f.session, &request, &mut |_, _| panic!("Retry needs fresh explicit confirmation")).unwrap();
    assert_eq!(repeat["duplicate"], true);
    assert_eq!(repeat["errors"], out["errors"]);
    // A dispatcher returning an invented job must not become a running-export claim.
    let mut another = request;
    another["request_id"] = "new-confirmation".into();
    let out = export_with(&mut f.session, &another, &mut |_, p| Ok(json!({"job":999,"path":p["path"]}))).unwrap();
    assert_eq!(out["started"], false);
    assert_eq!(out["errors"].as_array().unwrap().len(), 1);
}

#[test]
fn artifact_enumeration_requires_succeeded_saved_outputs_with_matching_actual_bytes() {
    let f = Fixture::new();
    let path = f.root.join("thumbnail.png");
    std::fs::write(&path, b"synthetic saved output").unwrap();
    let mut snapshot: Snapshot = serde_json::from_value(json!({
        "version":1,"run_id":"completed-run","revision":1,"project_path":f.session.path,
        "graph":{"format":"appa.workflow-graph","version":1,"id":"test","name":"Test","nodes":[],"edges":[],"outputs":[]},
        "run":{"version":1,"run_id":"completed-run","plan":{"project_id":"test","steps":[]},"states":{},"cancelled":false},
        "baseline_hash":"test","authorizations":{},"intents":{}
    }))
    .unwrap();
    let sha256 = super::super::graph_content::hash_file(&path, &AtomicBool::new(false)).unwrap();
    let artifact = Artifact::new("native-edit-result".into(), json!({"operation":"still-save","path":path,"bytes":22,"sha256":sha256})).unwrap();
    let media = Artifact::new("export-artifact".into(), json!({"verified":true,"path":path,"byte_length":22,"sha256":sha256})).unwrap();
    let unhashed = Artifact::new("native-edit-result".into(), json!({"operation":"still-save","path":path,"bytes":22})).unwrap();
    snapshot.run.states.insert(
        "thumbnail".into(),
        StepState {
            status: Status::Succeeded,
            results: BTreeMap::from([("result".into(), artifact), ("media".into(), media), ("unhashed".into(), unhashed)]),
            ..Default::default()
        },
    );
    let out = deliverables(&f.session, Some(&snapshot)).unwrap();
    assert_eq!(out["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(out["artifacts"][0]["availability"], "already_saved");
    assert_eq!(out["artifacts"][0]["can_export"], false);
    snapshot.run.states.get_mut("thumbnail").unwrap().status = Status::Preparing;
    assert!(deliverables(&f.session, Some(&snapshot)).unwrap()["artifacts"].as_array().unwrap().is_empty());
    snapshot.run.states.get_mut("thumbnail").unwrap().status = Status::Succeeded;
    std::fs::write(&path, vec![b'x'; 22]).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 22);
    assert!(deliverables(&f.session, Some(&snapshot)).unwrap()["artifacts"].as_array().unwrap().is_empty(), "Same-size replacement is not the saved output");
    std::fs::write(&path, b"changed").unwrap();
    assert!(deliverables(&f.session, Some(&snapshot)).unwrap()["artifacts"].as_array().unwrap().is_empty());
    std::fs::remove_file(&path).unwrap();
    assert!(deliverables(&f.session, Some(&snapshot)).unwrap()["artifacts"].as_array().unwrap().is_empty());
}
