use serde_json::{Value, json};

use super::*;
use crate::Session;

const SEC: i64 = assembly_time::TICKS_PER_SECOND;

fn set_meta(s: &mut Session, seq: ItemId, fields: &[(&str, String)]) {
    s.edit("meta", |p, _| {
        let it = p.items.get_mut(&seq).unwrap();
        for (k, v) in fields {
            it.metadata.insert((*k).into(), v.clone());
        }
        Ok(())
    })
    .unwrap();
}

/// Round 1 = the fixture's "Main Edit" with one caption at 1 s; round 2 = its copy with, as the plan would make it:
/// the caption text fixed (0), the overlay's label changed (1), V1 shot 5 trimmed by 1 s with a ripple (2), and a
/// big change (3). Returns (session, round 1, round 2).
fn rounds() -> (Session, ItemId, ItemId) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let r1 = s.state.active_sequence.unwrap();
    s.execute("playhead.set", json!({"time": SEC})).unwrap();
    s.execute("captions.add", json!({"text":"Nortwind on the line","durationSeconds":2.0})).unwrap();
    set_meta(&mut s, r1, &[("appa.edit", "Ep".into()), ("appa.version", "1".into())]);
    let r2 = s
        .edit("copy", |p, _| {
            let id = crate::commands::duplicate_item(p, r1, "Main Edit v2").unwrap();
            let q = p.sequence_mut(id).unwrap();
            q.caption_tracks[0].captions[0].text = "Northwind on the line".into();
            q.video_tracks[1].items[0].label = assembly_project::Label::Rose;
            // shot 5 (18.5 s .. 21.5 s) loses its last second on V1 and A1; what follows moves up
            let shot = &q.video_tracks[0].items[4];
            let (cut, old_end) = (shot.start, shot.end());
            let new_end = old_end - Tick(SEC);
            for tr in [&mut q.video_tracks[0], &mut q.audio_tracks[0]] {
                for c in tr.items.iter_mut() {
                    if c.start == cut {
                        c.duration -= Tick(SEC);
                    } else if c.start >= old_end {
                        c.start -= Tick(SEC);
                    }
                }
                for x in tr.transitions.iter_mut().filter(|x| x.start >= new_end - Tick(SEC)) {
                    x.start -= Tick(SEC);
                }
            }
            for m in q.markers.iter_mut().filter(|m| m.start >= old_end) {
                m.start -= Tick(SEC);
            }
            Ok(id)
        })
        .unwrap();
    let cut = s.project.sequence(r2).unwrap().video_tracks[0].items[4].start;
    let changes = json!([
        {"at":SEC + SEC / 2,"end":null,"label":"Caption spelling","note_ids":[1],"item_id":1,"kind":"do","choice":null,"from_version":1},
        {"at":7 * SEC,"end":8 * SEC,"label":"Lower third color","note_ids":[2],"item_id":"2","kind":"pick","choice":"Rose","from_version":1},
        {"at":cut.0 + SEC,"end":null,"label":"Tighter ending","note_ids":[3],"item_id":3,"kind":"do","choice":null,"from_version":1},
        {"at":0,"end":null,"label":"Cold open","note_ids":[],"item_id":4,"kind":"big","choice":"rough","from_version":1}
    ]);
    set_meta(&mut s, r2, &[("appa.edit", "Ep".into()), ("appa.version", "2".into()), ("appa.versionParent", "1".into()), (CHANGES_KEY, changes.to_string())]);
    s.state.active_sequence = Some(r2);
    (s, r1, r2)
}

/// The keep option `version` of the change made for plan item `item`.
fn keep_of(info: &Value, item: u64, version: u64) -> Value {
    let c = info["changes"].as_array().unwrap().iter().find(|c| c["item_id"] == item || c["item_id"].as_str() == Some(item.to_string().as_str())).unwrap();
    c["keep"].as_array().unwrap().iter().find(|k| k["version"] == version).cloned().unwrap()
}

