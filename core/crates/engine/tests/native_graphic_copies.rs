//! B1: razor halves, pasted and Alt-dragged copies of a native graphic get their own
//! composition, so editing one never changes the other; undo restores exactly.
use assembly_engine::{Session, podcast_graphics};
use assembly_project::{ClipId, ItemId};
use assembly_time::Tick;
use serde_json::json;

fn fixture() -> (Session, ClipId, ItemId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2,"audio":1})).unwrap();
    let added = s.execute("podcast.graphic.add", json!({"title":"Copy me"})).unwrap();
    (s, ClipId(added["clip"].as_u64().unwrap()), ItemId(added["item"].as_u64().unwrap()))
}

/// (clip, item) of every native graphic clip in the active sequence, in time order.
fn natives(s: &Session) -> Vec<(ClipId, ItemId)> {
    let q = s.active_sequence().unwrap();
    let mut v: Vec<_> =
        q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| s.project.podcast_graphics.contains_key(&c.item)).map(|c| (c.start, c.id, c.item)).collect();
    v.sort();
    v.into_iter().map(|(_, c, i)| (c, i)).collect()
}

fn name(s: &Session, item: ItemId) -> String {
    podcast_graphics::describe(s, item).unwrap()["layers"][0]["name"].as_str().unwrap().to_owned()
}

fn rename(s: &mut Session, item: ItemId, to: &str) -> ItemId {
    let r = s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.rename","params":{"layer":"#1","name":to}}]})).unwrap();
    ItemId(r["item"].as_u64().unwrap())
}

fn assert_independent(s: &mut Session, a: ItemId, b: ItemId) {
    assert_ne!(a, b, "copies must not share a composition");
    assert_eq!(s.project.podcast_graphics[&a], s.project.podcast_graphics[&b], "the copy starts identical");
    let original = name(s, b);
    rename(s, a, "Edited A");
    assert_eq!(name(s, a), "Edited A");
    assert_eq!(name(s, b), original, "editing one copy must not change the other");
    rename(s, b, "Edited B");
    assert_eq!(name(s, a), "Edited A");
}

#[test]
fn razor_halves_are_independent_and_undo_restores_exactly() {
    for command in ["timeline.razor", "sequence.addEdit"] {
        let (mut s, clip, item) = fixture();
        let before = s.project.clone();
        let params = if command == "timeline.razor" {
            json!({"time":Tick::from_seconds_f64(3.0).0,"clip":clip.0})
        } else {
            json!({"time":Tick::from_seconds_f64(3.0).0})
        };
        s.execute(command, params).unwrap();
        let n = natives(&s);
        assert_eq!(n.len(), 2, "{command} cuts the graphic");
        assert_eq!(n[0], (clip, item), "the left half keeps the original");
        assert_independent(&mut s, n[0].1, n[1].1);
        s.undo();
        s.undo();
        s.undo();
        assert_eq!(*s.project, *before, "undo restores the shared-nothing original exactly");
    }
}

#[test]
fn pasted_copy_is_independent() {
    let (mut s, clip, item) = fixture();
    s.state.selection = vec![clip];
    s.execute("edit.copy", json!({})).unwrap();
    s.set_playhead(Tick::from_seconds_f64(10.0));
    s.execute("edit.paste", json!({})).unwrap();
    let n = natives(&s);
    assert_eq!(n.len(), 2);
    assert_eq!(n[0], (clip, item));
    assert_eq!(s.project.item(n[1].1).unwrap().name, s.project.item(item).unwrap().name, "the copy keeps the clip's name");
    assert_independent(&mut s, n[1].1, item);
    s.undo();
    s.undo();
    s.undo();
    assert_eq!(natives(&s), vec![(clip, item)]);
    assert!(!s.project.podcast_graphics.contains_key(&n[1].1), "undo removes the copied composition");
}

#[test]
fn alt_drag_duplicates_into_an_independent_copy() {
    let (mut s, clip, item) = fixture();
    let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
    s.execute("timeline.move", json!({"moves":[{"clip":clip.0,"track":track.0,"time":Tick::from_seconds_f64(12.0).0}],"copy":true})).unwrap();
    let n = natives(&s);
    assert_eq!(n.len(), 2, "Alt-drag leaves the original and adds a copy");
    assert_eq!(n[0], (clip, item));
    assert_eq!(s.state.selection, vec![n[1].0], "the copy is selected");
    assert_independent(&mut s, n[1].1, item);
    s.undo();
    s.undo();
    s.undo();
    assert_eq!(natives(&s), vec![(clip, item)]);
}
