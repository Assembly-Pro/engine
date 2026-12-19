use super::*;
use serde_json::json;

fn seq(s: &mut Session, name: &str) -> ItemId {
    let id = std::sync::Arc::make_mut(&mut s.project).new_sequence(name, assembly_project::SequenceSettings::default(), 1, 1, None);
    s.execute("sequence.open", json!({"item": id.0})).unwrap();
    id
}

fn tag(s: &mut Session, id: ItemId, number: u32, parent: Option<u32>) {
    let mut fields = json!({"appa.edit": "Soup", "appa.version": number.to_string(), "appa.stage": "Rough cut", "appa.versionName": format!("Name {number}")});
    if let Some(p) = parent {
        fields["appa.versionParent"] = json!(p.to_string());
    }
    s.execute("metadata.set", json!({"item": id.0, "fields": fields})).unwrap();
}

/// v1 -> v2, with v2 open.
fn soup() -> (Session, ItemId, ItemId) {
    let mut s = Session::default();
    let a = seq(&mut s, "rough");
    tag(&mut s, a, 1, None);
    let b = seq(&mut s, "graphics");
    tag(&mut s, b, 2, Some(1));
    (s, a, b)
}

fn shown(s: &Session) -> Vec<(u32, String, Option<u32>, bool)> {
    versions(&s.project, "Soup").into_iter().map(|v| (v.number, v.label, v.parent, v.set_aside)).collect()
}

#[test]
fn rename_hide_and_show_are_one_step_each_and_say_when_nothing_changed() {
    let (mut s, a, _) = soup();
    let undo = s.history.undo.len();
    let r = s.execute("editVersion.rename", json!({"version":1,"name":"  First cut "})).unwrap();
    assert_eq!((r["from"].as_str(), r["name"].as_str(), r["label"].as_str()), (Some("Name 1"), Some("First cut"), Some("v1")));
    assert_eq!(version_of(&s.project, a).unwrap().name, "First cut");
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(s.execute("editVersion.rename", json!({"version":1,"name":"First cut"})).unwrap()["unchanged"], true);
    assert_eq!(s.history.undo.len(), undo + 1, "nothing to change, no step");
    s.execute("editVersion.hide", json!({"version":"v1"})).unwrap();
    assert!(version_of(&s.project, a).unwrap().set_aside);
    assert_eq!(s.execute("editVersion.hide", json!({"version":1})).unwrap()["unchanged"], true);
    s.execute("editVersion.show", json!({"version":1})).unwrap();
    assert!(!version_of(&s.project, a).unwrap().set_aside);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(version_of(&s.project, a).unwrap().set_aside, "Undo puts it back");
    // the open version is the default
    s.execute("editVersion.rename", json!({"name":"Graphics pass"})).unwrap();
    assert_eq!(versions(&s.project, "Soup")[1].name, "Graphics pass");
}

#[test]
fn duplicate_and_add_option_tag_the_copy_and_make_main_hides_the_rest() {
    let (mut s, _, b) = soup();
    let d = s.execute("editVersion.duplicate", json!({"version":1})).unwrap();
    assert_eq!((d["version"].as_u64(), d["label"].as_str(), d["from"].as_u64()), (Some(3), Some("v3"), Some(1)));
    let copy = ItemId(d["sequence"].as_u64().unwrap());
    assert_eq!(s.project.item(copy).unwrap().name, "Soup v3");
    assert_eq!(version_of(&s.project, copy).unwrap().stage, "Rough cut", "keeps the stage");
    let undo = s.history.undo.len();
    let o = s.execute("editVersion.addOption", json!({"version":2})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "the letter and the copy are one step");
    assert_eq!((o["letter"].as_str(), o["fromLabel"].as_str(), o["label"].as_str()), (Some("B"), Some("v2 A"), Some("v2 B")));
    assert_eq!(version_of(&s.project, b).unwrap().label, "v2 A");
    let m = s.execute("editVersion.makeMain", json!({"version":4})).unwrap();
    assert_eq!((m["label"].as_str(), m["tab"].as_str(), m["hidden"].clone()), (Some("v2 B"), Some("v2"), json!(["v2 A"])));
    assert!(version_of(&s.project, b).unwrap().set_aside, "hidden, not deleted");
    let e = s.execute("editVersion.makeMain", json!({"version":1})).unwrap_err().to_string();
    assert!(e.contains("not one of a set of options"), "{e}");
}

