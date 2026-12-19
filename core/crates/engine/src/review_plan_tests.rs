//! The review plan ("the quiz"): a canned model reply in place of the AI, answers, previews, approve, rules.
use serde_json::{Value, json};

use crate::Session;
use crate::review_plan::{PlanRun, parse_reply};
use assembly_project::{ClipId, NoteStatus};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn caption_text(s: &Session, id: u64) -> String {
    s.active_sequence().unwrap().find_caption(ClipId(id)).unwrap().1.text.clone()
}

/// A reviewed round: a caption spelled wrong, a note on it, a vague note, a whole-video note, a flag marked Needs a
/// fix and one marked Fine as is. Returns (caption, notes [caption, vague, whole], flags [fix, ok]).
fn reviewed(s: &mut Session) -> (u64, [u64; 3], [u64; 2]) {
    let cap = s.execute("captions.add", json!({"text":"Welcome to Nortwind Podcast"})).unwrap()["caption"].as_u64().unwrap();
    let at = s.active_sequence().unwrap().find_caption(ClipId(cap)).unwrap().1.start;
    let fix = s
        .execute(
            "review.flags.add",
            json!({"at":at.0,"on":{"kind":"caption","id":cap},"kind":"Name","check":"Caption: \"Nortwind Podcast\"","reason":"The show is Northwind."}),
        )
        .unwrap()["flag"]
        .as_u64()
        .unwrap();
    let ok = s.execute("review.flags.add", json!({"at":2.0,"kind":"Image","check":"Photo: refinery","reason":"No credit."})).unwrap()["flag"].as_u64().unwrap();
    s.execute("review.flags.set", json!({"id":fix,"state":"fix"})).unwrap();
    s.execute("review.flags.set", json!({"id":ok,"state":"ok"})).unwrap();
    s.execute("review.start", json!({})).unwrap();
    let n1 = s.execute("revision.add", json!({"start":at.0,"text":"This should say Northwind","source":"voice","target":{"kind":"caption","id":cap}})).unwrap()
        ["note"]
        .as_u64()
        .unwrap();
    let n2 = s.execute("revision.add", json!({"start":at.0 + 1,"text":"This part drags","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let n3 = s.execute("revision.add", json!({"text":"Open cold with the best line","reach":"video"})).unwrap()["note"].as_u64().unwrap();
    s.execute("review.done", json!({})).unwrap();
    (cap, [n1, n2, n3], [fix, ok])
}

fn set_text(cap: u64, text: &str) -> Value {
    json!({"id":"captions.setText","params":{"caption":cap,"text":text}})
}

/// What the fake model answers: a fix, a pick of three, a question, a big change, and a fix that cannot run.
fn canned(cap: u64, n: [u64; 3], fix: u64) -> String {
    let reply = json!({"items":[
        {"kind":"do","note_ids":[n[0]],"flag_ids":[fix],"what":"Fix the show name","why":"The show name is Northwind.","commands":[set_text(cap, "Welcome to Northwind Podcast")],"cost_k":4},
        {"kind":"pick","note_ids":[n[0]],"at_s":null,"what":"Caption tone","topic":"Caption tone","object_kind":"Captions","options":[
            {"label":"Calm","tag":"calm","commands":[set_text(cap, "Welcome to Northwind Podcast.")],"cost_k":3},
            {"label":"Loud","tag":"loud","commands":[set_text(cap, "WELCOME TO NORTHWIND PODCAST")],"cost_k":3},
            {"label":"Broken","tag":"x","commands":[{"id":"captions.setText","params":{"caption":999_999,"text":"x"}}]}]},
        {"kind":"ask","note_ids":[n[1]],"question":"What should change here?","options":["Cut the slower lines","Speed up the shots"],"cost_k":20},
        {"kind":"big","note_ids":[n[2]],"what":"Cold open","options":[{"label":"Rough cut only","cost_k":150,"commands":[set_text(cap, "Cold open")]},{"label":"Full redo","cost_k":900}]},
        {"kind":"do","note_ids":[n[1]],"what":"Delete nothing real","commands":[{"id":"file.save","params":{}}]},
        {"kind":"mystery","what":"ignored"}
    ]});
    format!("Here is the plan:\n```json\n{reply}\n```")
}

fn plan(s: &mut Session) -> Value {
    s.execute("review.plan.get", json!({})).unwrap()
}

fn item<'a>(p: &'a Value, what: &str) -> &'a Value {
    p["plan"]["items"].as_array().unwrap().iter().find(|i| i["what"].as_str().unwrap_or_default().contains(what) || i["question"] == what).unwrap()
}

#[test]
fn a_model_reply_with_prose_or_fences_is_read_and_junk_is_refused() {
    assert!(parse_reply("Sure! {\"items\":[]} Thanks").unwrap()["items"].is_array());
    assert!(parse_reply("no json here").is_err());
    assert!(parse_reply("{\"plan\":1}").is_err(), "needs items");
    assert!(parse_reply("{\"items\": [}").is_err());
}

#[test]
fn the_request_carries_the_round_and_the_reply_becomes_a_checked_plan() {
    let mut s = demo();
    let (cap, n, [fix, _]) = reviewed(&mut s);
    let req = s.execute("review.plan.request", json!({})).unwrap();
    let prompt = req["prompt"].as_str().unwrap();
    assert_eq!((req["round"].as_u64(), req["cached"].as_bool(), req["notes"].as_u64()), (Some(1), Some(false), Some(3)));
    for want in ["This should say Northwind", "Welcome to Nortwind Podcast", "The show is Northwind.", "captions.setText", "\"state\": \"fix\""] {
        assert!(prompt.contains(want), "{want} in the request");
    }
    assert!(!prompt.contains("file.save"), "only plan commands are offered");
    assert!(plan(&mut s)["plan"].is_null(), "no plan before the reply");

    let p = s.execute("review.plan.set", json!({"reply":canned(cap, n, fix)})).unwrap();
    let items = p["plan"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 5, "the unknown kind is dropped");
    let kinds: Vec<&str> = items.iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["do", "do", "pick", "ask", "big"], "sorted do, pick, ask, big");
    // The caption fix is labelled from its command, on by default, with what the user said.
    let d = &items[0];
    assert_eq!(d["what"], "Caption: \u{201c}Welcome to Nortwind Podcast\u{201d} to \u{201c}Welcome to Northwind Podcast\u{201d}");
    assert_eq!((d["on"].as_bool(), d["heard"][0].as_str()), (Some(true), Some("You said: \u{201c}This should say Northwind\u{201d}")));
    // A command outside the gate fails the check: visible with why, off, cannot be turned on.
    let bad = item(&p, "Delete nothing real");
    assert!(bad["problem"].as_str().unwrap().contains("file.save") && bad["on"] == false);
    assert!(s.execute("review.plan.answer", json!({"item":bad["id"],"on":true})).is_err());
    // A pick option whose command does not run is marked; it cannot be chosen.
    let pick = item(&p, "Caption tone");
    assert!(pick["options"][2]["problem"].as_str().is_some_and(|e| !e.is_empty()) && pick["options"][0].get("problem").is_none());
    assert!(s.execute("review.plan.answer", json!({"item":pick["id"],"choice":2})).is_err());
    // A big option without commands cannot run; ask options may be words only.
    let big = item(&p, "Cold open");
    assert!(big["options"][1]["problem"].as_str().is_some() && big["clock"] == "All");
    assert!(item(&p, "What should change here?")["options"][0].get("problem").is_none());
    assert_eq!(p["counts"], json!({"do":2,"pick":1,"ask":1,"big":1,"needs":3}));
    assert_eq!(p["kept"][0]["check"], "Photo: refinery", "flags marked fine are kept as is");
    assert_eq!(p["cost"], 4 + 20, "do (on) + ask; pick and big count once picked");
    // Kept per round: asking again finds it.
    assert_eq!(s.execute("review.plan.request", json!({})).unwrap()["cached"], true);
    assert!(s.execute("review.plan.set", json!({"reply":"nothing"})).is_err());
}

