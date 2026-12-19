use serde_json::{Value, json};

use crate::Session;
use crate::revisions::{Object, under};
use assembly_project::{ItemId, NoteStatus, NoteTarget, Reach, Shape};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn notes(s: &Session) -> Vec<assembly_project::RevisionNote> {
    s.active_sequence().unwrap().notes.clone()
}

/// A caption at the playhead, its id; the playhead then moves past it for the next one.
fn caption(s: &mut Session, text: &str) -> u64 {
    let id = s.execute("captions.add", json!({"text": text})).unwrap()["caption"].as_u64().unwrap();
    let end = s.active_sequence().unwrap().find_caption(assembly_project::ClipId(id)).unwrap().1.end();
    s.execute("playhead.set", json!({"time": end.0 + 1})).unwrap();
    id
}

fn top_clip(s: &Session) -> u64 {
    let t = s.playhead();
    let q = s.active_sequence().unwrap();
    q.video_tracks.iter().rev().find_map(|tr| tr.item_at(t)).unwrap().id.0
}

#[test]
fn notes_add_edit_close_and_undo_one_step_each() {
    let mut s = demo();
    let clip = top_clip(&s);
    let undo = s.history.undo.len();
    let r = s
        .execute(
            "revision.add",
            json!({"text":"Warmer here","target":{"kind":"clip","id":clip},"mark":{"shape":"box","points":[[0.1,0.1],[0.4,0.4]]},"refs":["https://example.com/look", " "]}),
        )
        .unwrap();
    let id = r["note"].as_u64().unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    let n = &notes(&s)[0];
    assert_eq!((n.id, n.text.as_str(), n.reach, n.start), (1, "Warmer here", Reach::Shot, s.playhead()), "a video clip suggests its shot");
    assert_eq!(n.refs, vec!["https://example.com/look".to_string()], "blank refs are dropped");
    assert!(matches!(&n.target, Some(NoteTarget::Clip { id, .. }) if *id == clip));
    assert_eq!(r["added"]["reachWords"], "to the next cut");

    s.execute("revision.set", json!({"id":id,"reach":"video","text":"Warmer everywhere"})).unwrap();
    assert_eq!((notes(&s)[0].reach, notes(&s)[0].text.as_str()), (Reach::Video, "Warmer everywhere"));
    s.execute("revision.close", json!({"id":id})).unwrap();
    assert_eq!(notes(&s)[0].status, NoteStatus::Done);
    let listed = s.execute("revision.list", json!({"open":true})).unwrap();
    assert_eq!((listed["open"].as_u64(), listed["done"].as_u64(), listed["notes"].as_array().unwrap().len()), (Some(0), Some(1), 0));
    s.execute("revision.close", json!({"id":id,"done":false})).unwrap();
    assert_eq!(notes(&s)[0].status, NoteStatus::Open);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(notes(&s)[0].status, NoteStatus::Done);
    s.execute("revision.remove", json!({"id":id})).unwrap();
    assert!(notes(&s).is_empty());
    assert!(s.execute("revision.set", json!({"id":id,"text":"x"})).is_err(), "a removed note is gone");
    assert!(s.execute("revision.add", json!({"reach":"sideways"})).is_err());
    assert!(s.execute("revision.add", json!({"target":{"kind":"clip","id":999_999}})).is_err());
}

#[test]
fn a_rough_pen_stroke_is_stored_snapped() {
    let mut s = demo();
    let ring: Vec<Value> = (0..=36)
        .map(|i| {
            let a = f64::from(i) / 36.0 * std::f64::consts::TAU;
            json!([0.5 + 0.2 * a.cos(), 0.5 + 0.15 * a.sin()])
        })
        .collect();
    s.execute("revision.add", json!({"mark":{"shape":"pen","points":ring}})).unwrap();
    let m = notes(&s)[0].mark.clone().unwrap();
    assert_eq!((m.shape, m.points.len()), (Shape::Circle, 2));
    assert_eq!(notes(&s)[0].reach, Reach::Frame, "nothing named: this frame");
}

