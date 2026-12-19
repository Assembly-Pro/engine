//! Big changes: a fake model's parts become one reorder on a copy (footage, durations, captions follow), bad parts
//! are refused, Full redo is disabled without a workflow, and the round lists each part.
use serde_json::{Value, json};

use crate::Session;
use crate::review_bigchange::{NO_WORKFLOW, command, segments};
use crate::review_plan::PlanRun;
use assembly_project::{ItemId, Sequence};
use assembly_time::{TICKS_PER_SECOND, Tick};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn sec(x: f64) -> Tick {
    Tick((x * TICKS_PER_SECOND as f64) as i64)
}

/// The footage the first video track with clips shows at `t`: (item, source time).
fn footage(q: &Sequence, t: Tick) -> Option<(ItemId, i64)> {
    let track = q.video_tracks.iter().find(|tr| !tr.items.is_empty())?;
    let c = track.items.iter().find(|c| c.start <= t && t < c.end() && c.enabled)?;
    Some((c.item, (c.source_in + (t - c.start)).0))
}

fn reply(parts: &[(f64, f64)]) -> String {
    let segs: Vec<Value> = parts.iter().map(|(a, b)| json!({"from_s":a,"to_s":b,"why":"test"})).collect();
    format!("Here:\n```json\n{}\n```", json!({ "segments": segs }))
}

#[test]
fn parts_become_one_reorder_that_keeps_footage_durations_and_captions() {
    let mut s = demo();
    let dur = s.active_sequence().unwrap().duration().seconds();
    let mid = (dur / 2.0 * 10.0).round() / 10.0 + 0.37; // inside a clip, off frame
    let cap = s.execute("captions.add", json!({"text":"Later line","time":sec(mid + 1.0).0,"durationSeconds":1.0})).unwrap()["caption"].as_u64().unwrap();
    let before = s.active_sequence().unwrap().clone();
    let dur = before.duration().seconds();
    let parts = segments(&s, &reply(&[(mid, dur), (0.0, mid)])).unwrap();
    assert_eq!(parts.len(), 2);
    let cut = parts[0].from;
    assert_eq!(cut, before.settings.frame_rate.snap_nearest(sec(mid)), "snapped to a frame");
    let checked = crate::revisions::check_commands(&s, "test", &[command(&parts)]).expect("passes the gate");
    assert_eq!(checked.len(), 1);
    let r = s.execute("sequence.reorderRanges", checked[0].1.clone()).unwrap();
    let after = s.active_sequence().unwrap().clone();
    assert_eq!(after.duration(), before.duration(), "nothing is lost: {r}");
    let len = before.duration() - cut;
    assert_eq!(r["parts"][1]["at"].as_i64(), Some(len.0));
    // The same footage at the mapped times: the second half now opens the edit, the first half follows.
    for k in 0..6 {
        let t = Tick(cut.0 + (len.0 / 7) * (k + 1));
        let t = t.min(before.duration() - Tick(1));
        assert_eq!(footage(&after, t - cut), footage(&before, t), "second half at {k}");
        let u = Tick(cut.0 / 7 * (k + 1));
        assert_eq!(footage(&after, u + len), footage(&before, u), "first half at {k}");
    }
    // Clip durations are kept in total, per track.
    for (a, b) in before.video_tracks.iter().zip(&after.video_tracks) {
        let total = |t: &assembly_project::Track| t.items.iter().map(|c| c.duration.0).sum::<i64>();
        assert_eq!(total(a), total(b), "track {}", a.name);
    }
    // The caption followed its part.
    let (_, c) = after.find_caption(assembly_project::ClipId(cap)).unwrap();
    let (_, old) = before.find_caption(assembly_project::ClipId(cap)).unwrap();
    assert_eq!((c.start, c.duration, c.text.as_str()), (old.start - cut, old.duration, "Later line"));
    // One undo step.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
}

