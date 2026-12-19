use assembly_engine::workflow::skills::{LicenseStatus, SkillLicense, SkillMetadata, SkillPackage, SkillSource};
use assembly_engine::{FsServices, Services, Session};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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
    let root = std::env::temp_dir().join(format!("appa-authored-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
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
fn review(s: &mut Session) -> Value {
    let i = inspect(s);
    let decisions: BTreeMap<_, _> =
        i["snapshot"]["candidates"].as_array().unwrap().iter().map(|c| (c["id"].as_str().unwrap().to_owned(), "approved")).collect();
    let r = action(s, "review", json!({"decisions":decisions}));
    assert_eq!(r["ok"], true, "{r}");
    r["snapshot"]["review_token"].clone()
}
fn apply(s: &mut Session) -> Value {
    let token = review(s);
    action(s, "apply", json!({"review_token":token}))
}

#[test]
fn native_review_apply_undo_redo_save_reopen_and_duplicate_are_real() {
    let mut f = fixture("Northwind synthetic");
    let before = f.session.project.clone();
    let undo = f.session.history.undo.len();
    let snap = start(&mut f.session, definition());
    assert_eq!(snap["status"], "awaiting_review");
    assert_eq!(snap["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(f.session.project, before);
    let denied = action(&mut f.session, "apply", json!({"review_token":"invented"}));
    assert_eq!(denied["error"]["code"], "review_required");
    let result = apply(&mut f.session);
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(f.session.active_sequence().unwrap().duration(), Tick::from_seconds_f64(5.0));
    assert_eq!(f.session.history.undo.len(), undo + 1, "review and apply are exactly one Undo boundary");
    let applied = f.session.project.clone();
    assert_eq!(action(&mut f.session, "apply", json!({}))["error"]["code"], "already_applied");
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before);
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "stale");
    assert_eq!(action(&mut f.session, "reconcile", json!({}))["error"]["code"], "native_result_changed");
    f.session.redo().unwrap();
    assert_eq!(f.session.project, applied);
    f.session.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_native_eq(&reopened.project, &applied);
    assert_eq!(inspect(&mut reopened)["snapshot"]["status"], "succeeded");
    assert_eq!(action(&mut reopened, "resume", json!({}))["snapshot"]["status"], "succeeded");
}
#[test]
fn definition_errors_are_local_and_never_mutate_project() {
    let mut f = fixture("bad graphs");
    let before = f.session.project.clone();
    let cases = [
        ("unknown", "steps.suggest.capability"),
        ("type", "steps.suggest.inputs.0"),
        ("ref", "steps.suggest.dependencies"),
        ("cycle", "steps"),
        ("no-review", "steps.apply.review"),
        ("setting", "steps.suggest.settings"),
        ("field", "steps.suggest.shell"),
    ];
    for (case, field) in cases {
        let mut d = definition();
        match case {
            "unknown" => d["steps"][1]["capability"] = json!("shell.exec"),
            "type" => d["steps"][1]["inputs"][0]["kind"] = json!("image"),
            "ref" => d["steps"][1]["dependencies"] = json!(["missing"]),
            "cycle" => d["steps"][0]["dependencies"] = json!(["apply"]),
            "no-review" => d["steps"][2]["review"] = Value::Null,
            "setting" => d["steps"][1]["settings"]["exec"] = json!("no"),
            _ => d["steps"][1]["shell"] = json!("no"),
        }
        let v = ok(&mut f.session, json!({"op":"validate","definition":d}));
        assert_eq!(v["valid"], false, "{case}");
        assert_eq!(v["errors"][0]["field"], field);
    }
    assert_eq!(f.session.project, before);
}
#[test]
fn hand_edited_definition_and_second_explicit_input_work() {
    let mut a = fixture("first episode");
    let mut b = fixture("second episode");
    let mut d = definition();
    d["steps"][1]["settings"]["include_pacing"] = json!(true);
    let sa = start(&mut a.session, d.clone());
    let sb = start(&mut b.session, d);
    assert_ne!(sa["binding"]["episode_id"], sb["binding"]["episode_id"]);
    assert_eq!(sa["candidates"].as_array().unwrap().len(), sb["candidates"].as_array().unwrap().len());
    assert!(sa["candidates"].as_array().unwrap().len() >= 2);
    assert_eq!(apply(&mut b.session)["ok"], true);
}
#[test]
fn stale_approval_settings_changes_and_cancel_do_not_apply() {
    let mut f = fixture("stale");
    start(&mut f.session, definition());
    let token = review(&mut f.session);
    f.session.execute("file.newBin", json!({"name":"Manual work"})).unwrap();
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":token}))["error"]["code"], "stale_inputs");
    let r = action(&mut f.session, "resume", json!({}));
    assert_eq!(r["ok"], true, "{r}");
    let token = review(&mut f.session);
    let mut d = definition();
    d["steps"][1]["settings"]["max_duration_seconds"] = json!(0.5);
    let r = action(&mut f.session, "configure", json!({"definition":d}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["snapshot"]["run"]["states"]["source"]["attempt"], 2, "native change reran context once, configure preserves it");
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":token}))["error"]["code"], "review_required");
    assert_eq!(action(&mut f.session, "cancel", json!({}))["snapshot"]["status"], "cancelled");
    assert_eq!(action(&mut f.session, "review", json!({"decisions":{}}))["error"]["code"], "cancelled");
}
#[test]
fn journal_failure_before_native_apply_preserves_project() {
    let mut f = fixture("before failure");
    start(&mut f.session, definition());
    let token = review(&mut f.session);
    let before = f.session.project.clone();
    f.fail.store(1, Ordering::SeqCst);
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":token}))["error"]["code"], "journal_io");
    assert_eq!(f.session.project, before);
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "approved");
}
#[test]
fn journal_failure_after_native_apply_is_uncertain_and_reconciles_without_replay() {
    let mut f = fixture("after failure");
    start(&mut f.session, definition());
    let token = review(&mut f.session);
    f.fail.store(2, Ordering::SeqCst);
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":token}))["error"]["code"], "journal_io");
    let after = f.session.project.clone();
    let count = f.session.history.undo.len();
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "uncertain");
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":token}))["error"]["code"], "uncertain_apply");
    // Reopening a SAVED native result recovers despite missing success journal.
    f.session.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_eq!(action(&mut reopened, "reconcile", json!({}))["snapshot"]["status"], "succeeded");
    assert_native_eq(&reopened.project, &after);
    assert_eq!(f.session.history.undo.len(), count);
}
#[test]
fn lost_unsaved_apply_requires_reconciliation_and_fresh_review() {
    let mut f = fixture("unsaved failure");
    start(&mut f.session, definition());
    let token = review(&mut f.session);
    f.fail.store(2, Ordering::SeqCst);
    action(&mut f.session, "apply", json!({"review_token":token}));
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("episode.assembly")})).unwrap();
    assert_eq!(action(&mut reopened, "resume", json!({}))["snapshot"]["status"], "uncertain");
    assert_eq!(action(&mut reopened, "reconcile", json!({}))["snapshot"]["status"], "awaiting_review");
    assert_eq!(action(&mut reopened, "apply", json!({"review_token":token}))["error"]["code"], "review_required");
    assert_eq!(apply(&mut reopened)["ok"], true);
}
#[test]
fn divergent_uncertain_state_cannot_be_claimed_applied_or_retried() {
    let mut f = fixture("diverged");
    start(&mut f.session, definition());
    let token = review(&mut f.session);
    f.fail.store(2, Ordering::SeqCst);
    action(&mut f.session, "apply", json!({"review_token":token}));
    f.session.execute("file.newBin", json!({"name":"Human change"})).unwrap();
    let before = f.session.project.clone();
    assert_eq!(action(&mut f.session, "reconcile", json!({}))["error"]["code"], "uncertain_apply");
    assert_eq!(action(&mut f.session, "resume", json!({}))["snapshot"]["status"], "uncertain");
    assert_eq!(f.session.project, before);
}
#[test]
fn skills_are_hashed_instructions_and_missing_capabilities_block() {
    let package = SkillPackage::from_text(
        SkillMetadata {
            id: "review-guidance".into(),
            name: "Review guidance".into(),
            description: "Read around each cut".into(),
            source: SkillSource::Local { path: "fixture".into() },
            input_tags: vec!["transcript".into()],
            goal_tags: vec![],
            required_capabilities: vec!["cuts.suggest".into()],
            optional_capabilities: vec!["external.audio".into()],
            output_kinds: vec![],
            license: SkillLicense { status: LicenseStatus::Declared, identifier: Some("MIT".into()), evidence: vec![] },
            references: vec![],
        },
        BTreeMap::from([("SKILL.md".into(), "Review the argument before approving a cut. No executable instructions.".into())]),
    )
    .unwrap();
    let mut d = definition();
    d["skills"]["review-guidance"] = json!(package);
    d["steps"][1]["skills"] = json!(["review-guidance"]);
    let mut f = fixture("skills");
    let snap = start(&mut f.session, d.clone());
    assert_eq!(snap["skill_omissions"].as_array().unwrap().len(), 1);
    assert_eq!(snap["definition"]["skills"]["review-guidance"]["files"]["SKILL.md"], package.files["SKILL.md"]);
    d["skills"]["review-guidance"]["files"]["SKILL.md"] = json!("Changed after signing");
    assert_eq!(ok(&mut f.session, json!({"op":"validate","definition":d}))["valid"], false);
}
#[test]
fn embedded_input_change_revokes_review_and_resume_rebinds_hashes() {
    let mut f = fixture("input change");
    let before = start(&mut f.session, definition());
    let token = review(&mut f.session);
    let seq = f.session.state.active_sequence.unwrap();
    f.session
        .edit("Correct transcript", |p, _| {
            let episode = p.podcast_episodes.get_mut(&seq).unwrap();
            let raw = episode.documents["transcript.json"].replace("repeated", "corrected");
            episode.documents.insert("transcript.json".into(), raw.into());
            Ok(())
        })
        .unwrap();
    assert_eq!(action(&mut f.session, "apply", json!({"review_token":token}))["error"]["code"], "stale_inputs");
    let resumed = action(&mut f.session, "resume", json!({}));
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert_ne!(before["binding"]["transcript_sha256"], resumed["snapshot"]["binding"]["transcript_sha256"]);
    assert_eq!(resumed["snapshot"]["review_token"], Value::Null);
    assert_eq!(resumed["snapshot"]["candidates"][0]["transcript"], "corrected");
}
#[test]
fn outdated_panel_revision_cannot_overwrite_new_review() {
    let mut f = fixture("revision conflict");
    let started = start(&mut f.session, definition());
    review(&mut f.session);
    let r = request(&mut f.session, json!({"op":"cancel","run_id":"run-test","expected_run_revision":started["revision"]}));
    assert_eq!(r["error"]["code"], "revision_conflict");
    assert_eq!(inspect(&mut f.session)["snapshot"]["status"], "approved");
}
#[test]
fn native_validation_failure_is_atomic_and_does_not_start_an_apply_intent() {
    let mut f = fixture("locked source");
    f.session
        .edit("Lock source", |p, state| {
            p.sequence_mut(state.active_sequence.unwrap()).unwrap().audio_tracks[0].locked = true;
            Ok(())
        })
        .unwrap();
    start(&mut f.session, definition());
    let before = f.session.project.clone();
    let result = apply(&mut f.session);
    assert_eq!(result["error"]["code"], "native_rejected");
    assert_eq!(f.session.project, before);
    assert_eq!(inspect(&mut f.session)["snapshot"]["intent"], Value::Null);
}

