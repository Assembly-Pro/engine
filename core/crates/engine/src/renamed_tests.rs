//! Decision #7 (2026-11-28): names renamed before launch keep working as hidden aliases. Old names are taken from
//! the alias table (`assembly_project::renamed`), never written here, so this file stays clean for the public scan.

use serde_json::{Value, json};

use crate::Session;
use assembly_project::renamed::{COMMANDS, EFFECT_NAMES, EFFECTS};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

/// The old id of a renamed command, by its new id.
fn old_of(new: &str) -> &'static str {
    COMMANDS.iter().find(|(_, n)| *n == new).map(|(o, _)| *o).unwrap_or_else(|| panic!("{new} is not in the alias table"))
}

fn old_effect(new: &str) -> &'static str {
    EFFECTS.iter().find(|(_, n)| *n == new).map(|(o, _)| *o).unwrap_or_else(|| panic!("{new} is not in the alias table"))
}

fn first_clip(s: &Session) -> u64 {
    let q = s.active_sequence().unwrap();
    q.video_tracks[0].item_at(s.playhead()).unwrap().id.0
}

fn project_json(s: &Session) -> Value {
    serde_json::to_value(&s.project).unwrap()
}

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("assembly-renamed-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

#[test]
fn every_renamed_command_runs_its_new_command_and_only_the_new_id_is_listed() {
    let mut s = Session::default();
    let listed = s.execute("command.list", json!({"compact": true})).unwrap();
    let ids: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    for (old, new) in COMMANDS.iter().filter(|(o, _)| !o.starts_with("window.")) {
        assert_eq!(crate::commands::find(old).map(|c| c.id), Some(*new), "{old} runs {new}");
        assert!(ids.contains(new), "{new} is listed");
        assert!(!ids.contains(old), "{old} is hidden");
        assert_eq!(crate::podcast_assistant::risk::command_risk(old), crate::podcast_assistant::risk::command_risk(new), "{old}: same risk class as {new}");
    }
}

#[test]
fn old_command_id_in_gives_the_same_result_as_the_new_id() {
    // (new id, params): the old id runs on a second copy of the same project; answers and projects must match
    let calls: Vec<(&str, Value)> = vec![
        ("color.presets", json!({})),
        ("color.auto", json!({})),
        ("color.setSection", json!({"section": "vignette", "on": false})),
        ("soundCleanup.inspect", json!({})),
        ("soundCleanup.setType", json!({"type": "dialogue"})),
        ("sequence.reframe", json!({"aspect": "9:16"})),
    ];
    for (new, params) in calls {
        let (mut a, mut b) = (demo(), demo());
        let clip = first_clip(&a);
        let mut p = params.clone();
        if new.starts_with("color.") && new != "color.presets" {
            p["clip"] = json!(clip);
        }
        if new.starts_with("soundCleanup.") {
            let audio = a.active_sequence().unwrap().audio_tracks[0].items[0].id.0;
            p["clips"] = json!([audio]);
        }
        let ra = a.execute(new, p.clone()).unwrap_or_else(|e| panic!("{new}: {e}"));
        let rb = b.execute(old_of(new), p).unwrap_or_else(|e| panic!("{} (old {new}): {e}", old_of(new)));
        assert_eq!(ra, rb, "{new}: same answer");
        assert_eq!(project_json(&a), project_json(&b), "{new}: same project");
    }
}

#[test]
fn old_export_ids_write_the_same_files() {
    for (new, ext) in [("file.exportXmeml", "xml"), ("file.exportEditLog", "ale")] {
        let (mut a, mut b) = (demo(), demo());
        let (pa, pb) = (tmp(&format!("new.{ext}")), tmp(&format!("old.{ext}")));
        a.execute(new, json!({"path": pa})).unwrap();
        b.execute(old_of(new), json!({"path": pb})).unwrap();
        assert_eq!(std::fs::read(&pa).unwrap(), std::fs::read(&pb).unwrap(), "{new}: same file");
    }
}

#[test]
fn old_effect_ids_and_names_apply_the_new_effect() {
    for (old, new) in EFFECTS.iter().filter(|(_, n)| *n != "morph_transition") {
        let name = assembly_project::find_effect(new).unwrap().name;
        assert_eq!(assembly_project::find_effect(old).map(|d| d.id), Some(*new));
        assert_eq!(assembly_project::effect::find_effect_by_name(old).map(|d| d.id), Some(*new));
        let old_name = EFFECT_NAMES.iter().find(|(_, n)| *n == name).map(|(o, _)| *o).unwrap();
        assert_eq!(assembly_project::effect::find_effect_by_name(old_name).map(|d| d.id), Some(*new), "{old_name}");
        let mut answers = Vec::new();
        for by in [*new, *old, old_name] {
            let mut s = demo();
            let clip = first_clip(&s);
            answers.push((s.execute("effects.apply", json!({"clips": [clip], "effect": by})).unwrap(), project_json(&s)));
        }
        assert!(answers.windows(2).all(|w| w[0] == w[1]), "{new}: the old id and name apply the same effect");
    }
    // the transition: found by its old id and old name
    let new = "morph_transition";
    assert_eq!(assembly_project::find_effect(old_effect(new)).map(|d| d.id), Some(new));
    let name = assembly_project::find_effect(new).unwrap().name;
    let old_name = EFFECT_NAMES.iter().find(|(_, n)| *n == name).map(|(o, _)| *o).unwrap();
    assert_eq!(assembly_project::effect::find_effect_by_name(old_name).map(|d| d.id), Some(new));
}

#[test]
fn a_project_saved_with_old_effect_ids_opens_with_the_new_ones_and_renders_the_same() {
    let mut s = demo();
    let clip = first_clip(&s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "color_grade"})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip], "effect": "chroma_key"})).unwrap();
    let path = tmp("new.assembly");
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let mut n = Session::default();
    n.execute("file.open", json!({"path": path})).unwrap();
    let want = n.render_program(0.125).unwrap();
    // the same file as an older build wrote it: old effect ids
    let mut text = std::fs::read_to_string(&path).unwrap();
    for (old, new) in EFFECTS {
        text = text.replace(&format!("\"{new}\""), &format!("\"{old}\""));
    }
    assert!(EFFECTS.iter().any(|(o, _)| text.contains(&format!("\"{o}\""))), "the old file carries old ids");
    let old_path = tmp("old.assembly");
    std::fs::write(&old_path, text).unwrap();
    let mut t = Session::default();
    t.execute("file.open", json!({"path": old_path})).unwrap();
    let effects: Vec<String> = t.active_sequence().unwrap().video_tracks[0].items.iter().flat_map(|it| it.effects.iter().map(|e| e.effect.clone())).collect();
    assert!(effects.iter().any(|e| e == "color_grade") && effects.iter().any(|e| e == "chroma_key"), "{effects:?}");
    assert!(EFFECTS.iter().all(|(o, _)| !effects.iter().any(|e| e == o)), "no old id survives the load: {effects:?}");
    let got = t.render_program(0.125).unwrap();
    assert!(got.px == want.px, "the old file renders the same picture");
    // and it saves with the new ids only
    let again = tmp("again.assembly");
    t.execute("file.saveAs", json!({"path": again})).unwrap();
    let saved = std::fs::read_to_string(&again).unwrap();
    assert!(EFFECTS.iter().all(|(o, _)| !saved.contains(&format!("\"effect\":\"{o}\"")) && !saved.contains(&format!("\"effect\": \"{o}\""))));
}