#[test]
fn the_pen_finds_the_caption_over_the_clip_and_suggests_while_it_is_on_screen() {
    let mut s = demo();
    let cap = caption(&mut s, "Hello there everyone");
    let at = s.active_sequence().unwrap().find_caption(assembly_project::ClipId(cap)).unwrap().1.start;
    s.execute("playhead.set", json!({"time": at.0})).unwrap();
    let found = s.execute("revision.objects", json!({})).unwrap();
    let kinds: Vec<&str> = found["candidates"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"caption"), "captions are on top: {found}");
    assert!(kinds.contains(&"clip"));
    let b: Vec<f64> = found["candidates"][0]["bounds"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(b[1] > 0.5 && b[3] <= 1.0 && b[0] < b[2], "a caption sits in the lower part: {b:?}");
    // Circling the caption picks it for sure; circling the whole frame is a question between the two.
    let tight = s.execute("revision.objects", json!({"area":[b[0]-0.01,b[1]-0.01,b[2]+0.01,b[3]+0.01]})).unwrap();
    assert_eq!((tight["candidates"][0]["kind"].as_str(), tight["sure"].as_bool()), (Some("caption"), Some(true)), "{tight}");
    let wide = s.execute("revision.objects", json!({"area":[0.02,0.02,0.98,0.98]})).unwrap();
    assert_eq!(wide["candidates"][0]["kind"], "clip", "the whole frame fits the clip best: {wide}");
    // The caption note reaches "while it is on screen".
    let id = s.execute("revision.add", json!({"target":{"kind":"caption","id":cap}})).unwrap()["note"].as_u64().unwrap();
    let r = s.execute("revision.reaches", json!({"id":id})).unwrap();
    assert_eq!(r["suggested"], "scene");
    let scene = r["options"].as_array().unwrap().iter().find(|o| o["reach"] == "scene").unwrap().clone();
    let c = s.active_sequence().unwrap().find_caption(assembly_project::ClipId(cap)).unwrap().1.clone();
    assert_eq!((scene["from"].as_i64(), scene["to"].as_i64()), (Some(c.start.0), Some(c.end().0)));
    assert!(scene["words"].as_str().unwrap().starts_with("while Caption"), "{scene}");
    let like = r["options"].as_array().unwrap().iter().find(|o| o["reach"] == "likeThis").unwrap().clone();
    assert_eq!(like["words"], "every caption");
}

#[test]
fn under_ranks_by_fit_and_asks_when_two_fit_alike() {
    let o = |id, b| Object { target: NoteTarget::Clip { id, name: format!("c{id}") }, bounds: b };
    let (hits, sure) = under(vec![o(1, [0.0, 0.0, 1.0, 1.0]), o(2, [0.4, 0.4, 0.6, 0.6])], [0.38, 0.38, 0.62, 0.62]);
    assert_eq!((hits.len(), sure), (2, true));
    assert!(matches!(hits[0].target, NoteTarget::Clip { id: 2, .. }));
    let (hits, sure) = under(vec![o(1, [0.0, 0.0, 0.5, 0.5]), o(2, [0.0, 0.0, 0.5, 0.55])], [0.0, 0.0, 0.5, 0.5]);
    assert_eq!((hits.len(), sure), (2, false));
    let (hits, _) = under(vec![o(1, [0.0, 0.0, 0.2, 0.2])], [0.5, 0.5, 0.6, 0.6]);
    assert!(hits.is_empty(), "nothing under the pen");
    // A dot picks the smallest object under it.
    let (hits, _) = under(vec![o(1, [0.0, 0.0, 1.0, 1.0]), o(2, [0.4, 0.4, 0.6, 0.6])], [0.5, 0.5, 0.5, 0.5]);
    assert!(matches!(hits[0].target, NoteTarget::Clip { id: 2, .. }));
}

