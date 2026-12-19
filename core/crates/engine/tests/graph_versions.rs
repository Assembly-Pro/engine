//! Editability rule 3: each workflow run puts its edits on one new numbered version of the sequence and never
//! alters the previous one.
use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime;
use assembly_project::ItemId;
use serde_json::{Value, json};

fn session(root: &std::path::Path) -> Session {
    std::fs::create_dir_all(root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"ep","title":"Ep12 interview","durationSeconds":6,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":[{"word":"Hello","start":0,"end":1,"speaker":0}]})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000)).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    s
}
fn ok(s: &mut Session, p: Value) -> Value {
    let v = graph_runtime::request(s, &p).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn act(s: &mut Session, op: &str, node: &str, extra: Value) {
    let i = ok(s, json!({"op":"inspect"}));
    let mut p = json!({"op":op,"node_id":node,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    if op == "apply" {
        p["review_token"] = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == node).unwrap()["review_token"].clone();
    }
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    ok(s, p);
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
/// Two gain steps; the second continues from the first one's result.
fn two_steps(track: u64) -> Value {
    two_gains(track, -6.0)
}
fn two_gains(track: u64, first_db: f64) -> Value {
    json!({"format":"appa.workflow","version":1,"id":"two-gains","name":"Two gains","nodes":[
        node("project","project.context",json!({})),node("tracks","project.tracks",json!({})),
        node("gain","audio.gain.plan",json!({"target_track":track,"volume_db":first_db})),node("review","review.native",json!({})),node("apply","native.apply",json!({})),
        node("next","native.result_context",json!({})),node("tracks2","project.tracks",json!({})),
        node("gain2","audio.gain.plan",json!({"target_track":track,"volume_db":-9})),node("review2","review.native",json!({})),node("apply2","native.apply",json!({}))],
    "edges":[edge("project","project","tracks","project"),edge("tracks","tracks","gain","tracks"),edge("gain","proposal","review","proposal"),edge("review","reviewed","apply","reviewed"),
        edge("apply","result","next","result"),edge("next","project","tracks2","project"),edge("tracks2","tracks","gain2","tracks"),edge("gain2","proposal","review2","proposal"),edge("review2","reviewed","apply2","reviewed")],
    "outputs":[{"name":"result","node":"apply2","port":"result"}]})
}
fn run(s: &mut Session, run_id: &str) {
    let track = s.active_sequence().unwrap().audio_tracks[0].id.0;
    let i = ok(s, json!({"op":"inspect"}));
    let mut start = json!({"op":"start","run_id":run_id,"graph":two_steps(track),"binding":i["binding"],"expected_project_revision":i["project_revision"]});
    if i["snapshot"].is_object() {
        start["expected_previous_run_revision"] = i["snapshot"]["revision"].clone();
    }
    ok(s, start);
    for (review, apply) in [("review", "apply"), ("review2", "apply2")] {
        act(s, "review", review, json!({"decisions":{"approved":true}}));
        act(s, "apply", apply, json!({}));
    }
    assert_eq!(ok(s, json!({"op":"inspect"}))["snapshot"]["status"], "succeeded");
}
fn sequence(s: &Session, name: &str) -> ItemId {
    s.project.sequences().find(|item| item.name == name).unwrap_or_else(|| panic!("no sequence named {name}")).id
}

#[test]
fn each_run_makes_one_new_version_and_leaves_the_previous_one_untouched() {
    let root = std::env::temp_dir().join(format!("appa-versions-{}", std::process::id()));
    let mut s = session(&root);
    let original = s.state.active_sequence.unwrap();
    // An episode import's untouched recording is "<title> — Source"; it stays untagged and its edit is "<title>".
    let base = s.project.item(original).unwrap().name.replace(" — Source", "");
    assert_ne!(base, s.project.item(original).unwrap().name, "the episode source is the bound sequence");
    let before = s.project.sequence(original).unwrap().clone();
    let count = s.project.sequences().count();

    run(&mut s, "first");
    let v2 = sequence(&s, &format!("{base} v1"));
    assert_eq!(s.project.sequences().count(), count + 1, "two steps, one version");
    assert_eq!(s.project.sequence(original).unwrap(), &before, "the original is never altered");
    assert_eq!(s.state.active_sequence, Some(v2));
    assert_eq!(s.project.sequence(v2).unwrap().audio_tracks[0].volume_db, -9.0);
    let v2_after = s.project.sequence(v2).unwrap().clone();

    run(&mut s, "second");
    let v3 = sequence(&s, &format!("{base} v2"));
    assert_eq!(s.project.sequences().count(), count + 2);
    assert_eq!(s.project.sequence(v2).unwrap(), &v2_after, "the previous version is never altered");
    assert_eq!(s.state.active_sequence, Some(v3));
    let _ = std::fs::remove_dir_all(&root);
}

/// A first step that names the bound sequence without changing it (as Import media does) does not make it the run's
/// own: the next step's change still goes to a new version, and the previous version is left as it was.
#[test]
fn a_step_that_leaves_the_bound_sequence_unchanged_does_not_make_it_the_runs_own() {
    let root = std::env::temp_dir().join(format!("appa-versions-untouched-{}", std::process::id()));
    let mut s = session(&root);
    let original = s.state.active_sequence.unwrap();
    let before = s.project.sequence(original).unwrap().clone();
    let base = s.project.item(original).unwrap().name.replace(" — Source", "");
    let track = s.active_sequence().unwrap().audio_tracks[0].id.0;
    let volume = before.audio_tracks[0].volume_db;
    let i = ok(&mut s, json!({"op":"inspect"}));
    let mut start =
        json!({"op":"start","run_id":"untouched","graph":two_gains(track, volume),"binding":i["binding"],"expected_project_revision":i["project_revision"]});
    if i["snapshot"].is_object() {
        start["expected_previous_run_revision"] = i["snapshot"]["revision"].clone();
    }
    ok(&mut s, start);
    for (review, apply) in [("review", "apply"), ("review2", "apply2")] {
        act(&mut s, "review", review, json!({"decisions":{"approved":true}}));
        act(&mut s, "apply", apply, json!({}));
    }
    assert_eq!(s.project.sequence(original).unwrap(), &before, "the bound sequence is never altered");
    let v1 = sequence(&s, &format!("{base} v1"));
    assert_eq!(s.project.sequence(v1).unwrap().audio_tracks[0].volume_db, -9.0);
    let _ = std::fs::remove_dir_all(&root);
}

/// A run that starts from a version of an edit makes that edit's next version, not a loose copy: next number, parent
/// = the version it started from, the workflow's name, the stage of its steps, and the started-from version's tab.
/// Its second step keeps working in it. A second run makes the version after that, from the one it started on.
#[test]
fn a_run_on_a_version_makes_the_next_tagged_version() {
    use assembly_engine::edit_versions::{version_of, versions};
    let root = std::env::temp_dir().join(format!("appa-versions-tagged-{}", std::process::id()));
    let mut s = session(&root);
    let v3 = s.state.active_sequence.unwrap();
    s.execute("metadata.set", json!({"item":v3.0,"fields":{"appa.edit":"Ep12","appa.version":"3","appa.versionName":"Tight cut","appa.stage":"Rough cut"}}))
        .unwrap();
    let before = s.project.sequence(v3).unwrap().clone();
    let count = s.project.sequences().count();

    run(&mut s, "first");
    let vs = versions(&s.project, "Ep12");
    assert_eq!(s.project.sequences().count(), count + 1, "two steps, one version");
    assert_eq!(s.project.sequence(v3).unwrap(), &before, "the version it started from is never altered");
    let v4 = vs.iter().find(|v| v.number == 4).expect("the next version");
    assert_eq!((v4.parent, v4.stage.as_str(), v4.name.as_str(), v4.label.as_str()), (Some(3), "Final touches", "Two gains", "v4"));
    assert_eq!(v4.note, "Apply native edit");
    assert_eq!(s.project.item(v4.seq).unwrap().name, "Ep12 v4");
    assert_eq!(s.project.sequence(v4.seq).unwrap().audio_tracks[0].volume_db, -9.0, "the second step worked in it");
    assert_eq!(s.state.active_sequence, Some(v4.seq));
    assert!(s.state.open_sequences.contains(&v4.seq) && !s.state.open_sequences.contains(&v3), "one tab per edit");
    assert!(s.project.sequences().all(|it| version_of(&s.project, it.id).is_some()), "no loose copies");

    run(&mut s, "second");
    let vs = versions(&s.project, "Ep12");
    assert_eq!(vs.iter().map(|v| (v.number, v.parent)).collect::<Vec<_>>(), vec![(3, None), (4, Some(3)), (5, Some(4))]);
    assert!(s.project.sequences().all(|it| version_of(&s.project, it.id).is_some()), "still no loose copies");
    let _ = std::fs::remove_dir_all(&root);
}

/// A run on a plain sequence (not a version, not an episode's untouched recording) makes it v1 of a new edit named
/// after it and puts its change in v2 (parent 1), in v1's tab, with no loose copy. One Undo takes back both the copy
/// and the v1 tag. A run on an episode's recording leaves the recording untagged and makes v1 (no parent).
#[test]
fn a_run_on_a_plain_sequence_makes_it_v1_and_its_change_v2() {
    use assembly_engine::edit_versions::{version_of, versions};
    let root = std::env::temp_dir().join(format!("appa-versions-plain-{}", std::process::id()));
    let mut s = session(&root);
    let source = s.state.active_sequence.unwrap();
    let raw = s.project.item(source).unwrap().name.clone();
    let copy = s.project.sequence(source).unwrap().clone();
    let plain = std::sync::Arc::make_mut(&mut s.project).add_item(
        "Interview",
        assembly_project::Label::Teal,
        assembly_project::ItemKind::Sequence(assembly_project::SharedSequence::new(copy)),
        None,
    );
    s.state.open_sequences = vec![plain];
    s.state.active_sequence = Some(plain);
    assert!(version_of(&s.project, plain).is_none(), "starts as a plain sequence");
    let before = s.project.sequence(plain).unwrap().clone();
    let count = s.project.sequences().count();

    run(&mut s, "plain");
    let vs = versions(&s.project, "Interview");
    assert_eq!(s.project.sequences().count(), count + 1, "one new version, no loose copy");
    assert_eq!(vs.iter().map(|v| (v.number, v.parent, v.seq == plain)).collect::<Vec<_>>(), vec![(1, None, true), (2, Some(1), false)]);
    assert_eq!(s.project.sequence(plain).unwrap(), &before, "v1 is never altered");
    assert_eq!(s.project.item(plain).unwrap().name, "Interview", "v1 keeps its name");
    let v2 = &vs[1];
    assert_eq!((v2.name.as_str(), s.project.item(v2.seq).unwrap().name.as_str()), ("Two gains", "Interview v2"));
    assert_eq!(s.project.sequence(v2.seq).unwrap().audio_tracks[0].volume_db, -9.0, "both steps worked in v2");
    assert_eq!(s.state.active_sequence, Some(v2.seq));
    assert!(s.state.open_sequences.contains(&v2.seq) && !s.state.open_sequences.contains(&plain), "one tab per edit");
    assert!(version_of(&s.project, source).is_none(), "the raw recording stays untagged");

    // each step is one Undo: the second step's, then the first step's copy together with the v1 tag
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.sequences().count(), count + 1, "the first Undo takes back only the second step");
    assert!(version_of(&s.project, plain).is_some());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.sequences().count(), count);
    assert!(version_of(&s.project, plain).is_none(), "undo takes the v1 tag back with the copy");
    assert_eq!(s.project.item(source).unwrap().name, raw);
    let _ = std::fs::remove_dir_all(&root);
}