#[test]
fn a_part_left_out_is_kept_disabled_at_the_end() {
    let mut s = demo();
    let before = s.active_sequence().unwrap().clone();
    let dur = before.duration().seconds();
    let r = s.execute("sequence.reorderRanges", json!({"ranges":[{"from":sec(dur / 2.0).0,"to":before.duration().0}]})).unwrap();
    let after = s.active_sequence().unwrap();
    assert_eq!(after.duration(), before.duration(), "left out, not deleted");
    let length = Tick(r["length"].as_i64().unwrap());
    assert!(after.video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.start >= length).all(|c| !c.enabled), "{r}");
    assert!(after.video_tracks.iter().flat_map(|t| &t.items).any(|c| c.start < length && c.enabled));
    assert_eq!(r["notUsed"].as_array().unwrap().len(), 1);
}

#[test]
fn bad_parts_are_refused_with_why() {
    let s = demo();
    let dur = s.active_sequence().unwrap().duration().seconds();
    let err = |r: &str| segments(&s, r).unwrap_err();
    assert!(err("nothing").contains("no JSON"));
    assert!(err(r#"{"segments":[]}"#).contains("no parts"));
    assert!(err(&reply(&[(5.0, 3.0)])).contains("Part 1 starts after it ends"));
    assert!(err(&reply(&[(0.0, dur + 30.0)])).contains("outside the edit"));
    assert!(err(&reply(&[(2.0, 6.0), (0.0, 3.0)])).contains("Parts 1 and 2 overlap"));
    assert!(err(&reply(&[(1.0, 1.2)])).contains("shorter than half a second"));
    assert!(err(&reply(&[(0.0, dur / 2.0), (dur / 2.0, dur)])).contains("same as the current one"));
    let mut s2 = demo();
    assert!(s2.execute("sequence.reorderRanges", json!({"ranges":[{"from":0,"to":-5}]})).is_err());
    assert!(s2.execute("sequence.reorderRanges", json!({"ranges":[{"from":0,"to":sec(4.0).0},{"from":sec(2.0).0,"to":sec(6.0).0}]})).is_err());
}

/// A reviewed round with one structural note, planned by a fake model as a big change.
fn planned(s: &mut Session) -> (u64, String) {
    s.execute("review.start", json!({})).unwrap();
    let n = s.execute("revision.add", json!({"text":"Open cold with the second half, then the start","reach":"video"})).unwrap()["note"].as_u64().unwrap();
    s.execute("review.done", json!({})).unwrap();
    let reply = json!({"items":[{"kind":"big","note_ids":[n],"what":"Cold open","topic":"structure","options":[{"label":"Rough","cost_k":150},{"label":"Full","cost_k":900}]}]});
    let p = s.execute("review.plan.set", json!({"reply":reply})).unwrap();
    let id = p["plan"]["items"][0]["id"].as_str().unwrap().to_string();
    (n, id)
}

#[test]
fn the_quiz_offers_the_apps_two_depths_and_full_redo_needs_a_workflow() {
    let mut s = demo();
    let (_, id) = planned(&mut s);
    let p = s.execute("review.plan.get", json!({})).unwrap();
    let o = &p["plan"]["items"][0]["options"];
    assert_eq!((o[0]["label"].as_str(), o[1]["label"].as_str()), (Some("Rough cut only"), Some("Full redo")));
    assert!(o[0].get("problem").is_none() && o[0]["cost"].as_u64().unwrap() >= 1, "{o}");
    assert_ne!(o[0]["cost"], 150, "the app's estimate, not the model's");
    assert_eq!(o[1]["problem"], NO_WORKFLOW);
    assert!(s.execute("review.plan.answer", json!({"item":id,"choice":1})).is_err(), "disabled with its reason");
    s.execute("review.plan.answer", json!({"item":id,"choice":0})).unwrap();
    assert_eq!(s.execute("review.plan.get", json!({})).unwrap()["cost"], o[0]["cost"]);
}

#[test]
fn a_rough_cut_runs_its_own_request_and_lands_as_a_new_version_with_its_parts_listed() {
    let mut s = demo();
    let (n, id) = planned(&mut s);
    s.execute("review.plan.answer", json!({"item":id,"choice":0})).unwrap();
    let live = s.state.active_sequence.unwrap();
    let before = s.active_sequence().unwrap().clone();
    let dur = before.duration().seconds();
    let mut run = PlanRun::start(&s).unwrap();
    assert!(!run.waiting());
    let prompt = run.big_request().expect("a structural request");
    assert!(prompt.contains("Open cold with the second half") && prompt.contains("\"sections\""), "{prompt}");
    assert!(run.waiting() && run.big_request().is_none(), "asked once");
    assert!(run.current_label().ends_with("asking for the new order"));
    run.big_reply(Ok(reply(&[(dur / 2.0, dur), (0.0, dur / 2.0)])));
    run.step();
    assert!(run.finished());
    let r = run.finish(&mut s).unwrap();
    let fixes = ItemId(r["sequence"].as_u64().unwrap());
    let now = s.active_sequence().unwrap();
    assert!(now.video_tracks == before.video_tracks && now.caption_tracks == before.caption_tracks, "the reviewed version's edit is untouched");
    // The fix version has the fixes only (none here); the big change is its own version beside it, made from it.
    let fix = s.project.sequence(fixes).unwrap();
    assert!(fix.video_tracks == before.video_tracks && fix.changes.is_empty(), "the restructure is not in the fix version");
    let copy = ItemId(r["restructure"]["sequence"].as_u64().unwrap());
    let (fv, rv) = (r["version"].as_u64().unwrap(), r["restructure"]["version"].as_u64().unwrap());
    assert_eq!(rv, fv + 1);
    let meta = &s.project.item(copy).unwrap().metadata;
    assert_eq!(meta.get("appa.versionParent").map(String::as_str), Some(fv.to_string().as_str()), "child of the fix version");
    assert!(s.project.item(copy).unwrap().name.ends_with(&format!("v{rv} (restructure: rough cut)")), "{}", s.project.item(copy).unwrap().name);
    assert!(s.state.open_sequences.contains(&copy) && s.state.open_sequences.contains(&fixes));
    let q = s.project.sequence(copy).unwrap();
    let cut = q.settings.frame_rate.snap_nearest(sec(dur / 2.0));
    assert_eq!(footage(q, Tick(0)), footage(&before, cut), "the new version opens cold");
    assert!(q.changes[0].outcome == "changed" && q.changes[0].detail.contains("2 parts in a new order"), "{:?}", q.changes);
    assert!(q.changes[0].detail.contains("tokens used"));
    let listed: Vec<Value> = serde_json::from_str(s.project.item(copy).unwrap().metadata.get("appa.reviewChanges").unwrap()).unwrap();
    let parts: Vec<&Value> = listed.iter().filter(|c| c["label"].as_str().unwrap_or("").starts_with("Now at")).collect();
    assert_eq!(parts.len(), 2, "{listed:?}");
    assert!(parts.iter().all(|c| c["kind"] == "big" && c["note_ids"] == json!([n]) && c["item_id"] == id.as_str()));
    assert_eq!(parts[0]["label"].as_str().unwrap().split(':').next(), Some("Now at 0"));
    assert_eq!(s.state.active_sequence, Some(live));
}

#[test]
fn a_bad_reply_or_no_ai_fails_the_big_step_and_the_round_still_lands() {
    let mut s = demo();
    let (_, id) = planned(&mut s);
    s.execute("review.plan.answer", json!({"item":id,"choice":0})).unwrap();
    let mut run = PlanRun::start(&s).unwrap();
    run.big_request();
    run.big_reply(Ok(reply(&[(3.0, 1.0)])));
    let r = run.finish(&mut s).unwrap();
    assert!(r["failed"][0]["why"].as_str().unwrap().contains("Part 1 starts after it ends"), "{r}");
    // Approved all at once (no host to ask the AI): it says so.
    let mut s = demo();
    let (_, id) = planned(&mut s);
    s.execute("review.plan.answer", json!({"item":id,"choice":0})).unwrap();
    let r = s.execute("review.plan.approve", json!({})).unwrap();
    assert!(r["failed"][0]["why"].as_str().unwrap().contains("needs an AI request"), "{r}");
}
