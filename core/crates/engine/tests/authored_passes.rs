use assembly_engine::{FsServices, Services, Session};
use assembly_time::Tick;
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
        if p.ends_with(".fcauthored-workflow.json") {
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
fn definition() -> Value {
    json!({"version":1,"id":"northwind.cuts","name":"Northwind cuts","input":"episode","skills":{},"steps":[
        {"id":"source","capability":"episode.context","capability_version":"1","dependencies":[],"inputs":[],"outputs":{"context":"transcript-analysis"},"settings":{},"skills":[],"review":null},
        {"id":"suggest","capability":"cuts.suggest","capability_version":"1","dependencies":["source"],"inputs":[{"step":"source","output":"context","kind":"transcript-analysis"}],"outputs":{"suggestions":"cut-suggestions"},"settings":{"include_pacing":false,"max_duration_seconds":120},"skills":[],"review":null},
        {"id":"apply","capability":"cuts.apply","capability_version":"1","dependencies":["suggest"],"inputs":[{"step":"suggest","output":"suggestions","kind":"cut-suggestions"}],"outputs":{"result":"native-cut-result"},"settings":{},"skills":[],"review":"required"}],
        "outputs":{"edited_episode":{"step":"apply","output":"result","kind":"native-cut-result"}}})
}
fn fixture(title: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-passes-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":title,"title":title,"durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[
        {"id":"editorial","kind":"cut","start":2,"end":3,"label":"Repeat thought","source":"ai","status":"approved"},
        {"id":"second","kind":"cut","start":4,"end":4.5,"label":"Second repeat","source":"ai","status":"pending"},
        {"id":"third","kind":"cut","start":5,"end":5.5,"label":"Later repeat","source":"ai","status":"pending"}]});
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
    s.execute("workflow.authored", p).unwrap()
}
fn ok(s: &mut Session, p: Value) -> Value {
    let v = request(s, p);
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn inspect(s: &mut Session) -> Value {
    ok(s, json!({"op":"inspect"}))
}
fn start(s: &mut Session, d: Value) -> Value {
    let i = inspect(s);
    ok(s, json!({"op":"start","definition":d,"binding":i["binding"],"run_id":"run-test","expected_project_revision":i["project_revision"]}))["snapshot"].clone()
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = inspect(s);
    let snap = &i["snapshot"];
    let mut p = json!({"op":op,"run_id":snap["run_id"],"expected_run_revision":snap["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn success(v: Value) -> Value {
    assert_eq!(v["ok"], true, "{v}");
    v["snapshot"].clone()
}
fn decisions(first: &str) -> Value {
    json!({"editorial":first,"second":"skipped","third":"later"})
}
fn publish(s: &mut Session, d: Value, ids: Option<Value>) -> Value {
    let mut extra = json!({"decisions":d});
    if let Some(ids) = ids {
        extra["confirmed_cumulative_cut_ids"] = ids;
    }
    let reviewed = success(action(s, "review", extra));
    success(action(s, "apply", json!({"review_token":reviewed["review_token"]})))
}
fn original(s: &mut Session, source: Value) {
    s.execute("sequence.open", json!({"item":source})).unwrap();
}
#[test]
fn draft_restart_then_two_passes_preserve_source_versions_and_undo() {
    let mut f = fixture("saved passes");
    let initial = start(&mut f.session, definition());
    let source = initial["binding"]["sequence"].clone();
    let source_before = f.session.project.sequence(f.session.state.active_sequence.unwrap()).unwrap().clone();
    let saved = success(action(&mut f.session, "save_decisions", json!({"decisions":{"editorial":"approved","third":"later"}})));
    assert_eq!(saved["pass_number"], 1);
    assert_eq!(saved["decisions"]["third"], "later");
    f.session.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    f.session = reopened;
    let resumed = success(action(&mut f.session, "resume", json!({})));
    assert_eq!(resumed["decisions"], saved["decisions"]);
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":"draft"}))["error"]["code"], "review_required");
    let before_first = f.session.project.clone();
    let one = publish(&mut f.session, decisions("approved"), None);
    let first_id = one["intent"]["result"]["sequence"].as_u64().unwrap();
    let first = f.session.project.clone();
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before_first);
    f.session.redo().unwrap();
    assert_eq!(f.session.project, first);
    // A human edit to the earlier result is retained, not merged into pass two.
    f.session
        .edit("Manual earlier version", |p, state| {
            p.items.get_mut(&state.active_sequence.unwrap()).unwrap().name = "Manually named first result".into();
            Ok(())
        })
        .unwrap();
    let track = f.session.active_sequence().unwrap().audio_tracks[0].id;
    let original_volume = f.session.active_sequence().unwrap().audio_tracks[0].volume_db;
    f.session.execute("timeline.setTrack", json!({"track":track,"volumeDb":-3.0})).unwrap();
    assert_ne!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, original_volume);
    assert_eq!(f.session.active_sequence().unwrap().audio_tracks[0].volume_db, -3.0);
    let manual_first = serde_json::to_value(&f.session.project).unwrap()["items"][first_id.to_string()].clone();
    original(&mut f.session, source.clone());
    let two = success(action(&mut f.session, "next_pass", json!({})));
    assert_eq!(two["pass_number"], 2);
    assert_eq!(two["previous_removals"][0]["id"], "editorial");
    assert_eq!(two["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(two["decisions"]["third"], "later");
    let d = json!({"second":"approved","third":"later"});
    for extra in [json!({"decisions":d}), json!({"decisions":d,"confirmed_cumulative_cut_ids":["second"]})] {
        assert_eq!(action(&mut f.session, "review", extra)["ok"], false);
    }
    let before_second = f.session.project.clone();
    let completed = publish(&mut f.session, d, Some(json!(["editorial", "second"])));
    assert_eq!(f.session.active_sequence().unwrap().duration(), Tick::from_seconds_f64(4.5));
    let after_second = f.session.project.clone();
    assert_eq!(serde_json::to_value(&after_second).unwrap()["items"][first_id.to_string()], manual_first);
    assert_eq!(after_second.sequence(assembly_project::ItemId(source.as_u64().unwrap())).unwrap(), &source_before);
    assert_eq!(completed["history"].as_array().unwrap().len(), 1);
    assert_eq!(action(&mut f.session, "apply", json!({}))["error"]["code"], "already_applied");
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before_second);
    f.session.redo().unwrap();
    assert_eq!(f.session.project, after_second);
    f.session.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_eq!(inspect(&mut reopened)["snapshot"]["history"], completed["history"]);
}

#[test]
fn draft_updates_revoke_review_and_reject_stale_revisions_and_inputs() {
    let mut f = fixture("draft safety");
    let started = start(&mut f.session, definition());
    let reviewed = success(action(&mut f.session, "review", json!({"decisions":decisions("approved")})));
    let draft = success(action(&mut f.session, "save_decisions", json!({"decisions":{"editorial":"later"}})));
    assert!(draft["approval"].is_null());
    assert!(draft["review_token"].is_null());
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":reviewed["review_token"]}))["error"]["code"], "review_required");
    let native_revision = f.session.revision;
    let stale = request(
        &mut f.session,
        json!({"op":"save_decisions","run_id":"run-test","expected_run_revision":started["revision"],"expected_project_revision":native_revision,"decisions":{"third":"skipped"}}),
    );
    assert_eq!(stale["error"]["code"], "revision_conflict");
    let i = inspect(&mut f.session);
    f.session.execute("file.newBin", json!({"name":"Changed native"})).unwrap();
    assert_eq!(
        request(
            &mut f.session,
            json!({"op":"save_decisions","run_id":"run-test","expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"],"decisions":{"third":"skipped"}})
        )["ok"],
        false
    );
    assert_eq!(action(&mut f.session, "save_decisions", json!({"decisions":{"third":"skipped"}}))["ok"], false);
}

#[test]
fn later_pass_no_new_selection_and_changed_source_fail_closed() {
    let mut f = fixture("no replay");
    let started = start(&mut f.session, definition());
    publish(&mut f.session, decisions("approved"), None);
    original(&mut f.session, started["binding"]["sequence"].clone());
    success(action(&mut f.session, "next_pass", json!({})));
    let before = f.session.project.clone();
    let reviewed = action(&mut f.session, "review", json!({"decisions":{"second":"skipped","third":"later"},"confirmed_cumulative_cut_ids":["editorial"]}));
    if reviewed["ok"] == true {
        assert_eq!(action(&mut f.session, "apply", json!({"review_token":reviewed["snapshot"]["review_token"]}))["ok"], false);
    }
    assert_eq!(f.session.project, before);
    f.session
        .edit("Changed source transcript", |p, state| {
            let episode = p.podcast_episodes.get_mut(&state.active_sequence.unwrap()).unwrap();
            let raw = episode.documents["transcript.json"].replace("repeated", "different");
            episode.documents.insert("transcript.json".into(), raw.into());
            Ok(())
        })
        .unwrap();
    assert_eq!(action(&mut f.session, "resume", json!({}))["ok"], false);
}

#[test]
fn second_pass_publication_failure_reconciles_without_replay() {
    let mut f = fixture("interrupted passes");
    let started = start(&mut f.session, definition());
    publish(&mut f.session, decisions("approved"), None);
    original(&mut f.session, started["binding"]["sequence"].clone());
    success(action(&mut f.session, "next_pass", json!({})));
    let reviewed = success(action(
        &mut f.session,
        "review",
        json!({"decisions":{"second":"approved","third":"later"},"confirmed_cumulative_cut_ids":["editorial","second"]}),
    ));
    let before = f.session.project.clone();
    f.fail.store(1, Ordering::SeqCst);
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":reviewed["review_token"]}))["error"]["code"], "journal_io");
    assert_eq!(f.session.project, before);
    f.fail.store(2, Ordering::SeqCst);
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":reviewed["review_token"]}))["error"]["code"], "journal_io");
    let after = f.session.project.clone();
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":reviewed["review_token"]}))["error"]["code"], "uncertain_apply");
    let completed = success(action(&mut f.session, "reconcile", json!({})));
    assert_eq!(completed["history"].as_array().unwrap().len(), 1);
    assert_eq!(f.session.project, after);
}

#[test]
fn version_one_migrates_only_when_a_mutation_is_saved() {
    let mut f = fixture("legacy journal");
    start(&mut f.session, definition());
    success(action(&mut f.session, "review", json!({"decisions":decisions("approved")})));
    let path = f.root.join("episode.assembly.fcauthored-workflow.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old["version"] = json!(1);
    for name in ["pass_number", "history", "previous_removals"] {
        old.as_object_mut().unwrap().remove(name);
    }
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let snap = inspect(&mut f.session)["snapshot"].clone();
    assert_eq!(snap["pass_number"], 1);
    assert_eq!(snap["history"], json!([]));
    assert_eq!(snap["status"], "awaiting_review");
    assert!(snap["approval"].is_null());
    assert!(snap["review_token"].is_null());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    success(action(&mut f.session, "save_decisions", json!({"decisions":{"third":"later"}})));
    let new: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(new["version"], 2);
}

#[test]
fn corrupted_carry_cannot_authorize_an_unrecorded_removal() {
    let mut f = fixture("corrupt carry");
    let started = start(&mut f.session, definition());
    publish(&mut f.session, decisions("approved"), None);
    original(&mut f.session, started["binding"]["sequence"].clone());
    success(action(&mut f.session, "next_pass", json!({})));
    let path = f.root.join("episode.assembly.fcauthored-workflow.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["previous_removals"][0]["id"] = json!("unrecorded-removal");
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let before = f.session.project.clone();
    assert_eq!(request(&mut f.session, json!({"op":"inspect"}))["error"]["code"], "invalid_journal");
    assert_eq!(f.session.project, before);
}

#[test]
fn completed_result_scope_and_missing_result_fail_closed() {
    let mut f = fixture("completed scope");
    let started = start(&mut f.session, definition());
    publish(&mut f.session, decisions("approved"), None);
    f.session.execute("file.newBin", json!({"name":"Unrelated manual organization"})).unwrap();
    let unrelated = inspect(&mut f.session);
    assert_eq!(unrelated["snapshot"]["status"], "succeeded");
    assert_eq!(unrelated["snapshot"]["result_state"], "unchanged");
    let track = f.session.active_sequence().unwrap().audio_tracks[0].id;
    f.session.execute("timeline.setTrack", json!({"track":track,"volumeDb":-3.0})).unwrap();
    assert_eq!(inspect(&mut f.session)["snapshot"]["result_state"], "modified");
    f.session.undo().unwrap(); // manual level
    f.session.undo().unwrap(); // unrelated bin
    f.session.undo().unwrap(); // native publication
    original(&mut f.session, started["binding"]["sequence"].clone());
    let missing = inspect(&mut f.session);
    assert_eq!(missing["snapshot"]["result_state"], "missing");
    let before = f.session.project.clone();
    assert_eq!(action(&mut f.session, "next_pass", json!({}))["error"]["code"], "native_result_missing");
    assert_eq!(f.session.project, before);
}

#[test]
fn legacy_completed_receipt_needs_exact_evidence_to_start_another_pass() {
    for changed in [false, true] {
        let mut f = fixture("legacy completed");
        let started = start(&mut f.session, definition());
        publish(&mut f.session, decisions("approved"), None);
        let path = f.root.join("episode.assembly.fcauthored-workflow.json");
        let mut legacy: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        legacy["version"] = json!(1);
        legacy["intent"].as_object_mut().unwrap().remove("result_hash");
        for name in ["pass_number", "history", "previous_removals"] {
            legacy.as_object_mut().unwrap().remove(name);
        }
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        if changed {
            f.session.execute("file.newBin", json!({"name":"Unrelated but invalidates legacy whole-project evidence"})).unwrap();
        }
        original(&mut f.session, started["binding"]["sequence"].clone());
        let result = action(&mut f.session, "next_pass", json!({}));
        if changed {
            assert_eq!(result["error"]["code"], "native_result_changed");
            let unchanged: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(unchanged, legacy);
        } else {
            let migrated = success(result);
            assert_eq!(migrated["pass_number"], 2);
            assert!(migrated["history"][0]["intent"]["result_hash"].is_string());
            let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["version"], 2);
        }
    }
}