#[test]
fn chat_proposes_the_user_confirms_and_apply_lands_one_new_version_in_one_undo() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    let cap = caption(&mut s, "Helo world");
    let other = caption(&mut s, "Keep this");
    let at = s.active_sequence().unwrap().find_caption(assembly_project::ClipId(cap)).unwrap().1.start;
    let a = s.execute("revision.add", json!({"start":at.0,"text":"typo","target":{"kind":"caption","id":cap}})).unwrap()["note"].as_u64().unwrap();
    let b = s.execute("revision.add", json!({"text":"bolder?","target":{"kind":"caption","id":other}})).unwrap()["note"].as_u64().unwrap();
    let c = s.execute("revision.add", json!({"text":"make it pop"})).unwrap()["note"].as_u64().unwrap();
    let d = s.execute("revision.add", json!({"text":"remove that person"})).unwrap()["note"].as_u64().unwrap();

    // Bad answers are refused before any card shows.
    assert!(
        s.execute("revision.propose", json!({"id":a,"commands":[{"id":"captions.setText","params":{"caption":cap,"text":"Hello world"}}]})).is_err(),
        "needs a summary"
    );
    assert!(s.execute("revision.propose", json!({"id":a,"summary":"x","commands":[{"id":"file.save","params":{}}]})).is_err(), "no files");
    assert!(s.execute("revision.propose", json!({"id":a,"summary":"x","commands":[{"id":"revision.close","params":{"id":a}}]})).is_err());
    assert!(
        s.execute("revision.propose", json!({"id":a,"summary":"x","commands":[{"id":"captions.setText","params":{"caption":424_242,"text":"y"}}]})).is_err(),
        "dry run fails"
    );
    assert!(s.execute("revision.propose", json!({"id":c,"question":"Pop how?","cannot":"no"})).is_err(), "one answer only");

    let fix = json!([{"id":"captions.setText","params":{"caption":cap,"text":"Hello world"}}]);
    s.execute("revision.propose", json!({"id":a,"summary":"Caption 1: \u{201c}Helo\u{201d} to \u{201c}Hello\u{201d}","commands":fix})).unwrap();
    s.execute(
        "revision.propose",
        json!({"id":b,"summary":"Caption 2 text in capitals","commands":[{"id":"captions.setText","params":{"caption":other,"text":"KEEP THIS"}}]}),
    )
    .unwrap();
    s.execute("revision.propose", json!({"id":c,"question":"Brighter colours, or a bigger title?"})).unwrap();
    s.execute("revision.propose", json!({"id":d,"cannot":"Removing a person needs new pixels, which Assembly Pro does not make."})).unwrap();
    assert!(notes(&s).iter().all(|n| n.status == NoteStatus::Shown));
    let text = |s: &Session, id: u64| s.active_sequence().unwrap().find_caption(assembly_project::ClipId(id)).unwrap().1.text.clone();
    assert_eq!(text(&s, cap), "Helo world", "a proposal changes nothing");

    // Real before/after frames from an isolated copy.
    let pv = s.execute("revision.preview", json!({"id":a,"width":160,"height":90})).unwrap();
    assert_eq!((pv["before"]["mimeType"].as_str(), pv["after"]["mimeType"].as_str()), (Some("image/png"), Some("image/png")));
    assert!(pv["before"]["data"] != pv["after"]["data"], "the caption text changed in the after frame");
    assert!(s.execute("revision.preview", json!({"id":c})).unwrap()["after"].is_null(), "a question has no after");

    // Confirm one, skip one, then Apply: only the confirmed change lands.
    s.execute("revision.confirm", json!({"id":a})).unwrap();
    s.execute("revision.skip", json!({"id":b})).unwrap();
    assert_eq!(notes(&s).iter().find(|n| n.id == b).unwrap().status, NoteStatus::Open);
    assert!(notes(&s).iter().find(|n| n.id == b).unwrap().proposal.is_none());
    let undo = s.history.undo.len();
    let r = s.execute("revision.apply", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let v2 = assembly_project::ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!((r["version"].as_u64(), r["parent"].as_u64()), (Some(2), Some(1)));
    assert_eq!(s.state.active_sequence, Some(v2), "the new version opens in place");
    assert!(s.state.open_sequences.contains(&v2) && !s.state.open_sequences.contains(&seq));
    assert_eq!(text(&s, cap), "Hello world");
    let meta = &s.project.item(v2).unwrap().metadata;
    assert_eq!((meta["appa.version"].as_str(), meta["appa.versionParent"].as_str()), ("2", "1"));
    assert_eq!(s.project.item(seq).unwrap().metadata["appa.version"], "1", "the old sequence became v1 of the edit");
    assert_eq!(s.project.sequence(seq).unwrap().caption_tracks[0].captions.iter().find(|c| c.id.0 == cap).unwrap().text, "Helo world", "v1 is untouched");
    // Open notes follow into the new version, same ids; the applied note says where it landed.
    let carried = notes(&s);
    assert_eq!(carried.len(), 4);
    let applied = carried.iter().find(|n| n.id == a).unwrap();
    assert_eq!((applied.status, applied.applied_in), (NoteStatus::Applied, Some(2)));
    assert_eq!(carried.iter().find(|n| n.id == c).unwrap().status, NoteStatus::Shown, "the question still waits");
    assert_eq!(s.execute("revision.list", json!({})).unwrap()["open"].as_u64(), Some(3), "an applied note is no longer a to-do");
    assert!(s.execute("revision.apply", json!({})).is_err(), "nothing confirmed is left");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.state.active_sequence, Some(seq));
    assert!(s.project.item(v2).is_none(), "undo removes the new version");
    assert_eq!(text(&s, cap), "Helo world");
}

