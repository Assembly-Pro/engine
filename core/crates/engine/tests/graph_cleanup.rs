//! cleanup.suggest end to end: footage-analysis tags -> cleanup cuts -> review.cuts -> cuts.apply (one Undo).
use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime;
use assembly_time::Tick;
use serde_json::{Value, json};

fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn inspect(s: &mut Session) -> Value {
    let v = request(s, json!({"op":"inspect"}));
    assert_eq!(v["ok"], true, "{v}");
    v
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = inspect(s);
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn node(id: &str, kind: &str, settings: Value) -> Value {
    json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]})
}
fn edge(from: &str, output: &str, to: &str, input: &str) -> Value {
    json!({"from":{"node":from,"port":output},"to":{"node":to,"port":input}})
}
fn tag(kind: &str, start: f64, end: f64, confidence: f64, label: &str) -> String {
    json!({"clip":"voice","start":start,"end":end,"kind":kind,"label":label,"confidence":confidence,"source":"test"}).to_string() + "\n"
}

#[test]
fn cleanup_tags_become_reviewed_cuts_applied_as_one_undo() {
    let root = std::env::temp_dir().join(format!("appa-cleanup-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"cleanup","title":"Cleanup","durationSeconds":10,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},
        "edits":[{"id":"editorial","kind":"cut","start":8,"end":9,"label":"Old idea","source":"ai","status":"approved"}]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let w = |word: &str, start: f64, end: f64| json!({"word":word,"start":start,"end":end,"speaker":0});
    let words = json!({"words":[w("So",0.0,0.4),w("um",0.5,0.8),w("the",1.0,1.2),w("the",1.3,1.5),w("robot",1.6,2.0),w("moves",5.0,5.5),w("ha",6.0,7.0),w("done",9.0,9.5)]});
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&words).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 10 * 8000], 1, 8000)).unwrap();

    // Synthetic footage analysis for the recording "voice": the files footage.log needs, plus three plug-ins' tags.
    let analysis = root.join("analysis");
    for (dir, body) in [
        ("pauses", tag("pause", 2.0, 5.0, 0.9, "3.0 s")),
        ("fillers", tag("filler", 0.5, 0.8, 0.9, "um") + &tag("repeat", 1.0, 1.5, 0.9, "the")),
        ("laughter", tag("laughter", 5.6, 7.2, 0.9, "laughter 0.9") + &tag("pause", 5.5, 9.0, 0.9, "3.5 s")),
    ] {
        std::fs::create_dir_all(analysis.join("tags").join(dir)).unwrap();
        std::fs::write(analysis.join("tags").join(dir).join("voice.jsonl"), body).unwrap();
    }
    for name in ["footage-log.md", "footage-log-full.md", "sync-map.csv"] {
        std::fs::write(analysis.join(name), "x").unwrap();
    }

    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    let source = s.state.active_sequence.unwrap();
    let original = s.project.sequence(source).unwrap().clone();
    let undo = s.history.undo.len();

    let graph = json!({"format":"appa.workflow","version":1,"id":"cleanup-test","name":"Cleanup","nodes":[
            node("source","episode.context",json!({})),
            node("log","footage.log",json!({"folder":"/Footage","analysis_dir":analysis})),
            node("cleanup","cleanup.suggest",json!({"keep_pause_seconds":0.5})),
            node("review","review.cuts",json!({})),
            node("apply","cuts.apply",json!({}))],
        "edges":[edge("source","context","cleanup","context"),edge("log","footage_log","cleanup","footage_log"),edge("cleanup","suggestions","review","suggestions"),edge("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"edited","node":"apply","port":"result"}]});
    let bound = inspect(&mut s);
    let started = request(
        &mut s,
        json!({"op":"start","run_id":"cleanup-run","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}),
    );
    assert_eq!(started["ok"], true, "{started}");
    let candidates = started["snapshot"]["waiting"][0]["preview"]["candidates"].clone();
    let ids: Vec<_> = candidates.as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect();
    // The pause over the laugh is kept; the rest land on word edges.
    assert_eq!(ids, ["cleanup-filler-500-800", "cleanup-repeat-1000-1300", "cleanup-pause-2250-4750"], "{candidates}");

    let review = action(
        &mut s,
        "review",
        json!({"node_id":"review","decisions":{"cleanup-filler-500-800":"approved","cleanup-repeat-1000-1300":"approved","cleanup-pause-2250-4750":"skipped"}}),
    );
    assert_eq!(review["ok"], true, "{review}");
    let i = inspect(&mut s);
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply").unwrap()["review_token"].clone();
    let applied = action(&mut s, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["ok"], true, "{applied}");

    // 0.3 s filler + 0.3 s first "the" removed; the skipped pause and the unapproved old cut stay.
    let edited = s.active_sequence().unwrap().duration();
    assert!((edited - Tick::from_seconds_f64(9.4)).0.abs() <= Tick::from_seconds_f64(0.05).0, "{}", edited.seconds());
    assert_eq!(s.project.sequence(source).unwrap(), &original);
    // Cleanup cuts are small and many: no timeline markers for them (the review lists them).
    assert!(s.active_sequence().unwrap().markers.iter().all(|m| m.comment != "Step: apply"), "no cleanup markers");
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo for the whole apply");
    s.undo().unwrap();
    assert!(!s.project.podcast_episodes[&source].documents["edits.json"].contains("cleanup-"), "Undo also removes the added cuts");
    let _ = std::fs::remove_dir_all(&root);
}
