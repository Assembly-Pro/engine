//! Raw-action guard and missing-tools log (framework middle-layer spec 6.1-6.3).
use assembly_engine::{Session, assistant_guard};
use serde_json::{Value, json};

fn session() -> (Session, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("appa-guard-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    s.prefs_path = Some(dir.join("preferences.json"));
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    (s, dir)
}
fn request(s: &mut Session, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":commands,"request":"tidy the selection"})
}
fn lines(dir: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("missing-tools.jsonl")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn tiny_list_is_a_subset_of_the_assistant_allow_list() {
    let mut s = Session::default();
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    let allowed: Vec<_> = c["commands"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect();
    for id in assistant_guard::TINY_ACTIONS {
        assert!(allowed.iter().any(|a| a == id), "{id} is not on the assistant allow-list");
    }
    assert_eq!(c["rawActions"]["limit"], assistant_guard::RAW_ACTION_LIMIT);
}

#[test]
fn five_tiny_actions_pass_six_or_a_big_action_are_refused_and_raw_use_is_logged() {
    let (mut s, dir) = session();
    let tiny = |n: usize| json!(vec![json!({"id":"edit.deselectAll","params":{}}); n]);
    let five = request(&mut s, tiny(assistant_guard::RAW_ACTION_LIMIT));
    s.execute("podcast.assistant.preview", five.clone()).unwrap();
    assert_eq!(lines(&dir).len(), 0, "preview never logs");
    s.execute("podcast.assistant.apply", five).unwrap();

    let six = request(&mut s, tiny(assistant_guard::RAW_ACTION_LIMIT + 1));
    let before = s.revision;
    for id in ["podcast.assistant.preview", "podcast.assistant.apply"] {
        let e = s.execute(id, six.clone()).unwrap_err().to_string();
        assert!(e.contains("limited to 5 tiny actions"), "{e}");
    }
    let big = request(&mut s, json!([{"id":"timeline.razor","params":{}}]));
    let e = s.execute("podcast.assistant.apply", big.clone()).unwrap_err().to_string();
    assert!(e.contains("`timeline.razor` is not a tiny action"), "{e}");
    assert_eq!(s.revision, before, "refused batches change nothing");

    let log = lines(&dir);
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["kind"], "raw-actions");
    assert_eq!(log[0]["request"], "tidy the selection");
    assert_eq!(log[0]["actions"]["edit.deselectAll"], 5);
    assert_eq!(log[0]["commands"].as_array().unwrap().len(), 5);
    assert_eq!(log[0]["limit"], 5);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn fixed_workflow_steps_use_the_unguarded_batch() {
    let (mut s, dir) = session();
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    let scene = c["sceneFormat"]["example"].clone();
    let batch = request(&mut s, json!([{"id":"podcast.graphic.importScene","params":{"scene":scene}}]));
    assert!(s.execute("podcast.assistant.apply", batch.clone()).is_err());
    assembly_engine::podcast_assistant::preview_batch(&mut s, &batch).unwrap();
    assert_eq!(assembly_engine::podcast_assistant::apply_batch(&mut s, &batch).unwrap()["applied"], 1);
    assert!(lines(&dir).is_empty(), "step edits are not raw actions");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn missing_tool_requests_and_step_proposals_are_logged_as_data() {
    let (mut s, dir) = session();
    let r = assembly_engine::assistant_guard::missing_tool(&mut s, &json!({"request":"make the intro punchier"})).unwrap();
    assert_eq!(r["kind"], "uncovered-request");
    let step = json!({"name":"Intro tightener","settings":["target_seconds"],"examples":["make the intro punchier"]});
    let r = assembly_engine::assistant_guard::missing_tool(
        &mut s,
        &json!({"request":"punchier intro","instruction":"drop the false start","proposedStepType":step}),
    )
    .unwrap();
    assert_eq!(r["kind"], "step-proposal");
    assert!(assembly_engine::assistant_guard::missing_tool(&mut s, &json!({"request":" "})).is_err());
    assert!(assembly_engine::assistant_guard::missing_tool(&mut s, &json!({"request":"x","proposedStepType":"run me"})).is_err());
    let log = lines(&dir);
    assert_eq!(log.len(), 2);
    assert_eq!(log[1]["proposed_step_type"], step);
    assert_eq!(log[1]["instruction"], "drop the false start");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn no_data_folder_means_no_log_and_no_error() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    assert_eq!(assembly_engine::assistant_guard::missing_tool(&mut s, &json!({"request":"x"})).unwrap()["logged"], false);
}

#[test]
fn a_raw_track_change_may_only_mute_solo_or_enable() {
    let set = |params: Value| json!({"commands":[{"id":"timeline.setTrack","params":params}]});
    assert!(assistant_guard::check(&set(json!({"track":"A1","muted":true,"solo":false,"enabled":true}))).is_ok());
    for key in ["name", "volumeDb", "pan", "locked"] {
        let e = assistant_guard::check(&set(json!({"track":"A1", key: 1}))).unwrap_err().to_string();
        assert!(e.contains(&format!("not set `{key}`")), "{e}");
    }
}