#[test]
fn confirm_all_lands_every_shown_change_together_in_a_version_of_the_edit() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    s.execute("metadata.set", json!({"item":seq.0,"fields":{"appa.edit":"Episode","appa.version":"4"}})).unwrap();
    let one = caption(&mut s, "one");
    let two = caption(&mut s, "two");
    for (cap, text) in [(one, "One"), (two, "Two")] {
        let id = s.execute("revision.add", json!({"target":{"kind":"caption","id":cap}})).unwrap()["note"].as_u64().unwrap();
        s.execute("revision.propose", json!({"id":id,"summary":"Capitalise","commands":[{"id":"captions.setText","params":{"caption":cap,"text":text}}]}))
            .unwrap();
    }
    let undo = s.history.undo.len();
    let r = s.execute("revision.apply", json!({"all":true})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!((r["edit"].as_str(), r["version"].as_u64(), r["applied"].as_array().unwrap().len()), (Some("Episode"), Some(5), 2));
    let q = s.active_sequence().unwrap();
    let texts: Vec<&str> = q.caption_tracks[0].captions.iter().map(|c| c.text.as_str()).collect();
    assert!(texts.contains(&"One") && texts.contains(&"Two"), "{texts:?}");
    assert!(q.notes.iter().all(|n| n.status == NoteStatus::Applied));
}

#[test]
fn editing_a_note_after_chat_answered_reopens_it_and_drops_the_old_change() {
    let mut s = demo();
    let cap = caption(&mut s, "Helo");
    let id = s.execute("revision.add", json!({"text":"typo","target":{"kind":"caption","id":cap}})).unwrap()["note"].as_u64().unwrap();
    let fix = json!([{"id":"captions.setText","params":{"caption":cap,"text":"Hello"}}]);
    for confirm in [false, true] {
        s.execute("revision.propose", json!({"id":id,"summary":"Helo to Hello","commands":fix})).unwrap();
        if confirm {
            s.execute("revision.confirm", json!({"id":id})).unwrap();
        }
        s.execute("revision.set", json!({"id":id,"reach":"video"})).unwrap();
        assert!(notes(&s)[0].proposal.is_some(), "a new reach alone keeps the answer");
        s.execute("revision.set", json!({"id":id,"text":format!("typo {confirm}")})).unwrap();
        let n = &notes(&s)[0];
        assert_eq!((n.status, n.proposal.is_none()), (NoteStatus::Open, true), "confirmed: {confirm}");
    }
    assert!(s.execute("revision.apply", json!({})).is_err(), "the dropped change cannot land");
}

#[test]
fn apply_gives_the_new_version_its_own_changed_graphic_and_keeps_the_episode() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    let mut p = (*s.project).clone();
    p.podcast_episodes.insert(
        seq,
        assembly_project::PodcastEpisode {
            package_path: "ep.json".into(),
            media_path: String::new(),
            documents: Default::default(),
            warnings: vec![],
            cut_review: Default::default(),
            source_sequence: None,
            applied_cuts: vec![],
            sources: vec![],
            applied_decisions: vec![],
        },
    );
    s.project = std::sync::Arc::new(p);
    let r = s.execute("podcast.graphic.add", json!({"title":"Original","subtitle":"Keep this"})).unwrap();
    let (item, clip) = (ItemId(r["item"].as_u64().unwrap()), r["clip"].as_u64().unwrap());
    let before = s.project.podcast_graphics[&item].clone();
    let id = s.execute("revision.add", json!({"text":"better title","target":{"kind":"clip","id":clip}})).unwrap()["note"].as_u64().unwrap();
    let change = json!([{"id":"podcast.graphic.update","params":{"item":item.0,"title":"New title"}}]);
    s.execute("revision.propose", json!({"id":id,"summary":"Title: New title","commands":change})).unwrap();
    s.execute("revision.confirm", json!({"id":id})).unwrap();
    let v2 = ItemId(s.execute("revision.apply", json!({})).unwrap()["sequence"].as_u64().unwrap());
    assert_eq!(s.project.podcast_graphics[&item], before, "the old version keeps its graphic");
    let own = s.project.sequence(v2).unwrap().find_item(assembly_project::ClipId(clip)).unwrap().1.item;
    assert_ne!(own, item, "the new version's clip (same id) uses its own copy");
    assert_ne!(s.project.podcast_graphics[&own], before, "the change landed in the copy");
    assert_eq!(s.project.sequence(seq).unwrap().find_item(assembly_project::ClipId(clip)).unwrap().1.item, item);
    assert_eq!(s.project.podcast_episodes.get(&v2).map(|e| e.package_path.as_str()), Some("ep.json"), "the episode record comes along");
    let bin = s.project.root.parent_of(seq).unwrap();
    let order: Vec<ItemId> = s
        .project
        .root
        .find_bin(bin)
        .unwrap()
        .children
        .iter()
        .filter_map(|e| match e {
            assembly_project::BinEntry::Item(i) => Some(*i),
            _ => None,
        })
        .collect();
    let at = order.iter().position(|i| *i == seq).unwrap();
    assert_eq!(order.get(at + 1), Some(&v2), "the new version sits right after the old one");
}