#[test]
fn several_looks_are_one_set_of_options_from_one_version() {
    let (mut s, _, b) = soup();
    let undo = s.history.undo.len();
    let r = s.execute("editVersion.options", json!({"version":2,"options":[{"name":"Warm"},{"name":"Cool"},{}]})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let labels: Vec<&str> = r["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["v3 A", "v3 B", "v3 C"], "a set, not versions in a row");
    assert_eq!(shown(&s)[2..].iter().map(|v| v.2).collect::<Vec<_>>(), [Some(2); 3], "same parent");
    assert_eq!(r["options"][2]["name"], "Name 2 (option C)");
    // more looks from the same version join the set
    let more = s.execute("editVersion.options", json!({"version":2,"count":2})).unwrap();
    assert_eq!(more["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap()).collect::<Vec<_>>(), ["v3 D", "v3 E"]);
    // the version they were made from is untouched
    assert_eq!(version_of(&s.project, b).unwrap().option, "");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(versions(&s.project, "Soup").len(), 5);
}

#[test]
fn each_look_edits_only_its_own_option() {
    let mut s = Session::default();
    let _ = s.open_test_fixture();
    let open = s.state.active_sequence.unwrap();
    s.execute("metadata.set", json!({"item":open.0,"fields":{"appa.edit":"Soup","appa.version":"1"}})).unwrap();
    let clip = s.active_sequence().unwrap().all_tracks().flat_map(|t| t.items.iter()).next().map(|c| c.id.0).expect("a clip");
    let before = s.project.sequence(open).unwrap().clone();
    let r = s
        .execute("editVersion.options", json!({"options":[{"name":"Named A","lines":[["clip.rename",{"clip":clip,"name":"Look A"}]]},{"name":"Plain"}]}))
        .unwrap();
    let name_in = |seq: u64| s.project.sequence(ItemId(seq)).unwrap().all_tracks().flat_map(|t| t.items.iter()).find(|c| c.id.0 == clip).unwrap().name.clone();
    assert_eq!(name_in(r["options"][0]["sequence"].as_u64().unwrap()), "Look A");
    assert_ne!(name_in(r["options"][1]["sequence"].as_u64().unwrap()), "Look A");
    assert_eq!(s.project.sequence(open).unwrap(), &before, "the version they came from is unchanged");
    assert_eq!(s.state.active_sequence, Some(open), "the open version stays open");
    // edits Chat may not make, and nested version commands, are refused before anything changes
    let revision = s.revision;
    for line in [json!(["editVersion.duplicate", {}]), json!(["export.quick", {}]), json!(["edit.undo", {}]), json!("nope")] {
        assert!(s.execute("editVersion.options", json!({"options":[{"lines":[line.clone()]}]})).is_err(), "{line}");
    }
    assert_eq!(s.revision, revision);
}

#[test]
fn hostile_parameters_are_errors_not_crashes() {
    let (mut s, _, _) = soup();
    for p in [json!({"version":"abc"}), json!({"version":-1}), json!({"version":1e30}), json!({"version":99}), json!({"version":[1]})] {
        assert!(s.execute("editVersion.hide", p.clone()).is_err(), "{p}");
    }
    assert!(s.execute("editVersion.rename", json!({"name":""})).is_err());
    assert!(s.execute("editVersion.rename", json!({"name":"x".repeat(500)})).is_err());
    assert!(s.execute("editVersion.rename", json!({"name":"two\nlines"})).is_err());
    assert!(s.execute("editVersion.options", json!({})).is_err());
    assert!(s.execute("editVersion.options", json!({"count":0})).is_err());
    assert!(s.execute("editVersion.options", json!({"count":u64::MAX})).is_err());
    assert!(s.execute("editVersion.options", json!({"options":"x"})).is_err());
    // not a version
    let other = seq(&mut s, "loose");
    assert!(s.execute("editVersion.duplicate", json!({})).is_err());
    let _ = other;
}

/// The drawer's "Compared with" pick saves with the project and is there after reopening; it is not an undo step.
/// A pick whose version was deleted is still read back, and the drawer then falls back to the parent (ui-egui
/// `base_for`).
#[test]
fn compared_with_pick_survives_save_and_reopen() {
    let (mut s, _, b) = soup();
    let c = seq(&mut s, "third");
    tag(&mut s, c, 3, Some(2));
    let dir = std::env::temp_dir().join(format!("appa-compared-with-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.assembly");
    s.execute("file.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
    let undo = s.history.undo.len();
    set_compared_with(&mut s, c, Some(1));
    assert_eq!(compared_with(&s.project, c), Some(1));
    assert_eq!(s.history.undo.len(), undo, "a view choice, not an undo step");
    assert!(s.is_dirty(), "the project changed, so it saves");
    s.execute("file.save", json!({})).unwrap();
    let mut back = Session::default();
    back.execute("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(compared_with(&back.project, c), Some(1));
    assert_eq!(compared_with(&back.project, b), None);
    // a copy made from it does not inherit the pick
    back.execute("sequence.open", json!({"item": c.0})).unwrap();
    back.execute("editVersion.duplicate", json!({})).unwrap();
    let copy = versions(&back.project, "Soup").last().unwrap().seq;
    assert_eq!(compared_with(&back.project, copy), None);
    set_compared_with(&mut back, c, None);
    assert_eq!(compared_with(&back.project, c), None);
    std::fs::remove_dir_all(dir).unwrap();
}