fn assert_native_eq(a: &assembly_project::Project, b: &assembly_project::Project) {
    let mut a = a.clone();
    let mut b = b.clone();
    a.last_active_sequence = None;
    b.last_active_sequence = None;
    assert_eq!(a, b);
}

#[test]
fn configuration_preview_is_read_only_and_reversal_requires_fresh_review() {
    let mut f = fixture("configuration preview");
    let original = definition();
    start(&mut f.session, original.clone());
    let token = review(&mut f.session);
    let before = inspect(&mut f.session);
    let native = f.session.project.clone();
    let revision = f.session.revision;
    let journal = f.root.join("episode.assembly.fcauthored-workflow.json");
    let bytes = std::fs::read(&journal).unwrap();
    let lock = f.root.join("episode.assembly.fcauthored-workflow.json.lock");
    // Preview is allowed while a writer holds the lock; it never creates or replaces it.
    std::fs::write(&lock, b"preview must not touch this lock").unwrap();
    let mut proposed = original.clone();
    proposed["name"] = json!("Preview settings");
    proposed["steps"][1]["settings"]["include_pacing"] = json!(true);
    let preview = action(&mut f.session, "preview_configure", json!({"definition":proposed}));
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["snapshot"], before["snapshot"]);
    assert_eq!(preview["preview"]["before_definition"], original);
    assert_eq!(preview["preview"]["after_definition"], proposed);
    assert_eq!(preview["preview"]["invalidated_steps"], json!(["suggest", "apply"]));
    assert_eq!(preview["preview"]["review_invalidated"], true);
    assert_eq!(preview["preview"]["changes"][0]["field"], "name");
    assert_eq!(preview["preview"]["changes"][1]["field"], "steps.suggest.settings");
    assert_eq!(std::fs::read(&journal).unwrap(), bytes);
    assert_eq!(std::fs::read(&lock).unwrap(), b"preview must not touch this lock");
    assert_eq!(f.session.project, native);
    assert_eq!(f.session.revision, revision);
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(action(&mut f.session, "configure", json!({"definition":proposed}))["ok"], true);
    let changed_token = review(&mut f.session);
    let reversed = action(&mut f.session, "configure", json!({"definition":original}));
    assert_eq!(reversed["snapshot"]["status"], "awaiting_review");
    assert_eq!(reversed["snapshot"]["review_token"], Value::Null);
    for old_token in [token, changed_token] {
        assert_eq!(action(&mut f.session, "apply", json!({"review_token":old_token}))["error"]["code"], "review_required");
    }
    assert_eq!(f.session.project, native);
    let catalog = inspect(&mut f.session);
    let schema = &catalog["capabilities"][1]["settings_schema"];
    assert_eq!(schema["required"], json!(["include_pacing", "max_duration_seconds"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["max_duration_seconds"]["minimum"], 0.001);
    assert_eq!(schema["properties"]["max_duration_seconds"]["maximum"], 43200.0);
}

#[test]
fn configuration_preview_uses_the_same_guards_as_configure() {
    let mut f = fixture("preview guards");
    let d = definition();
    start(&mut f.session, d.clone());
    let mut invalid = d.clone();
    invalid["steps"][2]["review"] = json!("optional");
    let mut graph = d.clone();
    graph["id"] = json!("different-process");
    for (definition, expected) in [(invalid, "review_required"), (graph, "graph_changed")] {
        for op in ["preview_configure", "configure"] {
            assert_eq!(action(&mut f.session, op, json!({"definition":definition}))["error"]["code"], expected);
        }
    }
    let stale_revision = inspect(&mut f.session)["snapshot"]["revision"].clone();
    review(&mut f.session);
    let outdated = request(&mut f.session, json!({"op":"preview_configure","run_id":"run-test","expected_run_revision":stale_revision,"definition":d}));
    assert_eq!(outdated["error"]["code"], "revision_conflict");
    f.session.execute("file.newBin", json!({"name":"Manual change"})).unwrap();
    for op in ["preview_configure", "configure"] {
        assert_eq!(action(&mut f.session, op, json!({"definition":d}))["error"]["code"], "stale_inputs");
    }
    action(&mut f.session, "resume", json!({}));
    action(&mut f.session, "cancel", json!({}));
    for op in ["preview_configure", "configure"] {
        assert_eq!(action(&mut f.session, op, json!({"definition":d}))["error"]["code"], "cancelled");
    }
    action(&mut f.session, "resume", json!({}));
    let token = review(&mut f.session);
    f.fail.store(2, Ordering::SeqCst);
    action(&mut f.session, "apply", json!({"review_token":token}));
    for op in ["preview_configure", "configure"] {
        assert_eq!(action(&mut f.session, op, json!({"definition":d}))["error"]["code"], "uncertain_apply");
    }
    action(&mut f.session, "reconcile", json!({}));
    for op in ["preview_configure", "configure"] {
        assert_eq!(action(&mut f.session, op, json!({"definition":d}))["error"]["code"], "already_applied");
    }
}