#[test]
fn old_projects_without_notes_round_trip_unchanged() {
    let s = demo();
    let seq = s.active_sequence().unwrap();
    let v = serde_json::to_value(seq).unwrap();
    assert!(v.get("notes").is_none(), "a sequence without notes saves as before");
    assert!(v.get("flags").is_none(), "nor any review flags");
    let back: assembly_project::Sequence = serde_json::from_value(v).unwrap();
    assert!(back.notes.is_empty());
}

#[test]
fn replies_thread_on_a_note_chat_reads_them_and_compare_shows_the_version_it_was_written_on() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    let cap = caption(&mut s, "Helo world");
    let at = s.active_sequence().unwrap().find_caption(assembly_project::ClipId(cap)).unwrap().1.start;
    let a = s
        .execute("revision.add", json!({"start":at.0,"text":"typo","target":{"kind":"caption","id":cap},"mark":{"shape":"pin","points":[[0.5,0.8]]}}))
        .unwrap()["note"]
        .as_u64()
        .unwrap();
    let n = &notes(&s)[0];
    assert_eq!((n.written_on, n.mark.as_ref().map(|m| m.shape)), (Some(seq.0), Some(Shape::Text)), "a pin; written on this sequence");
    // Nothing to compare before a change or a newer version.
    assert!(crate::revisions::compare_images(&s, a, 160, 90).is_err());
    // A reply is one undo step, trimmed; an empty one is refused.
    let undo = s.history.undo.len();
    s.execute("revision.reply", json!({"id":a,"text":"  It should read Hello  "})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert!(s.execute("revision.reply", json!({"id":a,"text":"  "})).is_err());
    assert!(s.execute("revision.reply", json!({"id":999,"text":"x"})).is_err());
    assert_eq!(notes(&s)[0].replies, vec![assembly_project::Reply { text: "It should read Hello".into() }]);
    let chat = crate::revisions::assistant_notes(&s).unwrap();
    assert_eq!(chat["open"][0]["replies"][0], "It should read Hello", "{chat}");
    // With a proposal, Compare is now vs with the change.
    let fix = json!([{"id":"captions.setText","params":{"caption":cap,"text":"Hello world"}}]);
    s.execute("revision.propose", json!({"id":a,"summary":"Helo to Hello","commands":fix})).unwrap();
    let c = crate::revisions::compare_images(&s, a, 160, 90).unwrap();
    assert_ne!(c.before.px, c.after.px, "the change shows");
    assert_eq!((c.before_label.as_str(), c.after_label.as_str()), ("Now", "With the change"));
    // After Apply, Compare is the version it was written on vs the new one.
    s.execute("revision.confirm", json!({"id":a})).unwrap();
    s.execute("revision.apply", json!({})).unwrap();
    assert_ne!(s.state.active_sequence, Some(seq));
    assert_eq!(notes(&s)[0].written_on, Some(seq.0), "the copy keeps where it was written");
    assert_eq!(notes(&s)[0].replies.len(), 1, "the thread follows into the new version");
    let c = crate::revisions::compare_images(&s, a, 160, 90).unwrap();
    assert_ne!(c.before.px, c.after.px);
    assert_eq!((c.before_label.as_str(), c.after_label.as_str()), ("v1, when written", "v2, now"));
    // A note saved before `written_on` existed: Compare finds the version its change was applied from.
    let now = s.state.active_sequence.unwrap();
    for q in [seq, now] {
        std::sync::Arc::make_mut(&mut s.project).sequence_mut(q).unwrap().notes[0].written_on = None;
    }
    assert_eq!(crate::revisions::written_on(&s, &notes(&s)[0]), Some(seq));
    let c = crate::revisions::compare_images(&s, a, 160, 90).unwrap();
    assert_eq!((c.before_label.as_str(), c.after_label.as_str()), ("v1, when written", "v2, now"));
}