#[test]
fn approve_waits_for_every_answer_then_makes_the_next_version_with_its_changes() {
    let mut s = demo();
    let (cap, n, [fix, _]) = reviewed(&mut s);
    s.execute("review.plan.set", json!({"reply":canned(cap, n, fix)})).unwrap();
    let p = plan(&mut s);
    let (pick, ask, big) = (item(&p, "Caption tone")["id"].clone(), item(&p, "What should change here?")["id"].clone(), item(&p, "Cold open")["id"].clone());
    let err = s.execute("review.plan.approve", json!({})).unwrap_err().to_string();
    assert!(err.contains("3 left"), "{err}");
    s.execute("review.plan.answer", json!({"item":pick,"choice":0})).unwrap();
    s.execute("review.plan.answer", json!({"item":ask,"text":"Cut the bit about pipelines"})).unwrap();
    let undo = s.history.undo.len();
    let last = s.execute("review.plan.answer", json!({"item":big,"byHand":true})).unwrap();
    assert_eq!((last["counts"]["needs"].as_u64(), s.history.undo.len()), (Some(0), undo), "answers share one undo step");
    let live = s.state.active_sequence.unwrap();

    let r = s.execute("review.plan.approve", json!({})).unwrap();
    assert_eq!((r["version"].as_u64(), r["parent"].as_u64()), (Some(2), Some(1)));
    let copy = assembly_project::ItemId(r["sequence"].as_u64().unwrap());
    // The one under review stays open and unchanged; the new version is a tab beside it.
    assert_eq!(s.state.active_sequence, Some(live));
    assert!(s.state.open_sequences.contains(&copy));
    assert_eq!(caption_text(&s, cap), "Welcome to Nortwind Podcast");
    let q = s.project.sequence(copy).unwrap();
    let text = q.find_caption(ClipId(cap)).unwrap().1.text.clone();
    assert_eq!(text, "Welcome to Northwind Podcast.", "the fix, then the pick, ran in order");
    let outcomes: Vec<(&str, &str)> = q.changes.iter().map(|c| (c.outcome.as_str(), c.label.as_str())).collect();
    assert_eq!(outcomes.len(), 4, "{outcomes:?}");
    assert!(outcomes.contains(&("changed", "Caption tone: Calm")) && outcomes.contains(&("byHand", "Cold open: set by hand")));
    assert!(q.changes.iter().all(|c| c.version == 2));
    // An answered question goes by where it is and what it is about, never the question.
    let asked = q.changes.iter().find(|c| c.note_ids == vec![n[1]] && c.outcome == "answered").unwrap();
    assert!(asked.label.ends_with("this part: your words") && !asked.label.contains('?'), "{}", asked.label);
    // The round screen's contract on the new version: appa.reviewChanges.
    let meta = &s.project.item(copy).unwrap().metadata;
    assert_eq!(meta.get("appa.versionParent").map(String::as_str), Some("1"));
    let listed: Vec<Value> = serde_json::from_str(meta.get("appa.reviewChanges").unwrap()).unwrap();
    assert_eq!(listed.len(), 4);
    let picked = listed.iter().find(|c| c["kind"] == "pick").unwrap();
    assert_eq!((picked["choice"].as_str(), picked["from_version"].as_u64(), picked["item_id"].as_str()), (Some("Calm"), Some(1), Some(pick.as_str().unwrap())));
    assert!(picked["at"].is_i64() && picked.get("end").is_some() && picked["note_ids"] == json!([n[0]]));
    assert!(q.changes.iter().any(|c| c.outcome == "answered" && c.detail == "Cut the bit about pipelines" && c.note_ids == vec![n[1]]));
    // Notes: the changed ones are applied in v2; an answer in words waits on its note for the next plan.
    let src = s.project.sequence(live).unwrap();
    let note = |id: u64| src.notes.iter().find(|x| x.id == id).unwrap().clone();
    assert_eq!((note(n[0]).status, note(n[0]).applied_in), (NoteStatus::Applied, Some(2)));
    assert_eq!(note(n[1]).replies.last().map(|r| r.text.as_str()), Some("Answer for round 2: Cut the bit about pipelines"));
    assert_eq!(src.plans[0].approved_in, Some(2));
    assert!(s.execute("review.plan.approve", json!({})).is_err(), "once");
    // The flag the fix answered is resolved in v2 (not in v1), and the next review keeps it as is.
    let flag = |seq| s.project.sequence(seq).unwrap().flags.iter().find(|f| f.id == fix).cloned().unwrap();
    assert_eq!((flag(copy).state, flag(copy).fixed_in), (assembly_project::FlagState::Fixed, Some(2)));
    assert_eq!(flag(live).state, assembly_project::FlagState::Fix);
    s.state.active_sequence = Some(copy);
    assert_eq!(s.execute("review.plan.changes", json!({})).unwrap()["changes"].as_array().unwrap().len(), 4);
    let before_v2_review = s.history.undo.len();
    s.execute("review.start", json!({})).unwrap();
    let n4 = s.execute("revision.add", json!({"text":"Tighter"})).unwrap()["note"].as_u64().unwrap();
    s.execute("review.done", json!({})).unwrap();
    assert!(s.execute("review.plan.request", json!({})).unwrap()["prompt"].as_str().unwrap().contains("\"state\": \"fixed\""));
    // The model proposes the same caption fix again: an item for a settled flag alone is dropped.
    let again = json!({"items":[{"kind":"do","flag_ids":[fix],"what":"Fix the show name","commands":[set_text(cap, "x")]},
        {"kind":"do","note_ids":[n4],"what":"Tighten","commands":[set_text(cap, "Tight")]}]});
    let p2 = s.execute("review.plan.set", json!({"reply":again})).unwrap();
    assert_eq!(p2["plan"]["items"].as_array().unwrap().len(), 1, "{p2}");
    assert!(p2["kept"].as_array().unwrap().iter().any(|k| k["state"] == "fixed" && k["fixedIn"] == 2));
    s.state.active_sequence = Some(live);
    // One undo step takes the round back (the v2 review above, its checks run included, is undone first).
    while s.history.undo.len() > before_v2_review {
        s.execute("edit.undo", json!({})).unwrap();
    }
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(copy).is_none());
}

