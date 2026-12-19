use super::*;
use assembly_project::ClipId;

fn session() -> (Session, ItemId, Vec<u64>) {
    let mut s = Session::default();
    s.open_test_fixture().expect("fixture");
    let main = s.state.active_sequence.expect("a sequence");
    s.execute("metadata.set", json!({"item": main.0, "fields": {"appa.edit": "Soup", "appa.version": "4", "appa.versionParent": "3"}})).expect("tag");
    let clips: Vec<u64> = s.active_sequence().map(|q| q.all_tracks().flat_map(|t| t.items.iter().map(|c| c.id.0)).collect()).unwrap_or_default();
    assert!(clips.len() >= 2, "the fixture has clips");
    (s, main, clips)
}

fn name(s: &Session, seq: ItemId, clip: u64) -> Option<String> {
    s.project.sequence(seq)?.all_tracks().flat_map(|t| t.items.iter()).find(|c| c.id == ClipId(clip)).map(|c| c.name.clone())
}

fn rename(s: &mut Session, clip: u64, to: &str) {
    s.execute("clip.rename", json!({"clip": clip, "name": to})).expect("rename");
}

/// Chat's change goes into a side option; the user's timeline, tab and playhead stay. The user edits meanwhile;
/// Apply puts both into the user's version, removes the option and its letter, as one undo step.
#[test]
fn chat_edits_an_option_and_apply_combines_both_in_one_undo() {
    let (mut s, main, clips) = session();
    let (a, b) = (clips[0], clips[1]);
    let old = name(&s, main, a);
    let option = ensure(&mut s, main).expect("option");
    assert_eq!(ensure(&mut s, main).expect("same"), option, "one option per version");
    let base = s.project.sequence(option).cloned().expect("base");
    run_in(&mut s, option, |s| rename(s, a, "Chat's name"));
    assert_eq!(s.state.active_sequence, Some(main), "the user's tab stays");
    assert_eq!(name(&s, main, a), old, "the live timeline is untouched");
    assert_eq!(name(&s, option, a).as_deref(), Some("Chat's name"));
    assert_eq!(tag(&s.project, main, "appa.option"), Some("A"));
    assert_eq!(tag(&s.project, option, "appa.option"), Some("B"));
    assert_eq!(parent(&s.project, option), Some(3), "a side option: same parent");
    assert_eq!(number(&s.project, option), Some(5));
    // the user keeps editing their version
    rename(&mut s, b, "Mine");
    let st = status(&s.project, option, Some(&base)).expect("status");
    assert_eq!((st["combine"].as_bool(), st["userChanged"].as_bool()), (Some(true), Some(true)), "{st}");
    assert!(st["conflicts"].as_array().is_some_and(Vec::is_empty), "{st}");
    let depth = s.history.undo.len();
    let out = apply(&mut s, option, Some(&base)).expect("apply");
    assert_eq!(out["combined"], true, "{out}");
    assert_eq!(s.history.undo.len(), depth + 1, "one undo step");
    assert_eq!(name(&s, main, a).as_deref(), Some("Chat's name"));
    assert_eq!(name(&s, main, b).as_deref(), Some("Mine"), "the user's edit is kept");
    assert!(s.project.item(option).is_none(), "the option is gone");
    assert_eq!(tag(&s.project, main, "appa.option"), None, "v4 again, not v4 A");
    assert!(pending(&s.project, main).is_none());
    s.execute("edit.undo", json!({})).expect("undo");
    assert!(s.project.item(option).is_some(), "Undo brings the option back");
    assert_eq!(name(&s, main, a), old);
}

/// Both changed the same clip: the status names it before Apply, and Chat's version of it wins.
#[test]
fn a_clip_both_changed_is_named_and_chats_version_wins() {
    let (mut s, main, clips) = session();
    let a = clips[0];
    let option = ensure(&mut s, main).expect("option");
    let base = s.project.sequence(option).cloned().expect("base");
    run_in(&mut s, option, |s| rename(s, a, "Chat's name"));
    rename(&mut s, a, "Mine");
    let st = status(&s.project, option, Some(&base)).expect("status");
    assert_eq!(st["conflicts"], json!(["Chat's name"]), "{st}");
    apply(&mut s, option, Some(&base)).expect("apply");
    assert_eq!(name(&s, main, a).as_deref(), Some("Chat's name"));
}

/// Cancel: the option and its letter go, the user's version is as they left it, one undo step.
#[test]
fn cancel_removes_the_option() {
    let (mut s, main, clips) = session();
    let option = ensure(&mut s, main).expect("option");
    run_in(&mut s, option, |s| rename(s, clips[0], "Chat's name"));
    let depth = s.history.undo.len();
    cancel(&mut s, option).expect("cancel");
    assert_eq!(s.history.undo.len(), depth + 1);
    assert!(s.project.item(option).is_none());
    assert_eq!(tag(&s.project, main, "appa.option"), None);
    assert_ne!(name(&s, main, clips[0]).as_deref(), Some("Chat's name"));
    assert!(cancel(&mut s, option).is_err(), "nothing waits any more");
}

/// Without the starting point (the app was reopened), Apply makes Chat's option the main version: the user's version
/// is hidden, never lost, and the tab shows the option.
#[test]
fn apply_without_a_base_makes_the_option_the_main_branch() {
    let (mut s, main, clips) = session();
    let option = ensure(&mut s, main).expect("option");
    run_in(&mut s, option, |s| rename(s, clips[0], "Chat's name"));
    let out = apply(&mut s, option, None).expect("apply");
    assert_eq!(out["picked"], true, "{out}");
    assert_eq!(tag(&s.project, option, "appa.optionPicked"), Some("1"));
    assert_eq!(tag(&s.project, main, "appa.setAside"), Some("1"));
    assert_eq!(s.state.active_sequence, Some(option));
    assert!(s.state.open_sequences.contains(&option) && !s.state.open_sequences.contains(&main));
    assert!(pending(&s.project, main).is_none());
}

/// An untagged sequence becomes v1 of an edit named after it first.
#[test]
fn an_untagged_sequence_becomes_v1_first() {
    let mut s = Session::default();
    s.open_test_fixture().expect("fixture");
    let main = s.state.active_sequence.expect("a sequence");
    let option = ensure(&mut s, main).expect("option");
    assert_eq!(number(&s.project, main), Some(1));
    assert_eq!(number(&s.project, option), Some(2));
    assert_eq!(edit_of(&s.project, option), edit_of(&s.project, main));
}

/// Two timelines whose clips would overlap after combining cannot be combined.
#[test]
fn overlapping_clips_cannot_be_combined() {
    let (s, main, _) = session();
    let base = s.project.sequence(main).cloned().expect("seq");
    let mut user = base.clone();
    let mut chat = base.clone();
    // the user moves the first clip of a track onto the second; Chat changes the second clip's length
    let track = user.video_tracks.iter().position(|t| t.items.len() >= 2);
    let Some(t) = track else { return };
    let second = user.video_tracks[t].items[1].start;
    user.video_tracks[t].items[0].start = second;
    chat.video_tracks[t].items[1].name = "Chat".into();
    assert!(merge(&base, &user, &chat).is_err());
}
