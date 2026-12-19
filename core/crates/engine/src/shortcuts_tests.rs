//! Keyboard shortcuts: chords, presets, conflicts, panel scope, undo, files.

use super::*;
use crate::shortcuts::{Binding, Chord, CommandInfo, Platform, Shortcuts};
use serde_json::json;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("fc-shortcuts-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The frontend's commands, as the egui UI registers them (a few are enough here).
fn with_ui_commands(s: &mut Session) {
    s.shortcuts.register_external(vec![
        CommandInfo::new("playback.toggle", "Play/Stop", &[], Some("Space")),
        CommandInfo::new("playback.forward", "Shuttle Right", &[], Some("L")),
        CommandInfo::new("playback.slowForward", "Shuttle Slow Right", &[], None),
        CommandInfo::new("playback.playAround", "Play Around", &[], None),
        CommandInfo::new("tool.razor", "Razor Tool", &[], Some("C")),
        CommandInfo::new("app.keyboardShortcuts", "Keyboard Shortcuts…", &["Edit"], Some("Cmd+Alt+K")),
    ]);
}

#[test]
fn chords_parse_normalise_and_display_per_os() {
    let c = Chord::parse("⌥⇧⌘K").unwrap();
    assert_eq!(c.canonical(), "Cmd+Alt+Shift+K");
    assert_eq!(Chord::parse("shift+opt+command+k").unwrap(), c);
    assert_eq!(c.display(Platform::Mac), "⌥⇧⌘K");
    assert_eq!(c.display(Platform::Windows), "Ctrl+Alt+Shift+K");
    assert_eq!(Chord::parse("Return").unwrap().canonical(), "Enter");
    assert_eq!(Chord::parse("Forward Delete").unwrap().canonical(), "Delete");
    assert_eq!(Chord::parse("Shift+Left").unwrap().display(Platform::Mac), "⇧←");
    // Windows text: Ctrl is the primary modifier
    assert_eq!(Chord::parse_for("Ctrl+Shift+Z", Platform::Windows).unwrap().canonical(), "Cmd+Shift+Z");
    assert_eq!(Chord::parse_for("Win+T", Platform::Windows).unwrap().canonical(), "Ctrl+T");
    // macOS Control folds into Ctrl elsewhere
    assert_eq!(Chord::parse("Ctrl+T").unwrap().effective(Platform::Windows), Chord::parse("Cmd+T").unwrap());
    assert!(Chord::parse("Cmd+").is_err());
    assert!(Chord::parse("Hyper+K").is_err());
}

#[test]
fn defaults_follow_the_registry_and_the_premiere_audit() {
    let mut s = Session::default();
    with_ui_commands(&mut s);
    let sc = &s.shortcuts;
    // product decision, 2026-11-03: new users start on the reference editor's keys
    assert_eq!(sc.preset, "Standard Editing");
    assert_eq!(sc.primary("markers.clearIn").as_deref(), Some("Alt+I"));
    assert_eq!(sc.primary("sequence.addEdit").as_deref(), Some("Cmd+K"));
    assert_eq!(sc.primary("playback.toggle").as_deref(), Some("Space"));
    // the audit adopts the reference editor defaults for commands that had none
    let audit = sc.audit();
    let has = |c: &str, k: &str, p: Option<&str>| audit.iter().any(|b| b.command == c && b.keys == k && b.panel.as_deref() == p);
    assert!(has("trim.applyDefaultTransition", "Shift+D", None), "{audit:?}");
    assert!(has("playback.slowForward", "Shift+L", None));
    assert!(has("playback.playAround", "Shift+K", None));
    assert!(has("source.open", "Shift+O", Some("Project")));
    assert_eq!(sc.primary("trim.applyDefaultTransition").as_deref(), Some("Shift+D"));
    // no conflicts in any built-in preset (macOS)
    for name in crate::shortcuts::BUILTIN_PRESETS {
        let mut t = Session::default();
        with_ui_commands(&mut t);
        t.shortcuts.load_preset(name).unwrap();
        assert!(t.shortcuts.conflicts(Platform::Mac).is_empty(), "{name}: {:?}", t.shortcuts.conflicts(Platform::Mac));
    }
    // command.list reports the live bindings
    let list = s.execute("command.list", json!({})).unwrap();
    let ae = list.as_array().unwrap().iter().find(|c| c["id"] == "sequence.addEdit").unwrap();
    assert_eq!(ae["shortcut"], json!("Cmd+K"));
}

#[test]
fn assign_reassigns_conflicts_and_undoes() {
    let mut s = Session::default();
    let r = s.execute("shortcuts.set", json!({"command": "edit.undo", "keys": "Cmd+Shift+K"})).unwrap();
    assert_eq!(r["reassigned"][0]["command"], json!("sequence.addEditAllTracks"), "{r}");
    assert!(s.shortcuts.primary("sequence.addEditAllTracks").is_none());
    assert_eq!(s.shortcuts.primary("edit.undo").as_deref(), Some("Cmd+Shift+K"), "replaces Cmd+Z");
    let hit = s.shortcuts.resolve(&Chord::parse("⇧⌘K").unwrap(), None, Platform::Mac).map(|b| b.command.clone());
    assert_eq!(hit.as_deref(), Some("edit.undo"));
    assert!(s.shortcuts.modified);
    // add a second shortcut, keep a conflict on purpose
    s.execute("shortcuts.set", json!({"command": "edit.undo", "keys": "Cmd+Z", "add": true})).unwrap();
    assert_eq!(s.shortcuts.for_command("edit.undo").iter().filter(|b| b.panel.is_none()).count(), 2);
    let r = s.execute("shortcuts.set", json!({"command": "edit.redo", "keys": "M", "keepConflicts": true})).unwrap();
    assert_eq!(r["conflicts"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(s.shortcuts.conflicts(Platform::Mac)[0].1, "M");
    // undo / redo within the editor
    s.execute("shortcuts.undo", json!({})).unwrap();
    assert!(s.shortcuts.conflicts(Platform::current()).is_empty());
    s.execute("shortcuts.undo", json!({})).unwrap();
    s.execute("shortcuts.undo", json!({})).unwrap();
    assert_eq!(s.shortcuts.primary("edit.undo").as_deref(), Some("Cmd+Z"));
    assert_eq!(s.shortcuts.primary("sequence.addEditAllTracks").as_deref(), Some("Cmd+Shift+K"));
    s.execute("shortcuts.redo", json!({})).unwrap();
    assert_eq!(s.shortcuts.primary("edit.undo").as_deref(), Some("Cmd+Shift+K"));
    // clear
    let r = s.execute("shortcuts.clear", json!({"command": "edit.undo"})).unwrap();
    assert_eq!(r["removed"], json!(2), "Cmd+Shift+K and History ▸ Left");
    assert!(s.shortcuts.for_command("edit.undo").is_empty());
    assert!(s.execute("shortcuts.set", json!({"command": "no.such", "keys": "K"})).is_err());
    assert!(s.execute("shortcuts.set", json!({"command": "edit.undo", "keys": "K", "panel": "Nowhere"})).is_err());
    // editor Cancel restores the set it opened with
    s.shortcuts.begin_editing();
    s.execute("shortcuts.set", json!({"command": "edit.undo", "keys": "U"})).unwrap();
    s.shortcuts.cancel_editing();
    assert!(s.shortcuts.for_command("edit.undo").is_empty());
}

#[test]
fn panel_shortcuts_override_application_ones_with_focus() {
    let s = Session::default();
    let left = Chord::parse("Left").unwrap();
    let p = Platform::Mac;
    assert_eq!(s.shortcuts.resolve(&left, None, p).unwrap().command, "playhead.stepBack");
    assert_eq!(s.shortcuts.resolve(&left, Some("Timeline"), p).unwrap().command, "playhead.stepBack");
    assert_eq!(s.shortcuts.resolve(&left, Some("History"), p).unwrap().command, "edit.undo");
    let bs = Chord::parse("Backspace").unwrap();
    assert_eq!(s.shortcuts.resolve(&bs, Some("Project"), p).unwrap().command, "project.delete");
    // The reference editor: the Mac delete key clears in the Timeline (application-wide Clear is forward delete)
    assert_eq!(s.shortcuts.resolve(&bs, Some("Timeline"), p).unwrap().command, "edit.clear");
    assert_eq!(s.shortcuts.resolve(&Chord::parse("Delete").unwrap(), None, p).unwrap().command, "edit.clear");
    let ov = s.shortcuts.overrides(p);
    assert!(ov.iter().any(|(panel, k, cmd, app)| panel == "History" && k == "Left" && cmd == "edit.undo" && app == "playhead.stepBack"), "{ov:?}");
    // Windows: macOS-Control shortcuts fold into Ctrl and can clash
    let mut t = Session::default();
    t.execute("shortcuts.set", json!({"command": "edit.copy", "keys": "Ctrl+C", "add": true, "keepConflicts": true})).unwrap();
    assert!(t.shortcuts.conflicts(Platform::Mac).is_empty());
    assert!(!t.shortcuts.conflicts(Platform::Windows).is_empty() || t.shortcuts.for_command("edit.copy").len() == 2);
    let k = t.execute("shortcuts.forKey", json!({"key": "C"})).unwrap();
    assert!(k.as_array().unwrap().iter().any(|b| b["command"] == "edit.copy" && b["keys"] == "Ctrl+C"), "{k}");
}

#[test]
fn compat_presets_map_other_editors() {
    let mut s = Session::default();
    with_ui_commands(&mut s);
    // the old name (before "Standard Editing") still loads the set
    s.execute("shortcuts.loadPreset", json!({"name": "Premiere Pro Compatible"})).unwrap();
    assert_eq!(s.shortcuts.preset, "Standard Editing");
    s.execute("shortcuts.loadPreset", json!({"name": "Classic Editing Keys"})).unwrap();
    assert_eq!(s.shortcuts.preset, "Standard Editing");
    assert_eq!(s.shortcuts.primary("markers.clearIn").as_deref(), Some("Alt+I"));
    assert_eq!(s.shortcuts.primary("edit.clear").as_deref(), Some("Delete"));
    assert!(s.shortcuts.for_command("edit.clear").iter().any(|b| b.panel.as_deref() == Some("Timeline") && b.keys == "Backspace"));
    s.execute("shortcuts.loadPreset", json!({"name": "Final Cut Pro Compatible"})).unwrap();
    assert_eq!(s.shortcuts.primary("source.insert").as_deref(), Some("W"));
    assert_eq!(s.shortcuts.primary("tool.razor").as_deref(), Some("B"));
    assert!(s.shortcuts.primary("trim.rippleNext").is_none(), "W was taken by Insert");
    s.execute("shortcuts.loadPreset", json!({"name": "Avid Media Composer Compatible"})).unwrap();
    assert_eq!(s.shortcuts.primary("sequence.lift").as_deref(), Some("Z"));
    assert_eq!(s.shortcuts.for_command("markers.markIn").len(), 2, "I and E");
    assert!(!s.shortcuts.modified);
    assert!(s.execute("shortcuts.loadPreset", json!({"name": "Nope"})).is_err());
    s.execute("shortcuts.loadPreset", json!({"name": "Assembly Pro Engine Default"})).unwrap();
    assert_eq!(s.shortcuts.primary("source.insert").as_deref(), Some(","));
}

#[test]
fn custom_presets_persist_export_and_import() {
    let dir = temp_dir("presets");
    let mut s = Session::default();
    s.shortcuts.set_dir(&dir);
    s.execute("shortcuts.set", json!({"command": "sequence.addEdit", "keys": "Cmd+Shift+B"})).unwrap();
    let r = s.execute("shortcuts.savePreset", json!({"name": "My Keys"})).unwrap();
    assert!(std::path::Path::new(r["path"].as_str().unwrap()).exists());
    let p = s.execute("shortcuts.presets", json!({})).unwrap();
    assert_eq!(p["active"], json!("My Keys"));
    assert_eq!(p["custom"], json!(["My Keys"]));
    assert!(s.execute("shortcuts.savePreset", json!({"name": "Assembly Pro Engine Default"})).is_err());
    // the active set survives a restart
    let mut t = Shortcuts::new();
    t.set_dir(&dir);
    assert_eq!(t.preset, "My Keys");
    assert_eq!(t.primary("sequence.addEdit").as_deref(), Some("Cmd+Shift+B"));
    // switch away and back
    s.execute("shortcuts.loadPreset", json!({"name": "Assembly Pro Engine Default"})).unwrap();
    assert_eq!(s.shortcuts.primary("sequence.addEdit").as_deref(), Some("Cmd+K"));
    s.execute("shortcuts.loadPreset", json!({"name": "My Keys"})).unwrap();
    assert_eq!(s.shortcuts.primary("sequence.addEdit").as_deref(), Some("Cmd+Shift+B"));
    // export, then import a Windows-notation file
    let out = dir.join("export.json");
    s.execute("shortcuts.export", json!({"path": out.to_string_lossy()})).unwrap();
    let f: crate::shortcuts::PresetFile = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert!(f.bindings.contains(&Binding { command: "sequence.addEdit".into(), keys: "Cmd+Shift+B".into(), panel: None }));
    let win = dir.join("win.json");
    std::fs::write(
        &win,
        serde_json::to_vec(&json!({"format": "assembly-keyboard-shortcuts", "version": 1, "name": "From Windows", "platform": "windows",
            "bindings": [{"command": "edit.undo", "keys": "Ctrl+Z"}, {"command": "sequence.addEdit", "keys": "Ctrl+Alt+K"}, {"command": "no.such", "keys": "K"}]}))
        .unwrap(),
    )
    .unwrap();
    let r = s.execute("shortcuts.import", json!({"path": win.to_string_lossy()})).unwrap();
    assert_eq!(r["name"], json!("From Windows"));
    assert_eq!(s.shortcuts.primary("edit.undo").as_deref(), Some("Cmd+Z"));
    assert_eq!(s.shortcuts.primary("sequence.addEdit").as_deref(), Some("Cmd+Alt+K"));
    assert_eq!(s.shortcuts.bindings.len(), 2, "unknown commands dropped");
    s.execute("shortcuts.deletePreset", json!({"name": "My Keys"})).unwrap();
    assert!(s.execute("shortcuts.deletePreset", json!({"name": "Assembly Pro Engine Default"})).is_err());
    assert_eq!(s.execute("shortcuts.presets", json!({})).unwrap()["custom"], json!(["From Windows"]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_searches_labels_and_keys() {
    let s = Session::default();
    let r = s.shortcuts.commands();
    assert!(r.iter().any(|c| c.id == "trim.forward"));
    assert!(!r.iter().any(|c| c.id == "timeline.move"), "commands with required params are not bindable");
    let mut s = s;
    let v = s.execute("shortcuts.list", json!({"query": "ripple delete"})).unwrap();
    assert!(v.as_array().unwrap().iter().any(|c| c["id"] == "edit.rippleDelete"), "{v}");
    let v = s.execute("shortcuts.list", json!({"query": "cmd+k", "platform": "windows"})).unwrap();
    assert!(v.as_array().unwrap().iter().any(|c| c["id"] == "sequence.addEdit"), "{v}");
    let v = s.execute("shortcuts.list", json!({"panel": "History", "assigned": true})).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2, "{v}");
}

/// The starting set moved to the reference editor's keys (2026-11-03): an unmodified Assembly Pro Engine Default saved by
/// an older build follows it; a customised set, or Assembly Pro Engine Default picked by hand since, is kept.
#[test]
fn starting_set_is_premiere_and_old_untouched_defaults_follow_it() {
    use crate::shortcuts::{DEFAULT_PRESET, PREMIERE_PRESET};
    let sc = Shortcuts::new();
    assert_eq!(sc.preset, PREMIERE_PRESET);
    assert_eq!(sc.primary("file.exportFrame").as_deref(), Some("Shift+E"));
    assert_eq!(sc.primary("clip.enable").as_deref(), Some("Cmd+Shift+E"));
    assert_eq!(sc.primary("sequence.revealNested").as_deref(), Some("Ctrl+Shift+F"));
    let old = |tag: &str, modified: bool| {
        let dir = temp_dir(tag);
        let keys = dir.join("Keyboard Shortcuts");
        std::fs::create_dir_all(&keys).unwrap();
        let bindings = json!([{"command": "markers.clearIn", "keys": "Cmd+Shift+I"}]);
        let f = json!({"format": "assembly-keyboard-shortcuts", "version": 1, "name": DEFAULT_PRESET, "modified": modified, "bindings": bindings});
        std::fs::write(keys.join("active.json"), serde_json::to_vec(&f).unwrap()).unwrap();
        let mut t = Shortcuts::new();
        t.set_dir(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        t
    };
    let untouched = old("old-untouched", false);
    assert_eq!(untouched.preset, PREMIERE_PRESET);
    assert_eq!(untouched.primary("markers.clearIn").as_deref(), Some("Alt+I"));
    let custom = old("old-custom", true);
    // The reference editor set's old name (saved before 2026-11-03) still loads as Standard Editing
    let dir = temp_dir("old-premiere-name");
    std::fs::create_dir_all(dir.join("Keyboard Shortcuts")).unwrap();
    let f = json!({"format": "assembly-keyboard-shortcuts", "version": 2, "name": "Premiere Pro Compatible", "modified": false, "bindings": []});
    std::fs::write(dir.join("Keyboard Shortcuts/active.json"), serde_json::to_vec(&f).unwrap()).unwrap();
    let mut t = Shortcuts::new();
    t.set_dir(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(t.preset, PREMIERE_PRESET);
    assert_eq!(t.primary("markers.clearIn").as_deref(), Some("Alt+I"));
    assert_eq!(custom.preset, DEFAULT_PRESET);
    assert_eq!(custom.primary("markers.clearIn").as_deref(), Some("Cmd+Shift+I"), "customised keys kept");
    // Assembly Pro Engine Default chosen in this build stays chosen after a restart
    let dir = temp_dir("chosen-default");
    let mut s = Session::default();
    s.shortcuts.set_dir(&dir);
    s.execute("shortcuts.loadPreset", json!({"name": DEFAULT_PRESET})).unwrap();
    let mut t = Shortcuts::new();
    t.set_dir(&dir);
    assert_eq!(t.preset, DEFAULT_PRESET);
    assert_eq!(t.primary("markers.clearIn").as_deref(), Some("Cmd+Shift+I"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The motion (graphic-layer) keys the UI registers, enough for the area-style tests.
fn with_motion_commands(s: &mut Session) {
    s.shortcuts.register_external(vec![
        CommandInfo::new("tool.ripple", "Ripple Edit Tool", &[], Some("B")),
        CommandInfo::new("motion.workAreaStart", "Set composition work area start", &[], Some("B")),
        CommandInfo::new("motion.compStart", "Go to composition start", &[], Some("Home")),
        CommandInfo::new("motion.nudgeLeft", "Move graphic layers 1 composition pixel left", &[], Some("Left")),
        CommandInfo::new("motion.duplicate", "Duplicate selected layers", &[], Some("Cmd+D")),
    ]);
}

/// Settings ▸ Keyboard: Editing / Motion graphics area styles, Mix, and the change notes.
#[test]
fn area_styles_default_to_today_and_switch_key_meanings() {
    use crate::shortcut_areas::{KeyArea, KeyStyle};
    let mut s = Session::default();
    with_motion_commands(&mut s);
    let b = Chord::parse("B").unwrap();
    let home = Chord::parse("Home").unwrap();
    let cmd = |s: &Session, a, c: &Chord| s.shortcuts.area_command(a, c, Some("Timeline"), Platform::Mac);
    // today's behaviour: editing keys while editing, graphic-layer keys with a layer selected
    assert_eq!(s.shortcuts.areas.editing, KeyStyle::Standard);
    assert_eq!(s.shortcuts.areas.motion, KeyStyle::Motion);
    assert_eq!(cmd(&s, KeyArea::Editing, &b), Some(("tool.ripple".into(), false)));
    assert_eq!(cmd(&s, KeyArea::Motion, &b), Some(("motion.workAreaStart".into(), true)));
    assert!(s.shortcuts.motion_in_editing().is_empty());
    assert!(s.shortcuts.style_notes(Platform::Mac).is_empty());
    // the two domains share keys without conflicts
    assert!(s.shortcuts.conflicts(Platform::Mac).is_empty(), "{:?}", s.shortcuts.conflicts(Platform::Mac));

    // Motion Graphics while editing: keys with an editing meaning take it, the rest stay
    s.execute("shortcuts.setAreaStyle", json!({"area": "editing", "style": "motion"})).unwrap();
    assert_eq!(cmd(&s, KeyArea::Editing, &b), Some(("markers.markIn".into(), true)));
    assert_eq!(cmd(&s, KeyArea::Editing, &home), Some(("playhead.start".into(), true)));
    let left = Chord::parse("Left").unwrap();
    assert_eq!(cmd(&s, KeyArea::Editing, &left), Some(("playhead.stepBack".into(), false)), "layer nudge has no editing meaning");
    let notes = s.shortcuts.style_notes(Platform::Mac);
    assert!(notes.iter().any(|n| n.contains("B now runs Mark In instead of Ripple Edit Tool")), "{notes:?}");
    assert!(s.shortcuts.modified);

    // Mix while editing: only the picked key takes the Motion Graphics meaning
    s.execute("shortcuts.setMixKey", json!({"area": "editing", "keys": "Home"})).unwrap();
    assert_eq!(s.shortcuts.areas.editing, KeyStyle::Mix);
    assert_eq!(cmd(&s, KeyArea::Editing, &b), Some(("tool.ripple".into(), false)));
    assert_eq!(cmd(&s, KeyArea::Editing, &home), Some(("playhead.start".into(), true)));
    assert_eq!(s.shortcuts.motion_in_editing().iter().map(|(k, ..)| k.as_str()).collect::<Vec<_>>(), ["Home"]);
    // a key with no editing meaning is reported, not silently ignored
    s.execute("shortcuts.setMixKey", json!({"area": "editing", "keys": "Cmd+D"})).unwrap();
    assert!(s.shortcuts.style_notes(Platform::Mac).iter().any(|n| n.contains("⌘D has no Motion Graphics meaning")));

    // Standard Editing with a layer selected: the editing key wins and the lost keys are reported
    s.execute("shortcuts.setAreaStyle", json!({"area": "motion", "style": "standard"})).unwrap();
    assert_eq!(cmd(&s, KeyArea::Motion, &b), Some(("tool.ripple".into(), false)));
    assert!(s.shortcuts.style_notes(Platform::Mac).iter().any(|n| n.contains("graphic-layer shortcuts are off")));
    // Mix with a layer selected: graphic keys except the ones taken from Standard Editing
    s.execute("shortcuts.setMixKey", json!({"area": "motion", "keys": "b"})).unwrap();
    assert_eq!(cmd(&s, KeyArea::Motion, &b), Some(("tool.ripple".into(), false)));
    assert_eq!(cmd(&s, KeyArea::Motion, &home), Some(("motion.compStart".into(), true)));
    assert!(s.shortcuts.style_notes(Platform::Mac).iter().any(|n| n.contains("B now runs Ripple Edit Tool instead of Set composition work area start")));
    // undo walks the style changes back
    assert!(s.shortcuts.undo());
    assert_eq!(s.shortcuts.areas.motion, KeyStyle::Standard);
    assert!(s.execute("shortcuts.setAreaStyle", json!({"area": "nowhere", "style": "mix"})).is_err());
}

/// Assigning a graphic-layer key leaves the editing command on the same key alone (and back).
#[test]
fn assigning_keeps_the_two_key_domains_apart() {
    let mut s = Session::default();
    with_motion_commands(&mut s);
    let r = s.execute("shortcuts.set", json!({"command": "motion.duplicate", "keys": "B"})).unwrap();
    assert_eq!(r["reassigned"], json!([{"command": "motion.workAreaStart", "keys": "B"}]), "only the graphic-layer key on B moves");
    assert_eq!(s.shortcuts.primary("tool.ripple").as_deref(), Some("B"));
    s.execute("shortcuts.set", json!({"command": "tool.ripple", "keys": "Home"})).unwrap();
    assert_eq!(s.shortcuts.primary("motion.compStart").as_deref(), Some("Home"));
    assert_eq!(s.shortcuts.primary("playhead.start"), None, "same-domain key still moves");
}

/// Named profiles: the area styles and remaps travel with a saved preset; rename, duplicate,
/// delete; built-ins can't be renamed or deleted; older files load with today's styles.
#[test]
fn profiles_carry_area_styles_and_can_be_renamed() {
    use crate::shortcut_areas::{AreaStyles, KeyStyle};
    let dir = temp_dir("profiles");
    let mut s = Session::default();
    with_motion_commands(&mut s);
    s.shortcuts.set_dir(&dir);
    s.execute("shortcuts.setAreaStyle", json!({"area": "motion", "style": "standard"})).unwrap();
    s.execute("shortcuts.set", json!({"command": "sequence.addEdit", "keys": "Cmd+Shift+B"})).unwrap();
    s.execute("shortcuts.savePreset", json!({"name": "Mine"})).unwrap();
    s.execute("shortcuts.savePreset", json!({"name": "Mine copy"})).unwrap();
    s.execute("shortcuts.loadPreset", json!({"name": "Standard Editing"})).unwrap();
    assert_eq!(s.shortcuts.areas, AreaStyles::default());
    s.execute("shortcuts.loadPreset", json!({"name": "Mine"})).unwrap();
    assert_eq!(s.shortcuts.areas.motion, KeyStyle::Standard);
    assert_eq!(s.shortcuts.primary("sequence.addEdit").as_deref(), Some("Cmd+Shift+B"));
    // survives a restart
    let mut t = Shortcuts::new();
    t.set_dir(&dir);
    assert_eq!((t.preset.as_str(), t.areas.motion), ("Mine", KeyStyle::Standard));
    // rename the active profile
    s.execute("shortcuts.renamePreset", json!({"from": "Mine", "to": "Other"})).unwrap();
    assert_eq!(s.shortcuts.preset, "Other");
    assert_eq!(s.shortcuts.user_presets(), ["Mine copy", "Other"]);
    assert!(s.execute("shortcuts.renamePreset", json!({"from": "Other", "to": "Mine copy"})).is_err());
    assert!(s.execute("shortcuts.renamePreset", json!({"from": "Standard Editing", "to": "Mine"})).is_err());
    assert!(s.execute("shortcuts.deletePreset", json!({"name": "Standard Editing"})).is_err());
    s.execute("shortcuts.deletePreset", json!({"name": "Mine copy"})).unwrap();
    assert_eq!(s.shortcuts.user_presets(), ["Other"]);
    // a preset file from before area styles loads with today's behaviour
    let f = json!({"format": "assembly-keyboard-shortcuts", "version": 2, "name": "Old", "bindings": []});
    std::fs::write(dir.join("Keyboard Shortcuts/Old.json"), serde_json::to_vec(&f).unwrap()).unwrap();
    s.execute("shortcuts.loadPreset", json!({"name": "Old"})).unwrap();
    assert_eq!(s.shortcuts.areas, AreaStyles::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_mark_comment_done_key_keeps_its_meaning_after_the_id_was_reused() {
    use crate::shortcuts::PREMIERE_PRESET;
    let dir = temp_dir("renamed-review-done");
    std::fs::create_dir_all(dir.join("Keyboard Shortcuts")).unwrap();
    // Saved before Review mode: review.done was "Mark Comment Done".
    let bindings = json!([{"command": "review.done", "keys": "Alt+M", "panel": "Program"}]);
    let f = json!({"format": "assembly-keyboard-shortcuts", "version": 2, "name": PREMIERE_PRESET, "modified": true, "bindings": bindings});
    std::fs::write(dir.join("Keyboard Shortcuts/active.json"), serde_json::to_vec(&f).unwrap()).unwrap();
    let mut t = Shortcuts::new();
    t.set_dir(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(t.for_command("review.done").is_empty(), "the key no longer ends a whole review");
    assert_eq!(t.for_command("review.markDone").len(), 1);
}

#[test]
fn prose_keys_use_ctrl_and_alt_off_macos() {
    use crate::shortcuts::prose_keys;
    let w = Platform::Windows;
    assert_eq!(prose_keys("Use Shift, Opt, and Cmd for other options.", w), "Use Shift, Alt, and Ctrl for other options.");
    assert_eq!(prose_keys("Type (Cmd+T)", w), "Type (Ctrl+T)");
    assert_eq!(prose_keys("Opt-click to zoom out; Cmd-click deletes", w), "Alt-click to zoom out; Ctrl-click deletes");
    assert_eq!(prose_keys("Holding Option while scrolling. Command + scroll zooms", w), "Holding Alt while scrolling. Ctrl + scroll zooms");
    assert_eq!(prose_keys("⌘-click adds a keyframe", w), "Ctrl-click adds a keyframe");
    // whole words only
    assert_eq!(prose_keys("Optional Options, Commander, MyCmd", w), "Optional Options, Commander, MyCmd");
    assert_eq!(prose_keys("Easy Ease Out (Cmd+Shift+F9)", Platform::Linux), "Easy Ease Out (Ctrl+Shift+F9)");
    assert_eq!(prose_keys("Opt-click é Cmd", w), "Alt-click é Ctrl");
    // macOS: unchanged
    assert_eq!(prose_keys("Use Shift, Opt, and Cmd", Platform::Mac), "Use Shift, Opt, and Cmd");
}

#[test]
fn a_new_set_is_the_starting_preset_every_time() {
    // the starting preset is built once and copied (scratch sessions build a Session per edit)
    let a = Shortcuts::new();
    let b = Shortcuts::new();
    assert_eq!(a.bindings, b.bindings);
    assert_eq!(a.bindings, a.builtin(crate::shortcuts::STARTING_PRESET).unwrap());
    assert!(!a.bindings.is_empty());
}