#[test]
fn a_preview_runs_on_a_copy_and_the_live_sequence_is_untouched() {
    let mut s = demo();
    let (cap, n, [fix, _]) = reviewed(&mut s);
    s.execute("review.plan.set", json!({"reply":canned(cap, n, fix)})).unwrap();
    let p = plan(&mut s);
    let pick = item(&p, "Caption tone")["id"].as_str().unwrap().to_string();
    let (before, rev, undo) = (s.project.clone(), s.revision, s.history.undo.len());
    let (_, work) = crate::review_plan::preview_session(&s, &pick, Some(1)).unwrap();
    assert_eq!(work.active_sequence().unwrap().find_caption(ClipId(cap)).unwrap().1.text, "WELCOME TO NORTHWIND PODCAST");
    let shot = s.execute("review.plan.preview", json!({"item":pick,"option":1,"width":160,"height":90})).unwrap();
    assert_eq!(shot["image"]["mimeType"], "image/png");
    // A moving preview: frames across the first 1.2 s of the object (the caption's in-point), each its own time.
    let strip = s.execute("review.plan.preview", json!({"item":pick,"option":1,"width":160,"height":90,"frames":5})).unwrap();
    let times: Vec<i64> = strip["times"].as_array().unwrap().iter().map(|t| t.as_i64().unwrap()).collect();
    let start = s.active_sequence().unwrap().find_caption(ClipId(cap)).unwrap().1.start.0;
    assert_eq!((strip["images"].as_array().unwrap().len(), times[0]), (5, start));
    assert!(times.windows(2).all(|w| w[1] > w[0]), "{times:?}");
    assert!(std::sync::Arc::ptr_eq(&before, &s.project) && s.revision == rev && s.history.undo.len() == undo, "nothing changed");
    assert_eq!(caption_text(&s, cap), "Welcome to Nortwind Podcast");
}

#[test]
fn edits_made_while_a_round_runs_are_kept_and_ids_never_collide() {
    let mut s = demo();
    let (cap, n, [fix, _]) = reviewed(&mut s);
    s.execute("review.plan.set", json!({"reply":canned(cap, n, fix)})).unwrap();
    let p = plan(&mut s);
    for (what, a) in [("Caption tone", json!({"choice":1})), ("What should change here?", json!({"choice":0})), ("Cold open", json!({"byHand":true}))] {
        let mut a = a;
        a["item"] = item(&p, what)["id"].clone();
        s.execute("review.plan.answer", a).unwrap();
    }
    let mut run = PlanRun::start(&s).unwrap();
    assert_eq!(run.labels().len(), 4);
    run.step();
    // Meanwhile the user edits the live sequence: a new caption (new ids) and the reviewed caption's words.
    s.execute("playhead.set", json!({"time":assembly_time::TICKS_PER_SECOND * 30})).unwrap();
    let mine = s.execute("captions.add", json!({"text":"Mine"})).unwrap()["caption"].as_u64().unwrap();
    s.execute("captions.setText", json!({"caption":cap,"text":"Hand edit"})).unwrap();
    assert!(!run.finished());
    let r = run.finish(&mut s).unwrap();
    let copy = assembly_project::ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!(caption_text(&s, mine), "Mine", "the user's edits stay");
    assert_eq!(caption_text(&s, cap), "Hand edit");
    let q = s.project.sequence(copy).unwrap();
    assert_eq!(q.find_caption(ClipId(cap)).unwrap().1.text, "WELCOME TO NORTHWIND PODCAST", "the new version has the round's changes");
    assert!(q.find_caption(ClipId(mine)).is_none());
    assert!(s.project.items.contains_key(&copy) && s.project.root.parent_of(copy).is_some(), "the version is in a bin");
    assert!(s.project.next_id > copy.0, "later ids start past the copy's");
    assert_eq!(r["changed"], 2, "the fix and the pick (a big change carries no model commands: review_bigchange_tests)");
}