#[test]
fn changes_parse_tolerates_missing_and_bad_metadata() {
    assert_eq!(parse_changes(None), (Vec::new(), 0));
    assert_eq!(parse_changes(Some("  ")), (Vec::new(), 0));
    assert_eq!(parse_changes(Some("{not json")).1, 1);
    assert_eq!(parse_changes(Some(r#"{"at":1}"#)).1, 1, "an object, not a list");
    let (list, skipped) = parse_changes(Some(
        r#"[{"at":20,"end":10,"label":"  ","kind":"weird","item_id":"q7","note_ids":[1,"x",3],"choice":2},{"end":5},"text",{"at":-3},{"at":5.4,"label":"Second"}]"#,
    ));
    assert_eq!(skipped, 3);
    assert_eq!(list.len(), 2);
    assert_eq!((list[0].at, list[0].label.as_str()), (Tick(5), "Second"), "sorted by time; a fractional tick is rounded");
    let c = &list[1];
    assert_eq!((c.end, c.kind.as_str(), c.label.as_str()), (None, "do", "Change at 0:00"), "an end before the start is dropped");
    assert_eq!((c.item_id.clone(), c.note_ids.clone(), c.choice.clone()), (json!("q7"), vec![1, 3], Some("2".to_string())));

    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let r = s.execute("review.round.changes", json!({})).unwrap();
    assert_eq!((r["changes"].as_array().unwrap().len(), r["skipped"].as_u64()), (0, Some(0)), "no metadata: no changes");
    assert!(s.execute("review.round.open", json!({})).is_err(), "not a version: no rounds");
}

#[test]
fn open_lists_rounds_and_what_each_change_can_be_kept_from() {
    let (mut s, r1, r2) = rounds();
    let info = s.execute("review.round.open", json!({})).unwrap();
    assert_eq!((info["round"].as_u64(), info["compareWith"].as_u64(), info["sequence"].as_u64()), (Some(2), Some(1), Some(r2.0)));
    let rounds = info["rounds"].as_array().unwrap();
    assert_eq!(rounds.iter().map(|r| r["version"].as_u64().unwrap()).collect::<Vec<_>>(), vec![2, 1], "newest first");
    assert_eq!(rounds[0]["summary"], "4 changes from your review");
    assert_eq!(rounds[1]["sequence"].as_u64(), Some(r1.0));
    assert_eq!(info["changes"].as_array().unwrap().len(), 4);
    for c in 1..=3 {
        assert_eq!(keep_of(&info, c, 1)["ok"], true, "change {c}: {}", keep_of(&info, c, 1));
        assert_eq!(keep_of(&info, c, 2)["ok"], true);
    }
    let big = keep_of(&info, 4, 1);
    assert_eq!(big["ok"], false);
    assert!(big["reason"].as_str().unwrap().contains("big change"), "{big}");
}

#[test]
fn mix_takes_an_object_back_by_id_and_leaves_the_round_as_it_is() {
    let (mut s, r1, r2) = rounds();
    // Round 2 recorded what its own round changed; the mixed round must not inherit that list.
    s.edit("changes", |p, _| {
        p.sequence_mut(r2).unwrap().changes.push(assembly_project::RoundChange {
            label: "Round 2 work".into(),
            version: 2,
            outcome: "changed".into(),
            ..Default::default()
        });
        Ok(())
    })
    .unwrap();
    let before = s.project.sequence(r2).unwrap().clone();
    let undo = s.history.undo.len();
    let r = s.execute("review.round.mix", json!({"keep":[{"item_id":"1","version":1},{"item_id":2,"version":2}]})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let new = ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!((r["version"].as_u64(), r["parent"].as_u64()), (Some(3), Some(2)));
    assert_eq!(s.state.active_sequence, Some(new), "the new round opens");
    assert_eq!(s.project.sequence(r2).unwrap(), &before, "round 2 stays as it is");
    let q = s.project.sequence(new).unwrap();
    assert_eq!(q.caption_tracks[0].captions[0].text, "Nortwind on the line", "the caption came back from round 1");
    assert_eq!(q.video_tracks[1].items[0].label, assembly_project::Label::Rose, "the color stays from round 2");
    assert_eq!(q.video_tracks[0].items, before.video_tracks[0].items, "the trim stays");
    assert!(q.changes.is_empty(), "the parent's recorded changes stay with the parent");
    let meta = &s.project.item(new).unwrap().metadata;
    assert_eq!((meta["appa.version"].as_str(), meta["appa.versionParent"].as_str(), meta["appa.edit"].as_str()), ("3", "2", "Ep"));
    let (mixed, _) = parse_changes(meta.get(CHANGES_KEY).map(String::as_str));
    assert_eq!(mixed.len(), 1);
    assert_eq!((mixed[0].kept_from, mixed[0].from_version, mixed[0].item_id.clone()), (Some(1), Some(2), json!(1)));
    assert_eq!(mixed[0].label, "Caption spelling (from round 1)");
    let _ = r1;
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(new).is_none());
}

#[test]
fn mix_puts_a_trimmed_stretch_back_and_moves_what_follows() {
    let (mut s, r1, r2) = rounds();
    let r = s.execute("review.round.mix", json!({"sequence":r2.0,"keep":[{"item_id":3,"version":1}]})).unwrap();
    let new = s.project.sequence(ItemId(r["sequence"].as_u64().unwrap())).unwrap();
    let old = s.project.sequence(r1).unwrap();
    // (Video 2 keeps round 2's color: another change.)
    for (a, b) in old.all_tracks().zip(new.all_tracks()).filter(|(a, _)| a.name != "Video 2") {
        assert_eq!(a.items, b.items, "{}: round 1's stretch, and what follows back in place", a.name);
        assert_eq!(a.transitions, b.transitions, "{}", a.name);
    }
    assert_eq!(new.duration(), old.duration());
    assert_eq!(new.caption_tracks[0].captions[0].text, "Northwind on the line", "other changes stay");
    assert_eq!(new.markers, old.markers);
    let (mixed, _) = parse_changes(s.project.item(ItemId(r["sequence"].as_u64().unwrap())).unwrap().metadata.get(CHANGES_KEY).map(String::as_str));
    let cut = old.video_tracks[0].items[4].start;
    assert_eq!((mixed[0].at, mixed[0].end), (cut, Some(old.video_tracks[0].items[4].end())), "where the stretch now sits");

    // all three back: the earlier round again, track for track
    let (mut s, r1, _) = rounds();
    s.execute("review.round.mix", json!({"keep":[{"item_id":1,"version":1},{"item_id":2,"version":1},{"item_id":3,"version":1}]})).unwrap();
    let new = s.active_sequence().unwrap();
    let old = s.project.sequence(r1).unwrap();
    for (a, b) in old.all_tracks().zip(new.all_tracks()) {
        assert_eq!(a.items, b.items, "{}", a.name);
    }
    assert_eq!(old.caption_tracks, new.caption_tracks);
}

#[test]
fn a_change_that_cannot_come_back_cleanly_is_not_offered() {
    let (mut s, _, r2) = rounds();
    // The music bed is also shortened in round 2, but not by the trim's second: it runs across the stretch's edge
    // differently, so the trim cannot be taken back on its own.
    s.edit("music", |p, _| {
        let q = p.sequence_mut(r2).unwrap();
        q.audio_tracks[1].items[0].duration -= Tick(SEC / 2);
        Ok(())
    })
    .unwrap();
    let info = s.execute("review.round.open", json!({})).unwrap();
    let k = keep_of(&info, 3, 1);
    assert_eq!(k["ok"], false, "{k}");
    assert!(k["reason"].as_str().unwrap().contains("Ambient_Score.wav"), "{k}");
    assert!(s.execute("review.round.mix", json!({"keep":[{"item_id":3,"version":1}]})).is_err());
    assert!(s.execute("review.round.mix", json!({"keep":[{"item_id":4,"version":1}]})).is_err(), "big");
    assert!(s.execute("review.round.mix", json!({"keep":[{"item_id":9,"version":1}]})).is_err(), "no such change");
    assert!(s.execute("review.round.mix", json!({"keep":[{"item_id":1,"version":7}]})).is_err(), "no such round");
    assert!(s.execute("review.round.mix", json!({"keep":[{"item_id":1,"version":2}]})).is_err(), "nothing to mix");
    let n = s.project.items.len();
    assert_eq!(s.project.items.len(), n, "failed mixes add nothing");
}

#[test]
fn compare_maps_the_moment_and_changes_nothing() {
    let (mut s, r1, r2) = rounds();
    let rev = s.revision;
    let project = s.project.clone();
    let (qa, qb) = (s.project.sequence(r1).unwrap(), s.project.sequence(r2).unwrap());
    // 1 s into the shot after the trim: 1 s later in round 1
    let shot6 = qb.video_tracks[0].items[5].start;
    assert_eq!(map_time(qa, qb, shot6 + Tick(SEC)), shot6 + Tick(2 * SEC));
    assert_eq!(map_time(qa, qb, Tick(SEC)), Tick(SEC), "before any change: the same time");
    let (a, b, a_at) = compare_frames(&s, r1, r2, shot6 + Tick(SEC), 160, 90).unwrap();
    assert_eq!((a.w, b.w, a_at), (160, 160, shot6 + Tick(2 * SEC)));
    let r = s.execute("review.round.compare", json!({"a":r1.0,"at":(shot6 + Tick(SEC)).0,"png":true,"width":64,"height":36})).unwrap();
    assert_eq!(r["aAt"].as_i64(), Some((shot6 + Tick(2 * SEC)).0));
    assert!(r["aPng"].as_str().unwrap().starts_with("data:image/png;base64,"));
    assert_eq!(s.revision, rev, "nothing changed");
    assert!(std::sync::Arc::ptr_eq(&s.project, &project), "the live project is untouched");
    assert_eq!(s.state.active_sequence, Some(r2));
}

#[test]
fn a_clip_trimmed_without_a_ripple_comes_back_whole() {
    let (mut s, r1, r2) = rounds();
    // Round 2 also shortens the lower third by a second, nothing moves after it.
    s.edit("trim", |p, _| {
        let q = p.sequence_mut(r2).unwrap();
        let ov = &mut q.video_tracks[1].items[0];
        ov.duration -= Tick(SEC);
        Ok(())
    })
    .unwrap();
    let info = s.execute("review.round.open", json!({})).unwrap();
    assert_eq!(keep_of(&info, 2, 1)["ok"], true, "{}", keep_of(&info, 2, 1));
    s.execute("review.round.mix", json!({"keep":[{"item_id":2,"version":1}]})).unwrap();
    let (new, old) = (s.active_sequence().unwrap(), s.project.sequence(r1).unwrap());
    assert_eq!(new.video_tracks[1].items, old.video_tracks[1].items, "the whole lower third, with round 1's color");
    assert_eq!(new.duration(), s.project.sequence(r2).unwrap().duration(), "the trim of the ending stays");
}
