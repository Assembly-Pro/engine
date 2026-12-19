//! `.assembly` save/open through the command interface: schema envelope, legacy upgrade, Save a Copy,
//! Revert.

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

#[test]
fn saved_file_is_versioned_and_save_copy_keeps_state() {
    let d = temp_dir("schema");
    let path = d.join("p.assembly").to_string_lossy().to_string();
    let mut s = demo();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(v["schema_version"], assembly_format::SCHEMA_VERSION);
    assert_eq!(v["format"], "assembly.project");
    s.execute("sequence.addEdit", json!({"seconds": 1.0})).unwrap();
    assert!(s.is_dirty());
    let copy = d.join("copy.assembly").to_string_lossy().to_string();
    s.execute("file.saveCopy", json!({"path": copy})).unwrap();
    assert!(s.is_dirty(), "Save a Copy leaves the project unsaved");
    assert_eq!(s.path.as_deref(), Some(path.as_str()));
    let mut t = Session::default();
    t.execute("file.open", json!({"path": copy})).unwrap();
    assert_eq!(*t.project, *s.project);
    // Revert discards the edit.
    s.execute("file.revert", json!({})).unwrap();
    assert!(!s.is_dirty());
    assert_ne!(*t.project, *s.project);
    assert!(!Session::default().is_enabled("file.revert"), "nothing to revert to before a save");
    // No temp files left next to the project.
    let stray: Vec<_> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
    assert!(stray.is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

/// A value a project file can't hold (NaN) refuses the save, names the field, and leaves the file
/// on disk and the unsaved state untouched (it used to write a file that then refused to open).
#[test]
fn save_refuses_a_value_the_file_cannot_hold_and_keeps_the_old_file() {
    let d = temp_dir("unsaveable");
    let path = d.join("p.assembly").to_string_lossy().to_string();
    let mut s = demo();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let before = std::fs::read(&path).unwrap();
    std::sync::Arc::make_mut(&mut s.project).settings.title_safe.0 = f64::NAN;
    s.revision += 1;
    let e = s.execute("file.save", json!({})).unwrap_err().to_string();
    assert!(e.contains("can't be saved") && e.contains("`project.settings.title_safe`"), "{e}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(s.is_dirty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn reopens_the_saved_active_sequence_and_save_copy_keeps_it() {
    let d = temp_dir("active-sequence");
    let path = d.join("episode.assembly").to_string_lossy().to_string();
    let copy = d.join("episode-copy.assembly").to_string_lossy().to_string();
    let mut s = demo();
    let source = s.state.active_sequence.unwrap();
    let settings = s.project.sequence(source).unwrap().settings.clone();
    let edited = std::sync::Arc::make_mut(&mut s.project).new_sequence("Edited", settings, 1, 1, None);
    s.execute("sequence.open", json!({"item": edited.0})).unwrap();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    assert_eq!(s.project.last_active_sequence, Some(edited));
    assert!(!s.is_dirty(), "remembering the open timeline is not an edit");

    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(reopened.state.active_sequence, Some(edited));
    assert_eq!(reopened.state.open_sequences, vec![edited]);
    reopened.execute("sequence.open", json!({"item": source.0})).unwrap();
    reopened.execute("file.saveCopy", json!({"path": copy})).unwrap();
    assert_eq!(reopened.path.as_deref(), Some(path.as_str()));
    assert_eq!(reopened.project.last_active_sequence, Some(source));
    let mut copied = Session::default();
    copied.execute("file.open", json!({"path": copy})).unwrap();
    assert_eq!(copied.state.active_sequence, Some(source));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn older_or_stale_active_sequence_falls_back_to_first_sequence() {
    let d = temp_dir("active-fallback");
    let path = d.join("episode.assembly").to_string_lossy().to_string();
    let mut s = demo();
    let first = s.state.active_sequence.unwrap();
    s.execute("file.saveAs", json!({"path": path})).unwrap();

    let mut old: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old["schema_version"] = json!(16);
    old["project"].as_object_mut().unwrap().remove("last_active_sequence");
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    let mut opened = Session::default();
    let result = opened.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(result["migrated"], true);
    assert_eq!(opened.state.active_sequence, Some(first));

    old["schema_version"] = json!(assembly_format::SCHEMA_VERSION);
    old["project"]["last_active_sequence"] = json!(999_999);
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    let mut opened = Session::default();
    opened.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(opened.state.active_sequence, Some(first));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn legacy_project_opens_and_first_save_keeps_a_backup() {
    let d = temp_dir("legacy");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../format/tests/fixtures/v1-edit.assembly");
    let path = d.join("old.assembly");
    std::fs::copy(&fixture, &path).unwrap();
    let p = path.to_string_lossy().to_string();
    let mut s = Session::default();
    let r = s.execute("file.open", json!({"path": p})).unwrap();
    assert_eq!(r["schemaVersion"], 1);
    assert_eq!(r["migrated"], true);
    assert_eq!(s.project.name, "Legacy Edit");
    assert!(s.drain_events().iter().any(|e| matches!(e, Event::Toast { message, .. } if message.contains("Upgraded"))));
    let r = s.execute("file.save", json!({})).unwrap();
    let backup = r["backup"].as_str().unwrap().to_string();
    assert!(backup.ends_with("old (schema v1 backup).assembly"), "{backup}");
    assert_eq!(std::fs::read(&backup).unwrap(), std::fs::read(&fixture).unwrap());
    let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(v["schema_version"], assembly_format::SCHEMA_VERSION);
    // Second save: no new backup.
    assert!(s.execute("file.save", json!({})).unwrap()["backup"].is_null());
    // A file from the future is refused clearly.
    let mut v = v;
    v["schema_version"] = json!(assembly_format::SCHEMA_VERSION + 1);
    std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
    let e = Session::default().execute("file.open", json!({"path": p})).unwrap_err().to_string();
    assert!(e.contains("newer version of Assembly Pro"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn project_is_named_after_its_file() {
    let d = temp_dir("name");
    let mut s = demo();
    let a = d.join("Apollo 11 - Tranquility.assembly").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": a})).unwrap();
    assert_eq!(s.project.name, "Apollo 11 - Tranquility");
    assert_eq!(s.project.root.name, "Apollo 11 - Tranquility");
    assert!(!s.is_dirty(), "renaming on Save As is not an edit");
    // Save a Copy keeps the current name.
    let c = d.join("Backup copy.assembly").to_string_lossy().to_string();
    s.execute("file.saveCopy", json!({"path": c})).unwrap();
    assert_eq!(s.project.name, "Apollo 11 - Tranquility");
    s.execute("file.open", json!({"path": c})).unwrap();
    assert_eq!(s.project.name, "Apollo 11 - Tranquility");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn failed_save_as_preserves_live_project_and_retry_adopts_new_name() {
    let d = temp_dir("failed-save-as");
    let blocker = d.join("not-a-directory");
    std::fs::write(&blocker, b"save failure fixture").unwrap();
    for mode in ["saved-clean", "saved-dirty", "untitled-dirty"] {
        let mut s = demo();
        let source = s.state.active_sequence.unwrap();
        let settings = s.project.sequence(source).unwrap().settings.clone();
        let alternate = std::sync::Arc::make_mut(&mut s.project).new_sequence("Alternate", settings, 1, 1, None);
        s.execute("sequence.open", json!({"item": alternate.0})).unwrap();
        let original = d.join(format!("{mode}-original.assembly"));
        let saved = mode != "untitled-dirty";
        if saved {
            s.execute("file.saveAs", json!({"path": original})).unwrap();
        }
        s.execute("sequence.open", json!({"item": source.0})).unwrap();
        if mode != "saved-clean" {
            s.execute("sequence.addEdit", json!({"seconds": 1.0})).unwrap();
            assert!(s.is_dirty());
        } else {
            assert!(!s.is_dirty());
        }
        s.state.project_selection = vec![source, alternate];
        let project = s.project.clone();
        let history = s.history.clone();
        let state = serde_json::to_value(&s.state).unwrap();
        let path = s.path.clone();
        let revisions = (s.revision, s.saved_revision);
        let schema = s.loaded_schema;
        let dirty = s.is_dirty();
        let original_bytes = saved.then(|| std::fs::read(&original).unwrap());
        let failed = blocker.join(format!("{mode}-rejected.assembly"));
        let error = s.execute("file.saveAs", json!({"path": failed})).unwrap_err().to_string();
        assert!(error.contains(failed.to_str().unwrap()), "{error}");
        assert_eq!(*s.project, *project, "{mode}: failed Save As changed project data or names");
        assert!(std::sync::Arc::ptr_eq(&s.project, &project), "{mode}: failed Save As replaced the live project");
        assert_eq!(s.project.name, project.name);
        assert_eq!(s.project.root.name, project.root.name);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state, "{mode}: editor state changed");
        assert_eq!(s.path, path);
        assert_eq!((s.revision, s.saved_revision), revisions);
        assert_eq!(s.history.undo, history.undo);
        assert_eq!(s.history.redo, history.redo);
        assert_eq!(s.history.limit, history.limit);
        assert_eq!(s.history.merge_key, history.merge_key);
        assert_eq!(s.loaded_schema, schema);
        assert_eq!(s.is_dirty(), dirty);
        assert_eq!(std::fs::read(&blocker).unwrap(), b"save failure fixture");
        if let Some(bytes) = &original_bytes {
            assert_eq!(&std::fs::read(&original).unwrap(), bytes);
        }
        let retry = d.join(format!("{mode}-retry.assembly"));
        s.execute("file.saveAs", json!({"path": retry})).unwrap();
        assert_eq!(s.project.name, format!("{mode}-retry"));
        assert_eq!(s.project.root.name, s.project.name);
        assert_eq!(s.path.as_deref(), retry.to_str());
        assert!(!s.is_dirty());
        assert_eq!(s.revision, revisions.0, "Save As must not create an edit revision");
        assert_eq!(s.state.active_sequence, Some(source));
        assert_eq!(s.project.last_active_sequence, Some(source));
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path": retry})).unwrap();
        assert_eq!(*reopened.project, *s.project);
    }
    let _ = std::fs::remove_dir_all(&d);
}