/// Three reviews in which the same kind of option was picked for the same topic: the third offers a rule.
#[test]
fn the_same_pick_three_times_offers_a_rule_which_becomes_a_visible_setting() {
    let mut s = demo();
    let mut offer = Value::Null;
    for round in 0..3 {
        s.execute("playhead.set", json!({"time":assembly_time::TICKS_PER_SECOND * (10 + 10 * round)})).unwrap();
        let cap = s.execute("captions.add", json!({"text":format!("Line {round}")})).unwrap()["caption"].as_u64().unwrap();
        s.execute("review.start", json!({})).unwrap();
        let n = s.execute("revision.add", json!({"text":"Calmer","target":{"kind":"caption","id":cap}})).unwrap()["note"].as_u64().unwrap();
        s.execute("review.done", json!({})).unwrap();
        let reply = json!({"items":[{"kind":"pick","note_ids":[n],"what":"Entrance","topic":"Lower third entrance","object_kind":"Lower thirds","options":[
            {"label":"Fade and rise","tag":"calm","commands":[set_text(cap, "a")]},{"label":"Bounce","tag":"lively","commands":[set_text(cap, "b")]}]}]});
        let p = s.execute("review.plan.set", json!({"reply":reply})).unwrap();
        let id = p["plan"]["items"][0]["id"].clone();
        let p = s.execute("review.plan.answer", json!({"item":id,"choice":0})).unwrap();
        offer = p["ruleOffer"].clone();
        if round < 2 {
            assert!(offer.is_null(), "round {round}: not yet");
        }
        let r = s.execute("review.plan.approve", json!({})).unwrap();
        // The next review is of the new version.
        s.state.active_sequence = Some(assembly_project::ItemId(r["sequence"].as_u64().unwrap()));
    }
    assert_eq!((offer["count"].as_u64(), offer["reviews"].as_u64()), (Some(3), Some(3)), "{offer}");
    assert_eq!(offer["text"], "You picked \u{201c}Fade and rise\u{201d} for lower third entrance in 3 of your last 3 reviews. Make it a rule?");
    assert_eq!(offer["reaches"][1]["label"], "Lower thirds in this project");
    s.execute("review.rules.add", json!({"topic":offer["topic"],"choice":offer["choice"],"reach":"kind","objectKind":offer["objectKind"]})).unwrap();
    let rules = s.execute("review.rules.list", json!({})).unwrap();
    assert_eq!(rules["rules"][0]["reach"], "kind");
    // The rule goes into the next request, and is saved with the project.
    assert!(s.execute("review.plan.request", json!({})).unwrap()["prompt"].as_str().unwrap().contains("Fade and rise"));
    let saved = serde_json::to_value(&*s.project).unwrap();
    assert_eq!(saved["review_rules"][0]["topic"], "lower third entrance");
    let id = rules["rules"][0]["id"].as_u64().unwrap_or(1);
    s.execute("review.rules.remove", json!({"id":id})).unwrap();
    assert!(s.project.review_rules.is_empty());
}

/// One follow-up per plan: only what failed, with its exact error, goes back; a fix that passes the check replaces
/// it, one that still fails keeps its reason, answers given meanwhile stay, and its tokens count in the estimate.
#[test]
fn what_failed_the_check_is_asked_again_once_and_fixes_merge_back() {
    let mut s = demo();
    let (cap, n, [fix, _]) = reviewed(&mut s);
    s.execute("review.plan.set", json!({"reply":canned(cap, n, fix)})).unwrap();
    let p = plan(&mut s);
    let (pick, bad) = (item(&p, "Caption tone")["id"].as_str().unwrap().to_string(), item(&p, "Delete nothing real")["id"].as_str().unwrap().to_string());
    let cost = p["cost"].as_u64().unwrap();
    s.execute("review.plan.answer", json!({"item":pick,"choice":0})).unwrap();

    let req = s.execute("review.plan.retryRequest", json!({})).unwrap();
    let prompt = req["prompt"].as_str().unwrap();
    assert_eq!(req["items"], 2, "the failing do and the pick with a failing option; not the big change");
    assert!(prompt.contains("Broken") && prompt.contains("file.save") && prompt.contains("\"index\": 2"), "each failing option with its error");
    assert!(prompt.contains("Welcome to Nortwind Podcast"), "the object's current properties");
    assert!(!prompt.contains("Full redo"), "a full redo is left as it is");

    // The fake model fixes the option and sends the do through another blocked command.
    let reply = json!({"items":[
        {"id":pick,"options":[{"index":2,"label":"Quiet","tag":"quiet","commands":[set_text(cap, "welcome to northwind podcast")],"cost_k":2}]},
        {"id":bad,"commands":[{"id":"file.export","params":{}}]}]});
    let r = s.execute("review.plan.retry", json!({"reply":format!("Fixed:\n{reply}"),"cost":9})).unwrap();
    assert_eq!((r["retry"]["fixed"].as_u64(), r["retry"]["stillFailing"].as_u64()), (Some(1), Some(1)));
    let o = &item(&r, "Caption tone")["options"][2];
    assert_eq!((o["label"].as_str(), o.get("problem").is_none()), (Some("Quiet"), true), "{o}");
    assert_eq!(item(&r, "Caption tone")["choice"], 0, "the answer given meanwhile stays");
    assert!(item(&r, "Delete nothing real")["problem"].as_str().unwrap().contains("file.export"), "still failing: its new reason");
    assert_eq!(r["plan"]["retried"], true);
    assert_eq!(r["cost"].as_u64().unwrap(), cost + 3 + 9, "the picked option and the retry count");
    // Once per plan.
    assert!(s.execute("review.plan.retryRequest", json!({})).unwrap()["prompt"].is_null());
    assert!(s.execute("review.plan.retry", json!({"reply":"{\"items\":[]}"})).is_err());
    s.execute("review.plan.answer", json!({"item":pick,"choice":2})).unwrap();
}

/// The round screen reads `appa.reviewChanges` in the new version's time: a cut early in the edit moves the later
/// change's time by what was cut.
#[test]
fn the_round_changes_are_listed_in_the_new_versions_time() {
    let mut s = demo();
    let cap = s.execute("captions.add", json!({"text":"Welcome"})).unwrap()["caption"].as_u64().unwrap();
    let q = s.active_sequence().unwrap();
    let track = q.video_tracks.iter().find(|t| t.items.len() >= 2).expect("a track with two clips");
    let (first, later) = (track.items[0].clone(), track.items[1].clone());
    let at = assembly_time::Tick(later.start.0 + later.duration.0 / 2);
    s.execute("review.start", json!({})).unwrap();
    let n1 = s.execute("revision.add", json!({"start":first.start.0,"text":"Cut this shot"})).unwrap()["note"].as_u64().unwrap();
    let n2 = s.execute("revision.add", json!({"start":at.0,"text":"Say Northwind here"})).unwrap()["note"].as_u64().unwrap();
    s.execute("review.done", json!({})).unwrap();
    let reply = json!({"items":[
        {"kind":"do","note_ids":[n1],"what":"Cut the first shot","commands":[{"id":"timeline.trim","params":{"clip":first.id.0,"edge":"out","mode":"ripple","deltaFrames":-12}}]},
        {"kind":"do","note_ids":[n2],"what":"Say Northwind","commands":[set_text(cap, "Welcome to Northwind")]}]});
    s.execute("review.plan.set", json!({"reply":reply})).unwrap();
    let r = s.execute("review.plan.approve", json!({})).unwrap();
    let copy = assembly_project::ItemId(r["sequence"].as_u64().unwrap());
    let q = s.project.sequence(copy).unwrap();
    assert!(q.changes.iter().all(|c| c.outcome == "changed"), "{:?}", q.changes);
    let listed: Vec<Value> = serde_json::from_str(s.project.item(copy).unwrap().metadata.get("appa.reviewChanges").unwrap()).unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    let second = listed.iter().find(|c| c["note_ids"] == json!([n2])).unwrap();
    let moved = second["at"].as_i64().unwrap();
    // The same moment of footage: the later clip, now earlier by what the trim took out.
    let clip = q.video_tracks.iter().find_map(|t| t.item(later.id)).unwrap();
    let cut = later.start.0 - clip.start.0;
    assert!(cut > 0, "the ripple trim moved the later clip");
    assert_eq!(moved, at.0 - cut, "the later change's time is the new version's: {listed:?}");
}

