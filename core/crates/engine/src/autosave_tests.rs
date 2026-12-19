//! Preferences, auto-save ring and crash recovery through the command interface.

use super::*;
use serde_json::json;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("fc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let t0 = std::time::Instant::now();
    while !f() {
        assert!(t0.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for {what}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn start(s: &mut Session, data: &std::path::Path) {
    let mut cfg = autosave::AutosaveConfig::new(data);
    cfg.journal_debounce = std::time::Duration::from_millis(20);
    s.start_autosave(cfg).unwrap();
}

fn journaled(s: &mut Session) -> u64 {
    s.poll_persistence();
    s.persistence.as_ref().unwrap().status.journaled_revision
}

#[test]
fn preferences_get_set_and_persist() {
    let d = temp_dir("prefs");
    let mut s = Session::default();
    start(&mut s, &d);
    assert_eq!(s.execute("prefs.get", json!({"key": "autoSave.intervalMinutes"})).unwrap(), json!(5));
    assert_eq!(s.execute("prefs.get", json!({"key": "autoSave.maxVersions"})).unwrap(), json!(20));
    s.execute("prefs.set", json!({"key": "autoSave.intervalMinutes", "value": 12.0})).unwrap();
    s.execute("prefs.set", json!({"values": {"autoSave.maxVersions": 5000, "autoSave.saveCurrentProject": true}})).unwrap();
    assert_eq!(s.prefs.auto_save.interval_minutes, 12);
    assert_eq!(s.prefs.auto_save.max_versions, 1000, "clamped");
    assert!(s.execute("prefs.set", json!({"key": "autoSave.nope", "value": 1})).is_err());
    assert!(s.execute("prefs.set", json!({"key": "autoSave.enabled", "value": "yes"})).is_err());
    let keys = s.execute("prefs.get", json!({})).unwrap()["keys"].clone();
    assert!(keys.as_array().unwrap().iter().any(|k| k == "autoSave.recoveryJournal"));
    s.shutdown();
    let mut t = Session::default();
    start(&mut t, &d);
    assert_eq!(t.prefs.auto_save.interval_minutes, 12);
    assert!(t.prefs.auto_save.save_current_project);
    t.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn failed_preference_write_preserves_live_settings_and_recovery_until_retry() {
    let d = temp_dir("prefs-write-failure");
    let project_path = d.join("project.assembly").to_string_lossy().to_string();
    let mut s = demo();
    start(&mut s, &d);
    s.execute("prefs.set", json!({"key": "autoSave.intervalMinutes", "value": 6})).unwrap();
    s.execute("file.saveAs", json!({"path": project_path})).unwrap();
    s.execute("sequence.addEdit", json!({"seconds": 1.5})).unwrap();
    let revision = s.revision;
    wait_for("recovery snapshot", || journaled(&mut s) == revision);
    let snapshot = s.persistence.as_ref().unwrap().session_dir.join("snapshot.assembly");
    let snapshot_bytes = std::fs::read(&snapshot).unwrap();

    let before = s.prefs.clone();
    let before_proxies = s.media.use_proxies();
    let prefs_path = d.join("preferences.json");
    let prefs_bytes = std::fs::read(&prefs_path).unwrap();
    let held = d.join("preferences-held.json");
    std::fs::rename(&prefs_path, &held).unwrap();
    std::fs::create_dir_all(prefs_path.join("keep")).unwrap();
    let mut next = before.clone();
    next.media.enable_proxies = !before_proxies;
    next.auto_save.recovery_journal = false;
    next.auto_save.interval_minutes = 7;

    assert!(s.set_prefs(next.clone()).is_err());
    s.persistence.as_ref().unwrap().flush();
    assert_eq!(s.prefs, before, "failed write changed live preferences");
    assert_eq!(s.media.use_proxies(), before_proxies, "failed write changed proxy use");
    assert_eq!(std::fs::read(&held).unwrap(), prefs_bytes, "failed write changed saved preferences");
    assert_eq!(std::fs::read(&snapshot).unwrap(), snapshot_bytes, "failed write removed recovery data");
    assert!(prefs_path.join("keep").exists());

    std::fs::remove_dir_all(&prefs_path).unwrap();
    std::fs::rename(&held, &prefs_path).unwrap();
    s.set_prefs(next.clone()).unwrap();
    assert_eq!(s.prefs, next);
    assert_eq!(s.media.use_proxies(), next.media.enable_proxies);
    let saved: autosave::Preferences = serde_json::from_slice(&std::fs::read(&prefs_path).unwrap()).unwrap();
    assert_eq!(saved, next);
    wait_for("journal removed after successful preference change", || !snapshot.exists());
    s.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn crash_recovery_end_to_end() {
    let d = temp_dir("recover");
    let proj = d.join("film.assembly").to_string_lossy().to_string();
    // Session A: saved project, then unsaved edits, then a crash.
    let mut a = demo();
    start(&mut a, &d);
    a.execute("file.saveAs", json!({"path": proj})).unwrap();
    a.execute("sequence.addEdit", json!({"seconds": 1.5})).unwrap();
    a.execute("sequence.addEdit", json!({"seconds": 2.5})).unwrap();
    let rev = a.revision;
    wait_for("journal", || journaled(&mut a) == rev);
    let st = a.execute("file.autoSaveStatus", json!({})).unwrap();
    assert!(st["status"]["lastBytes"].as_u64().unwrap() > 1000, "{st}");
    let edited = (*a.project).clone();
    // Session B starts while A is alive: A's journal is not stale.
    let mut b = Session::default();
    start(&mut b, &d);
    assert!(b.recovery_candidates().is_empty(), "a live session's journal is never offered");
    b.shutdown();
    a.persistence.take().unwrap().simulate_crash();

    // Session C: next launch.
    let mut c = Session::default();
    start(&mut c, &d);
    assert_eq!(c.recovery_candidates().len(), 1);
    let list = c.execute("file.recoveryList", json!({})).unwrap();
    assert_eq!(list[0]["projectName"], "film", "named after the file it was saved as");
    assert_eq!(list[0]["projectPath"], proj.as_str());
    assert_eq!(list[0]["cleanExit"], false);
    assert_eq!(list[0]["savedAt"].as_str().unwrap().len(), 19);
    c.execute("file.recover", json!({})).unwrap();
    assert_eq!(*c.project, edited);
    assert!(c.is_dirty(), "recovered changes are unsaved");
    assert_eq!(c.path.as_deref(), Some(proj.as_str()));
    assert!(c.recovery_candidates().is_empty());
    assert!(!c.is_enabled("file.recover"));
    // The recovered state is already in C's own journal (a crash now loses nothing).
    assert_eq!(journaled(&mut c), c.revision);
    c.execute("file.save", json!({})).unwrap();
    wait_for("journal cleared", || {
        c.poll_persistence();
        !c.persistence.as_ref().unwrap().session_dir.join("snapshot.assembly").exists()
    });
    let session_dir = c.persistence.as_ref().unwrap().session_dir.clone();
    c.shutdown();
    assert!(!session_dir.exists(), "clean exit with nothing unsaved removes the journal");
    let mut e = Session::default();
    start(&mut e, &d);
    assert!(e.recovery_candidates().is_empty());
    e.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn recovery_and_auto_save_follow_a_timeline_switch_after_the_last_edit() {
    let d = temp_dir("recover-sequence");
    let path = d.join("episode.assembly").to_string_lossy().to_string();
    let mut s = demo();
    let original = s.state.active_sequence.unwrap();
    let settings = s.project.sequence(original).unwrap().settings.clone();
    let edited = std::sync::Arc::make_mut(&mut s.project).new_sequence("Edited", settings, 1, 1, None);
    start(&mut s, &d);
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    s.execute("sequence.addEdit", json!({"seconds": 1.5})).unwrap();
    let revision = s.revision;
    wait_for("first journal", || journaled(&mut s) == revision);

    s.execute("sequence.open", json!({"item": edited.0})).unwrap();
    assert_eq!(s.revision, revision, "switching timelines is not an edit");
    let snapshot = s.persistence.as_ref().unwrap().session_dir.join("snapshot.assembly");
    wait_for("journal with edited timeline", || {
        std::fs::read(&snapshot)
            .ok()
            .and_then(|bytes| assembly_format::decode(&bytes).ok())
            .is_some_and(|saved| saved.project.last_active_sequence == Some(edited))
    });
    let auto_save = s.execute("file.autoSaveNow", json!({})).unwrap()["path"].as_str().unwrap().to_string();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": auto_save})).unwrap();
    assert_eq!(reopened.state.active_sequence, Some(edited));

    s.persistence.take().unwrap().simulate_crash();
    let mut recovered = Session::default();
    start(&mut recovered, &d);
    recovered.execute("file.recover", json!({})).unwrap();
    assert_eq!(recovered.state.active_sequence, Some(edited));
    recovered.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn quitting_with_unsaved_changes_keeps_them_for_next_launch() {
    let d = temp_dir("quitdirty");
    let mut a = demo();
    start(&mut a, &d);
    a.execute("sequence.addEdit", json!({"seconds": 1.0})).unwrap();
    a.shutdown();
    let mut b = Session::default();
    start(&mut b, &d);
    let list = b.execute("file.recoveryList", json!({})).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["cleanExit"], true);
    b.execute("file.discardRecovery", json!({})).unwrap();
    assert!(b.recovery_candidates().is_empty());
    b.shutdown();
    let mut c = Session::default();
    start(&mut c, &d);
    assert!(c.recovery_candidates().is_empty(), "discarded for good");
    c.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn auto_save_ring_rotates_and_can_save_the_project() {
    let d = temp_dir("ring");
    let proj = d.join("ring.assembly").to_string_lossy().to_string();
    let mut s = demo();
    start(&mut s, &d);
    s.execute("prefs.set", json!({"values": {"autoSave.maxVersions": 2}})).unwrap();
    s.execute("file.saveAs", json!({"path": proj})).unwrap();
    // Nothing unsaved: no auto-save.
    assert!(s.execute("file.autoSaveNow", json!({})).unwrap()["path"].is_null());
    let mut written = Vec::new();
    for i in 0..3 {
        s.execute("sequence.addEdit", json!({"seconds": 1.0 + i as f64})).unwrap();
        let r = s.execute("file.autoSaveNow", json!({})).unwrap();
        written.push(r["path"].as_str().unwrap().to_string());
        // File names have one-second resolution.
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    let sep = std::path::MAIN_SEPARATOR;
    assert!(written[0].contains(&format!("{sep}Auto-Save{sep}ring-")), "{}", written[0]);
    let list = s.execute("file.listAutoSaves", json!({})).unwrap();
    let files: Vec<String> = list["files"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert_eq!(files, vec![written[2].clone(), written[1].clone()], "newest first, oldest pruned");
    let mut t = Session::default();
    t.execute("file.open", json!({"path": written[2]})).unwrap();
    assert_eq!(*t.project, *s.project);
    assert!(s.is_dirty(), "auto-save does not save the project itself by default");
    s.execute("prefs.set", json!({"key": "autoSave.saveCurrentProject", "value": true})).unwrap();
    s.execute("sequence.addEdit", json!({"seconds": 5.0})).unwrap();
    s.execute("file.autoSaveNow", json!({})).unwrap();
    wait_for("project saved", || {
        s.poll_persistence();
        !s.is_dirty()
    });
    let mut t = Session::default();
    t.execute("file.open", json!({"path": proj})).unwrap();
    assert_eq!(*t.project, *s.project);
    s.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn journal_costs_the_ui_thread_only_a_handoff() {
    // Per change the UI thread pays an Arc clone and a channel send; encoding happens on the worker.
    let d = temp_dir("cost");
    let mut s = demo();
    start(&mut s, &d);
    let t0 = std::time::Instant::now();
    for i in 0..50 {
        s.execute("playhead.set", json!({"seconds": i as f64 * 0.1})).unwrap();
        let _ = s.execute("sequence.addEdit", json!({}));
    }
    let per_cmd = t0.elapsed() / 100;
    let rev = s.revision;
    wait_for("journal", || journaled(&mut s) == rev);
    assert!(per_cmd < std::time::Duration::from_millis(50), "{per_cmd:?}");
    s.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn dirty_project_replacement_and_failed_save_preserve_recovery() {
    let d = temp_dir("replacement-preservation");
    let path = d.join("A.assembly").to_string_lossy().to_string();
    let mut s = Session::default();
    start(&mut s, &d);
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    s.execute("file.newBin", json!({"name": "Unsaved A"})).unwrap();
    let revision = s.revision;
    wait_for("dirty A journal", || journaled(&mut s) == revision);
    let before = serde_json::to_value(&*s.project).unwrap();
    let snapshot = s.persistence.as_ref().unwrap().session_dir.join("snapshot.assembly");
    let recovery = std::fs::read(&snapshot).unwrap();
    for command in ["file.open", "file.newProject"] {
        assert!(s.execute(command, json!({"path": path, "name": "B"})).is_err());
        assert_eq!(s.revision, revision);
        assert!(s.is_dirty());
        assert_eq!(serde_json::to_value(&*s.project).unwrap(), before);
        assert_eq!(std::fs::read(&snapshot).unwrap(), recovery);
    }
    // Saving over a directory fails without changing the current path or recovery.
    assert!(s.execute("file.saveAs", json!({"path": d})).is_err());
    assert_eq!(s.path.as_deref(), Some(path.as_str()));
    assert!(s.is_dirty());
    assert_eq!(std::fs::read(&snapshot).unwrap(), recovery);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.root.children.is_empty(), "dirty history remains usable");
    s.execute("edit.redo", json!({})).unwrap();
    s.execute("file.save", json!({})).unwrap();
    s.execute("file.newProject", json!({"name": "B"})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(serde_json::to_value(&*reopened.project).unwrap(), before);
    reopened.execute("file.newBin", json!({"name": "Discard me"})).unwrap();
    reopened.execute("file.open", json!({"path": path, "force": true})).unwrap();
    assert!(!reopened.is_dirty());
    assert_eq!(serde_json::to_value(&*reopened.project).unwrap(), before);
    s.shutdown();
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn recovery_preserves_snapshots_without_usable_metadata() {
    for (tag, metadata) in [("missing", None), ("corrupt", Some(b"{interrupted".as_slice()))] {
        let d = temp_dir(&format!("recovery-meta-{tag}"));
        let old = autosave::recovery_root(&d).join("interrupted-session");
        std::fs::create_dir_all(&old).unwrap();
        let mut source = Session::default();
        source.execute("file.newBin", json!({"name": "Unsaved work"})).unwrap();
        let bytes = assembly_format::encode(&source.project, false).unwrap();
        // Simulate interruption after the snapshot was committed, before its metadata.
        std::fs::write(old.join("snapshot.assembly"), &bytes).unwrap();
        if let Some(metadata) = metadata {
            std::fs::write(old.join("session.json"), metadata).unwrap();
        }
        let mut recovered = Session::default();
        start(&mut recovered, &d);
        let candidates = recovered.recovery_candidates();
        assert_eq!(candidates.len(), 1, "a complete snapshot survives missing or corrupt metadata");
        assert_eq!(candidates[0].meta.project_name, "Recovered project");
        assert_eq!(candidates[0].meta.bytes, bytes.len());
        assert!(candidates[0].meta.saved_unix > 0);
        assert_eq!(std::fs::read(old.join("snapshot.assembly")).unwrap(), bytes);
        recovered.execute("file.recover", json!({})).unwrap();
        assert_eq!(*recovered.project, *source.project);
        assert!(recovered.is_dirty());
        assert!(recovered.path.is_none(), "the missing original save path must not be guessed");
        assert_eq!(journaled(&mut recovered), recovered.revision);
        let path = d.join("Recovered.assembly");
        recovered.execute("file.saveAs", json!({"path": path})).unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path": path})).unwrap();
        assert_eq!(*reopened.project, *recovered.project);
        recovered.shutdown();
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn recovery_preserves_unreadable_snapshots_but_cleans_empty_sessions() {
    let d = temp_dir("recovery-corrupt-snapshot");
    let damaged = autosave::recovery_root(&d).join("damaged-session");
    let empty = autosave::recovery_root(&d).join("empty-session");
    std::fs::create_dir_all(&damaged).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::write(damaged.join("snapshot.assembly"), b"{incomplete").unwrap();
    for _ in 0..2 {
        assert_eq!(autosave::scan_candidates(&d, None).len(), 1, "candidate validation is deferred until recovery");
        assert_eq!(std::fs::read(damaged.join("snapshot.assembly")).unwrap(), b"{incomplete");
        assert!(!empty.exists(), "empty stale sessions are still cleaned up");
    }
    let mut session = Session::default();
    start(&mut session, &d);
    let before = session.project.clone();
    let revision = session.revision;
    assert!(session.execute("file.recover", json!({})).is_err(), "an invalid snapshot must fail without changing the project");
    assert_eq!(*session.project, *before);
    assert_eq!(session.revision, revision);
    assert_eq!(session.recovery_candidates().len(), 1);
    assert_eq!(std::fs::read(damaged.join("snapshot.assembly")).unwrap(), b"{incomplete");
    session.shutdown();
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn recovery_retains_original_until_replacement_journal_succeeds() {
    let d = temp_dir("recovery-write-failure");
    let old = autosave::recovery_root(&d).join("old-session");
    std::fs::create_dir_all(&old).unwrap();
    let mut source = demo();
    source.execute("sequence.addEdit", json!({"seconds": 1.5})).unwrap();
    let bytes = assembly_format::encode(&source.project, false).unwrap();
    let mut expected = (*source.project).clone();
    // Opening a legacy snapshot fills in its active timeline before journaling.
    expected.last_active_sequence = source.state.active_sequence;
    std::fs::write(old.join("snapshot.assembly"), &bytes).unwrap();
    let mut recovered = Session::default();
    start(&mut recovered, &d);
    let replacement = recovered.persistence.as_ref().unwrap().session_dir.join("snapshot.assembly");
    std::fs::create_dir(&replacement).unwrap();
    let error = recovered.execute("file.recover", json!({})).unwrap_err().to_string();
    assert!(error.contains("safety copy retained"), "{error}");
    assert_eq!(*recovered.project, expected, "recovered work is open even when journaling fails");
    assert!(recovered.is_dirty());
    assert_eq!(std::fs::read(old.join("snapshot.assembly")).unwrap(), bytes);
    assert_eq!(recovered.recovery_candidates().len(), 1);
    std::fs::remove_dir(&replacement).unwrap();
    recovered.execute("file.recover", json!({})).unwrap();
    let persisted = assembly_format::decode(&std::fs::read(&replacement).unwrap()).unwrap();
    assert_eq!(persisted.project, *recovered.project);
    assert_eq!(persisted.project.last_active_sequence, recovered.state.active_sequence);
    assert!(!old.exists());
    assert!(recovered.recovery_candidates().is_empty());
    recovered.shutdown();
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn recovery_with_journaling_disabled_retains_original() {
    let d = temp_dir("recovery-disabled");
    let old = autosave::recovery_root(&d).join("old-session");
    std::fs::create_dir_all(&old).unwrap();
    let source = demo();
    let bytes = assembly_format::encode(&source.project, false).unwrap();
    let mut expected = (*source.project).clone();
    // Opening a legacy snapshot fills in its active timeline before journaling.
    expected.last_active_sequence = source.state.active_sequence;
    std::fs::write(old.join("snapshot.assembly"), &bytes).unwrap();
    let mut recovered = Session::default();
    start(&mut recovered, &d);
    recovered.execute("prefs.set", json!({"key": "autoSave.recoveryJournal", "value": false})).unwrap();
    let error = recovered.execute("file.recover", json!({})).unwrap_err().to_string();
    assert!(error.contains("safety copy retained"), "{error}");
    assert_eq!(*recovered.project, expected);
    assert_eq!(std::fs::read(old.join("snapshot.assembly")).unwrap(), bytes);
    assert_eq!(recovered.recovery_candidates().len(), 1);
    recovered.shutdown();
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn recovery_acknowledgement_rejects_stale_revision_and_timeline() {
    let d = temp_dir("recovery-checked-state");
    let mut s = demo();
    start(&mut s, &d);
    s.execute("sequence.addEdit", json!({"seconds": 1.5})).unwrap();
    let per = s.persistence.as_ref().unwrap();
    per.flush();
    assert!(per.persist_checked(s.revision.saturating_add(1), s.project.last_active_sequence).is_err());
    assert!(s.project.last_active_sequence.is_some());
    assert!(per.persist_checked(s.revision, None).is_err());
    per.persist_checked(s.revision, s.project.last_active_sequence).unwrap();
    let saved = assembly_format::decode(&std::fs::read(per.session_dir.join("snapshot.assembly")).unwrap()).unwrap();
    assert_eq!(saved.project, *s.project);
    s.shutdown();
    std::fs::remove_dir_all(d).unwrap();
}

/// A long session must not copy every sequence on every edit: an edit to one sequence leaves the
/// others shared with the undo step (a 500-edit session on a 47-sequence project grew to 32 GB).
#[test]
fn an_edit_keeps_other_sequences_shared_with_undo() {
    let mut s = demo();
    let first = s.state.active_sequence.unwrap();
    s.execute("file.newSequence", json!({"name": "Other", "width": 320, "height": 180, "fps": 30, "video": 1, "audio": 1})).unwrap();
    let other = s.state.active_sequence.unwrap();
    assert_ne!(first, other);
    s.execute("markers.add", json!({"seconds": 0.5, "name": "edit"})).unwrap();
    let undo = s.history.undo.last().unwrap().1.clone();
    let same = |id| match (&s.project.item(id).unwrap().kind, &undo.item(id).unwrap().kind) {
        (assembly_project::ItemKind::Sequence(a), assembly_project::ItemKind::Sequence(b)) => a.is_same(b),
        _ => false,
    };
    assert!(same(first), "the sequence the edit did not touch is shared with the undo step");
    assert!(!same(other), "the edited sequence is a new copy");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(other).unwrap().markers.is_empty(), "undo still restores the old sequence");
}

#[test]
fn prefs_answers_never_show_api_keys_and_setting_one_still_works() {
    let mut s = Session::default();
    let fake = ["sk", "ant", "test", "0123456789abcdef"].join("-");
    let set = s.execute("prefs.set", json!({"key": "ai.anthropicApiKey", "value": fake})).unwrap();
    assert_eq!(set["ai"]["anthropicApiKey"], json!("<set>"));
    assert_eq!(set["ai"]["deepgramApiKey"], json!(""));
    assert_eq!(s.prefs.ai.anthropic_api_key, fake, "the key itself is kept");
    assert_eq!(s.execute("prefs.get", json!({"key": "ai.anthropicApiKey"})).unwrap(), json!("<set>"));
    let all = s.execute("prefs.get", json!({})).unwrap();
    assert!(!all.to_string().contains(&fake));
    // an answer sent back as it is keeps the key
    s.execute("prefs.set", json!({"key": "ai.anthropicApiKey", "value": "<set>"})).unwrap();
    assert_eq!(s.prefs.ai.anthropic_api_key, fake);
}