/// Flags whose fix follows from their facts are the app's: an uncredited picture with a credit line in its record
/// gets that credit as a caption while it shows, one without gets a three-way question, an unsourced number a
/// question. A model command that leans on the selection (no ids) is refused.
#[test]
fn photo_and_number_flags_are_answered_from_their_facts_and_selection_commands_are_refused() {
    let mut s = demo();
    let clip = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).next().unwrap().clone();
    let flag = |id: u64, state: assembly_project::FlagState, facts: &[(&str, &str)]| assembly_project::ReviewFlag {
        id,
        at: clip.start,
        on: Some(assembly_project::NoteTarget::Clip { id: clip.id.0, name: "photo".into() }),
        kind: if facts[0].1 == "number" { "Number".into() } else { "Image".into() },
        check: format!("Check {id}"),
        reason: "r".into(),
        state,
        // No key: the checks run at review start leave hand-added flags alone.
        key: String::new(),
        facts: facts.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        fixed_in: None,
    };
    let flags = vec![
        flag(
            1,
            assembly_project::FlagState::Fix,
            &[("rule", "image"), ("credit", "none"), ("provider", "Wikimedia Commons"), ("attribution", "Photo: Jane Doe, CC BY 4.0")],
        ),
        flag(2, assembly_project::FlagState::Open, &[("rule", "image"), ("credit", "none"), ("provider", "Wikimedia Commons")]),
        flag(3, assembly_project::FlagState::Open, &[("rule", "number"), ("numbers", "2,000,000+")]),
    ];
    s.edit_sequence("flags", move |q, _, _| {
        q.flags = flags;
        Ok(())
    })
    .unwrap();
    s.execute("review.start", json!({})).unwrap();
    let n = s.execute("revision.add", json!({"start":clip.start.0,"text":"Turn this shot off","target":{"kind":"clip","id":clip.id.0}})).unwrap()["note"]
        .as_u64()
        .unwrap();
    s.execute("review.done", json!({})).unwrap();
    let prompt = s.execute("review.plan.request", json!({})).unwrap()["prompt"].as_str().unwrap().to_string();
    assert!(prompt.contains("\"app_handles\": true") && prompt.contains("\"acts_on\""), "the request names the ids and hands these flags to the app");
    assert!(prompt.contains("\"id\": \"clip.enable\"") && prompt.contains("never on a selection"), "id-based command shapes and the rule");
    // The model leans on the selection, and answers a flag the app handles.
    let reply = json!({"items":[
        {"kind":"do","note_ids":[n],"what":"Turn it off","commands":[{"id":"clip.enable","params":{}}]},
        {"kind":"ask","flag_ids":[2],"question":"Fix the photo?","options":[{"label":"Fix it","commands":[{"id":"clip.enable","params":{}}]},{"label":"Fine as is"}]}]});
    let p = s.execute("review.plan.set", json!({"reply":reply})).unwrap();
    let items = p["plan"]["items"].as_array().unwrap().clone();
    let off = items.iter().find(|i| i["note_ids"] == json!([n])).unwrap();
    assert!(off["problem"].as_str().unwrap().contains("needs `clips`"), "{off}");
    assert!(!items.iter().any(|i| i["question"] == "Fix the photo?"), "the model's item for an app flag is dropped");
    let by_flag = |id: u64| items.iter().find(|i| i["flag_ids"] == json!([id])).unwrap_or_else(|| panic!("no item for flag {id}: {items:?}")).clone();
    let credit = by_flag(1);
    assert_eq!((credit["kind"].as_str(), credit["on"].as_bool()), (Some("do"), Some(true)), "{credit}");
    assert_eq!(credit["commands"][0]["params"]["trackName"], "Credits");
    assert_eq!(credit["commands"][0]["params"]["text"], "Photo: Jane Doe, CC BY 4.0");
    let labels = |i: &Value| i["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(labels(&by_flag(2)), ["Add a credit", "Replace the photo", "Fine as is"]);
    let number = by_flag(3);
    assert_eq!((number["kind"].as_str(), labels(&number).last().map(String::as_str)), (Some("ask"), Some("Fine as is")));
    // Answer and approve: the credit is on a Credits caption track while the photo shows.
    // "Fine as is" on the uncredited photo: the user's judgment, so the flag is kept as is in both versions.
    s.execute("review.plan.answer", json!({"item":by_flag(2)["id"],"choice":2})).unwrap();
    s.execute("review.plan.answer", json!({"item":number["id"],"choice":0})).unwrap();
    let live = s.state.active_sequence.unwrap();
    let r = s.execute("review.plan.approve", json!({})).unwrap();
    let copy = s.project.sequence(assembly_project::ItemId(r["sequence"].as_u64().unwrap())).unwrap();
    let state = |q: &assembly_project::Sequence, id: u64| q.flags.iter().find(|f| f.id == id).unwrap().state;
    let reviewed = s.project.sequence(live).unwrap();
    assert_eq!((state(copy, 2), state(reviewed, 2)), (assembly_project::FlagState::Ok, assembly_project::FlagState::Ok));
    assert_eq!(state(copy, 3), assembly_project::FlagState::Open, "a source answer in words leaves the number flag open");
    assert_eq!(state(copy, 1), assembly_project::FlagState::Fixed, "the credit ran");
    let track = copy.caption_tracks.iter().find(|t| t.name == "Credits").expect("a Credits track");
    assert_eq!((track.captions[0].text.as_str(), track.captions[0].start), ("Photo: Jane Doe, CC BY 4.0", clip.start));
}

/// A moving preview starts where the object shows: the frames before it is visible (a shot opening on black) are
/// skipped, so the first tile is not black; five frames over the entrance.
#[test]
fn a_moving_preview_starts_where_the_object_is_visible() {
    let mut s = demo();
    let seq = s.state.active_sequence.unwrap();
    let q = s.active_sequence().unwrap();
    let clip =
        q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.start > assembly_time::Tick::ZERO).unwrap_or_else(|| &q.video_tracks[0].items[0]).clone();
    let dark = |s: &Session, t: assembly_time::Tick| {
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let img = assembly_render::render_sequence(
            &s.project,
            seq,
            t,
            assembly_render::RenderOptions { scale: 0.05, captions: true, ..Default::default() },
            &provider,
        );
        !img.over_black_rgba8().chunks_exact(4).any(|p| p.iter().take(3).any(|c| *c > 12))
    };
    s.execute("review.start", json!({})).unwrap();
    let n = s.execute("revision.add", json!({"start":clip.start.0,"text":"Calmer","target":{"kind":"clip","id":clip.id.0}})).unwrap()["note"].as_u64().unwrap();
    s.execute("review.done", json!({})).unwrap();
    let reply = json!({"items":[{"kind":"pick","note_ids":[n],"what":"Entrance","options":[
        {"label":"A","commands":[{"id":"clip.enable","params":{"clips":[clip.id.0]}}]},{"label":"B","commands":[]},{"label":"C","commands":[]}]}]});
    s.execute("review.plan.set", json!({"reply":reply})).unwrap();
    let times = crate::review_plan::preview_times(&s, "i1", 5).unwrap();
    assert_eq!(times.len(), 5);
    assert!(!dark(&s, times[0]), "the first tile shows something");
    assert!(times[0] >= clip.start && times.windows(2).all(|w| w[0] <= w[1]));
    // On black until a title comes in at 1 s: the preview starts with the title.
    let mut b = Session::default();
    b.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":1,"audio":0})).unwrap();
    let t1 = assembly_time::TICKS_PER_SECOND;
    b.execute("graphics.newText", json!({"text":"TITLE","time":t1,"newClip":true,"seconds":3})).unwrap();
    let bseq = b.state.active_sequence.unwrap();
    let from = crate::review_plan::first_visible(&b, bseq, assembly_time::Tick::ZERO, assembly_time::Tick(4 * t1));
    assert!(from.0 >= t1 && from.0 < t1 + t1 / 5, "{from:?}");
}

/// A note typed in Chat (product decision 2026-11-28): its request carries the "Looking at" line and the transcript around
/// it, and with `frame` the program frame at the note as a PNG; without `frame` no picture is made.
#[test]
fn a_typed_notes_request_carries_looking_at_the_transcript_and_the_frame_when_asked() {
    let mut s = demo();
    let n = s
        .execute("revision.add", json!({"start":0,"duration":2 * assembly_time::TICKS_PER_SECOND,"text":"Make this brighter","source":"typed","round":1}))
        .unwrap()["note"]
        .as_u64()
        .unwrap();
    let r = s.execute("review.note.request", json!({"note":n,"looking":"Looking at: Clip A","frame":true})).unwrap();
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("\"looking_at\": \"Looking at: Clip A\"") && prompt.contains("\"transcript\""), "{prompt}");
    assert!(prompt.contains("{\\\"answer\\\"") || prompt.contains("{\"answer\""), "the rules say how to answer a question instead");
    assert_eq!(r["image"]["media_type"], "image/png");
    assert!(r["image"]["data"].as_str().is_some_and(|d| d.len() > 100));
    let w = r["image"]["width"].as_u64().unwrap();
    assert!(w > 0 && w <= 768, "fitted: {w}");
    let plain = s.execute("review.note.request", json!({"note":n})).unwrap();
    assert!(plain["image"].is_null(), "no picture unless asked");
}

/// The note's reply can say it was no change: a question's answer, or a job for Chat; items still read as before.
#[test]
fn a_notes_reply_can_be_an_answer_or_a_job_for_chat() {
    let mut s = demo();
    let n = s.execute("revision.add", json!({"start":0,"text":"what is at 0:01?","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let a = s.execute("review.note.options", json!({"note":n,"reply":"Here: {\"answer\":\"A title card.\"}"})).unwrap();
    assert_eq!((a["answer"].as_str(), a["note"].as_u64()), (Some("A title card."), Some(n)));
    let c = s.execute("review.note.options", json!({"note":n,"reply":"{\"chat\":true}"})).unwrap();
    assert_eq!(c["chat"], true);
    assert!(c["item"].is_null());
    let obj = s.execute("review.note.options", json!({"note":n,"reply":{"answer":"Yes."}})).unwrap();
    assert_eq!(obj["answer"], "Yes.");
    let cap = s.execute("captions.add", json!({"text":"Helo"})).unwrap()["caption"].as_u64().unwrap();
    let reply = json!({"items":[{"kind":"pick","note_ids":[n],"what":"Fixing the word","options":[{"label":"Hello","commands":[set_text(cap, "Hello")]},{"label":"Hi","commands":[set_text(cap, "Hi")]}]}]});
    let item = s.execute("review.note.options", json!({"note":n,"reply":reply.to_string()})).unwrap();
    assert_eq!(item["item"]["options"].as_array().map(Vec::len), Some(2));
    assert!(item["answer"].is_null());
    assert!(s.execute("review.note.options", json!({"note":n,"reply":"no json here"})).is_err());
}

/// A drawing goes on the picture sent with the note: magenta along a box's edges, nothing inside it.
#[test]
fn a_notes_drawing_is_burned_into_its_picture() {
    let (w, h) = (100, 50);
    let mut px = vec![0u8; w * h * 4];
    let mark = assembly_project::Mark { shape: assembly_project::Shape::Box, points: vec![[0.2, 0.2], [0.8, 0.8]] };
    crate::review_plan::burn_mark(&mut px, w, h, &mark);
    let at = |x: usize, y: usize| &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
    assert_eq!(at(50, 10), &[255, 0, 200, 255], "top edge");
    assert_eq!(at(20, 25), &[255, 0, 200, 255], "left edge");
    assert_eq!(at(50, 25), &[0, 0, 0, 0], "inside stays");
    // Points from a hostile file stay on the picture.
    let wild = assembly_project::Mark { shape: assembly_project::Shape::Pen, points: vec![[-5.0, 9.0], [f32::NAN, 0.5], [2.0, 2.0]] };
    crate::review_plan::burn_mark(&mut px, w, h, &wild);
}

/// Option labels say what the user will see (product decision 2026-11-28: "Widen to wide shot used right after 52.5%"): bare
/// numbers, percents, seconds, scale factors and ids are taken out with the words that led to them; m:ss times and
/// plain words stay.
#[test]
fn option_labels_keep_no_internal_numbers() {
    use crate::review_plan::plain_label;
    for (raw, want) in [
        ("Widen to wide shot used right after 52.5%", "Widen to wide shot"),
        ("Widen to medium shot, use that 2.14 88", "Widen to medium shot"),
        ("Zoom to 120% on Nick", "Zoom on Nick"),
        ("Cut to clip 3644 at 12.5s", "Cut"),
        ("Show Nick while he talks (0:15\u{2013}0:20)", "Show Nick while he talks (0:15\u{2013}0:20)"),
        ("Show the wide shot of the table at 0:15", "Show the wide shot of the table at 0:15"),
        ("Slow the push-in to 1.5x", "Slow the push-in"),
        ("Keep the 4K shot of Doug", "Keep the 4K shot of Doug"),
        ("Use the 2-shot", "Use the 2-shot"),
        ("Hold on Doug for #12", "Hold on Doug"),
    ] {
        assert_eq!(plain_label(raw), want, "{raw}");
    }
    assert_eq!(plain_label("52.5% 88"), "");
}

/// The note's options come back with plain labels (the model's leaked numbers cleaned), an option left with no
/// words named by its letter, and the item's `what` cleaned the same way.
#[test]
fn a_notes_options_are_cleaned_to_plain_words() {
    let mut s = demo();
    let n = s.execute("revision.add", json!({"start":0,"text":"show Nick","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let cap = s.execute("captions.add", json!({"text":"Helo"})).unwrap()["caption"].as_u64().unwrap();
    let reply = json!({"items":[{"kind":"pick","note_ids":[n],"what":"Widening to 52.5%","options":[
        {"label":"Widen to wide shot used right after 52.5%","commands":[set_text(cap, "Hello")]},
        {"label":"2.14 88","commands":[set_text(cap, "Hi")]}]}]});
    let r = s.execute("review.note.options", json!({"note":n,"reply":reply})).unwrap();
    let labels: Vec<&str> = r["item"]["options"].as_array().unwrap().iter().filter_map(|o| o["label"].as_str()).collect();
    assert_eq!(labels, ["Widen to wide shot", "Option B"]);
    assert_eq!(r["item"]["what"], "Widening");
    let prompt = s.execute("review.note.request", json!({"note":n})).unwrap()["prompt"].as_str().unwrap().to_string();
    assert!(prompt.contains("what the user will SEE") && prompt.contains("Never put numbers from the data in a label"), "{prompt}");
}

/// An option's moving preview: its commands made on a trial copy and frames rendered across the note's range as
/// small JPEGs; the live project is untouched, and an option with no commands has no preview.
#[test]
fn a_note_options_preview_renders_frames_from_a_trial_copy() {
    let mut s = demo();
    let tps = assembly_time::TICKS_PER_SECOND;
    let n = s.execute("revision.add", json!({"start":0,"duration":2 * tps,"text":"fix the word","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let cap = s.execute("captions.add", json!({"text":"Helo"})).unwrap()["caption"].as_u64().unwrap();
    let (rev, undo) = (s.revision, s.history.undo.len());
    let r = s.execute("review.note.preview", json!({"note":n,"commands":[set_text(cap, "Hello")],"frames":4,"size":160})).unwrap();
    let frames = r["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 4);
    for f in frames {
        assert_eq!(f["mimeType"], "image/jpeg");
        assert!(f["data"].as_str().is_some_and(|d| d.len() > 100));
        assert!(f["width"].as_u64().unwrap() <= 160 && f["height"].as_u64().unwrap() <= 160);
        let t = f["time"].as_i64().unwrap();
        assert!((0..2 * tps).contains(&t), "inside the note's range: {t}");
    }
    let times: Vec<i64> = frames.iter().filter_map(|f| f["time"].as_i64()).collect();
    assert!(times.windows(2).all(|w| w[0] < w[1]), "spread across the range: {times:?}");
    assert_eq!(caption_text(&s, cap), "Helo", "the live project is untouched");
    assert_eq!((s.revision, s.history.undo.len()), (rev, undo));
    assert!(s.execute("review.note.preview", json!({"note":n,"commands":[]})).is_err(), "no commands, no preview");
    // The trial copy has the change.
    let trial = crate::review_plan::note_trial(&s, &[set_text(cap, "Hello")]).unwrap();
    assert_eq!(caption_text(&trial, cap), "Hello");
}

/// A note option that names its clips for a command that wants a selection (`clip.enable {clips}`, a "show
/// Nick" note: turn off the B-roll on top) passes the check with nothing selected, as it runs: Session::execute
/// selects the named clips first. Before, every such option failed with "no clips selected" and had no preview.
#[test]
fn a_note_option_naming_its_clips_passes_the_check_with_nothing_selected() {
    let mut s = demo();
    s.state.selection.clear();
    // The music on A2: turning it off leaves no hole in the picture or the dialogue, so the option checks (11-30: no
    // gap on picture/dialogue) pass; turning off V1's only clip would rightly fail them.
    let clip = s.active_sequence().unwrap().audio_tracks[1].items[0].id.0;
    let n = s.execute("revision.add", json!({"start":0,"text":"turn the music off here","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let toggle = json!({"id":"clip.enable","params":{"clips":[clip]}});
    let reply = json!({"items":[{"kind":"pick","note_ids":[n],"what":"Hiding the clip","options":[{"label":"Hide it","commands":[toggle.clone()]},{"label":"Hide nothing","commands":[{"id":"clip.enable","params":{}}]}]}]});
    let r = s.execute("review.note.options", json!({"note":n,"reply":reply})).unwrap();
    let options = r["item"]["options"].as_array().unwrap();
    assert!(options[0]["problem"].is_null(), "named clips: no problem: {}", options[0]);
    assert_eq!(options[0]["commands"].as_array().map(Vec::len), Some(1));
    assert!(options[1]["problem"].as_str().is_some_and(|p| p.contains("needs `clips`")), "nothing named, nothing selected: {}", options[1]);
    let trial = crate::review_plan::note_trial(&s, &[toggle]).unwrap();
    let enabled = |s: &Session| s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.enabled;
    assert_ne!(enabled(&trial), enabled(&s), "the trial copy has the change, the live one not");
    assert!(s.state.selection.is_empty(), "the user's selection is untouched");
}

/// The camera clips of a note's range (V1 with its own sound on A1 in the fixture), with their framing; a cropped
/// clip's whole camera picture goes along when the connection sees images (a "show Nick" note: the AI could
/// not see who else was in the shot, so it offered words only).
#[test]
fn a_notes_request_carries_the_camera_its_framing_and_the_whole_camera_picture() {
    let mut s = demo();
    let tps = assembly_time::TICKS_PER_SECOND;
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    let n = s.execute("revision.add", json!({"start":clip.start.0,"duration":tps,"text":"show the other person","source":"typed","round":1})).unwrap()["note"]
        .as_u64()
        .unwrap();
    let r = s.execute("review.note.request", json!({"note":n,"frame":true})).unwrap();
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("\"camera\"") && prompt.contains(&format!("\"clip\": {}", clip.id.0)), "the camera clips are listed: {prompt}");
    assert!(r["camera_image"].is_null(), "uncropped: the program already shows the whole camera picture");
    s.execute("effects.apply", json!({"clips":[clip.id.0],"effect":"crop"})).unwrap();
    for (param, value) in [("left", 30.0), ("right", 30.0)] {
        s.execute("effects.setParam", json!({"clip":clip.id.0,"effect":"crop","param":param,"value":value})).unwrap();
    }
    let r = s.execute("review.note.request", json!({"note":n,"frame":true})).unwrap();
    let prompt = r["prompt"].as_str().unwrap();
    assert!(prompt.contains("\"left\": 30.0") && prompt.contains("\"picture_at_s\""), "the framing and where the picture is from: {prompt}");
    assert_eq!(r["camera_image"]["media_type"], "image/png");
    assert!(r["camera_image"]["data"].as_str().is_some_and(|d| d.len() > 100));
    let plain = s.execute("review.note.request", json!({"note":n})).unwrap();
    assert!(plain["camera_image"].is_null(), "no picture unless asked");
}

/// The note prompt asks for commands on every option the material can make, honesty when it cannot, and a `still`
/// for an option with no commands.
#[test]
fn the_note_prompt_requires_commands_for_every_option_that_can_be_made() {
    let mut s = demo();
    let n = s.execute("revision.add", json!({"start":0,"text":"show Nick","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let prompt = s.execute("review.note.request", json!({"note":n})).unwrap()["prompt"].as_str().unwrap().to_string();
    for want in [
        "Every option carries the commands that make it whenever the project's material can make it",
        "it is not an option",
        "at least one option with commands",
        "\"still\"",
    ] {
        assert!(prompt.contains(want), "{want}: {prompt}");
    }
}

/// An option with no commands keeps the AI's picture hint, cleaned; junk is dropped.
#[test]
fn a_command_less_options_still_hint_is_kept_clean() {
    use crate::review_note_visual::clean_still;
    let mut s = demo();
    let n = s.execute("revision.add", json!({"start":0,"text":"cut to Nick's camera","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let reply = json!({"items":[{"kind":"ask","note_ids":[n],"what":"Showing Nick","question":"Which?","options":[
        {"label":"Cut to Nick's own camera","still":{"show":"program","at_s":0.5,"missing":"No shot of Nick at 0:17"}},
        {"label":"Reframe onto Nick","still":{"show":"camera","box":[0.9,0.8,0.5,0.2]}},
        {"label":"Leave it"}]}]});
    let r = s.execute("review.note.options", json!({"note":n,"reply":reply})).unwrap();
    let o = r["item"]["options"].as_array().unwrap();
    assert_eq!(o[0]["still"]["missing"], "No shot of Nick at 0:17");
    assert_eq!(o[1]["still"]["box"], json!([0.5, 0.2, 0.9, 0.8]), "corners sorted");
    assert_eq!(o[1]["still"]["show"], "camera");
    assert!(o[2]["still"].is_null());
    assert!(clean_still(&json!({"box":[0.1, f64::NAN]})).get("box").is_none());
    assert_eq!(clean_still(&json!({"box":[0.1, 0.1, 0.6, 0.9]}))["show"], "camera", "a box means the camera picture");
    assert!(clean_still(&json!("camera")).is_null());
}

/// The picture of an option with no commands: the whole camera picture with the proposed framing boxed in the brand
/// orange, or the program frame; `missing` comes back for the tile to say plainly. Nothing changes.
#[test]
fn a_still_shows_the_camera_with_the_proposed_framing_or_the_program_frame() {
    let mut s = demo();
    let tps = assembly_time::TICKS_PER_SECOND;
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    let n = s.execute("revision.add", json!({"start":clip.start.0,"duration":tps,"text":"reframe","source":"typed"})).unwrap()["note"].as_u64().unwrap();
    let rev = s.revision;
    let cam = s.execute("review.note.still", json!({"note":n,"still":{"show":"camera","box":[0.5,0.1,0.95,0.9]},"size":200})).unwrap();
    assert_eq!(cam["frame"]["view"], "camera");
    assert_eq!(cam["frame"]["mimeType"], "image/jpeg");
    assert!(cam["frame"]["width"].as_u64().unwrap() <= 200);
    let prog = s.execute("review.note.still", json!({"note":n,"still":{"missing":"No shot of Nick here"}})).unwrap();
    assert_eq!((prog["frame"]["view"].as_str(), prog["frame"]["missing"].as_str()), (Some("program"), Some("No shot of Nick here")));
    let bare = s.execute("review.note.still", json!({"note":n})).unwrap();
    assert_eq!(bare["frame"]["view"], "program");
    assert_eq!(s.revision, rev, "nothing changes");
    // The orange box is drawn on the picture's edges, the inside untouched.
    let (w, h) = (100, 50);
    let mut px = vec![0u8; w * h * 4];
    crate::review_note_visual::draw_box(&mut px, w, h, [0.2, 0.2, 0.8, 0.8], [255, 92, 56, 255]);
    assert_eq!(&px[(10 * w + 50) * 4..(10 * w + 50) * 4 + 4], &[255, 92, 56, 255]);
    assert_eq!(&px[(25 * w + 50) * 4..(25 * w + 50) * 4 + 4], &[0, 0, 0, 0]);
    crate::review_note_visual::draw_box(&mut px, w, h, [f32::NAN, -3.0, 9.0, 2.0], [1, 2, 3, 4]);
}
