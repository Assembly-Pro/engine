use assembly_engine::{
    Session,
    workflow::{graph_artifacts, graph_lecture, graph_lecture_experiment},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    session: Session,
    reviewed: Value,
    bundle: PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-lecture-experiment-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 8 * 8000], 1, 8000)).unwrap();
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").unwrap();
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&json!({"version":2,"episode":{"id":"lecture-fixture","title":"Synthetic lecture","durationSeconds":8,"sources":[{"id":"voice","role":"audio","file":"voice.wav"}]},"edits":[]})).unwrap()).unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("lecture.assembly")})).unwrap();
    let q = session.active_sequence().unwrap();
    let scenes: Vec<_> = [("first",1.0),("second",4.0)].into_iter().map(|(id,start)| json!({"id":id,"source_id":format!("source-{id}"),"start":start,"end":start+2.0,"title":id,"scene":{"version":2,"width":q.settings.width,"height":q.settings.height,"fps":q.settings.frame_rate.as_f64(),"duration":2,"source":{"format":"synthetic-authored-lecture"},"layers":[{"key":"title","name":"Title","kind":"text","text":id,"font":"Arial","style":"Regular","size":36,"position":[320,180],"fill":[1,1,1,1]}]}})).collect();
    let bundle = root.join("scenes.json");
    std::fs::write(&bundle, serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":scenes})).unwrap()).unwrap();
    let cancel = AtomicBool::new(false);
    let artifact = graph_artifacts::load(&session, &bundle, "scene-bundle", &BTreeMap::new(), &cancel).unwrap();
    let reviewed = graph_artifacts::review(&artifact, &json!({"approved":true,"artifact_sha256":artifact["sha256"]}), &cancel).unwrap();
    Fixture { root, session, reviewed, bundle }
}
fn binding(session: &Session) -> Value {
    json!({"project_path":session.path,"sequence":session.state.active_sequence.map(|id|id.0),"project_revision":session.revision})
}

#[test]
fn construction_setting_reaches_every_scene_and_candidate_rechecks_it() {
    let mut f = fixture();
    let b = binding(&f.session);
    let cancel = AtomicBool::new(false);
    let proposal = graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":1.5}), &cancel).unwrap();
    assert_eq!(proposal["construction_settings"], json!({"text_size_scale":1.5}));
    let overlays = proposal["commands"][0]["params"]["overlays"].as_array().unwrap();
    assert_eq!(overlays.len(), 2);
    assert!(overlays.iter().all(|overlay| overlay["scene"]["layers"][0]["size"] == 54.0));
    assert!(graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":2.1}), &cancel).is_err());
    assert!(graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":0}), &cancel).is_err());
    assert!(graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":-1}), &cancel).is_err());
    assert!(graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":null}), &cancel).is_err());
    assert!(graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":"NaN"}), &cancel).is_err());
    assert!(graph_lecture::plan_with_settings(&mut f.session, &b, &f.reviewed, &json!({"unknown":1}), &cancel).is_err());
    let mut tampered = proposal.clone();
    tampered["construction_settings"] = json!({"text_size_scale":1.75});
    assert!(graph_lecture::apply_candidate(&mut f.session, &tampered, &cancel).is_err());
}

#[test]
fn one_scene_attempt_saves_real_render_and_distinct_evidence_without_live_mutation() {
    let mut f = fixture();
    let b = binding(&f.session);
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    let output = f.root.join("attempt-1");
    let manifest =
        graph_lecture_experiment::prepare(&mut f.session, &b, &f.reviewed, &json!({"text_size_scale":1.5}), "second", None, &output, &AtomicBool::new(false))
            .unwrap();
    assert_eq!(manifest["contract"], "lecture-scene-experiment/1");
    assert_eq!(manifest["scene_id"], "second");
    assert_eq!(manifest["applied"], false);
    assert_eq!(manifest["source_windows"].as_array().unwrap().len(), 1);
    let original = std::fs::read(manifest["source_scene"]["path"].as_str().unwrap()).unwrap();
    let transformed = std::fs::read(manifest["transformed_scene"]["path"].as_str().unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&original).unwrap()["scene"]["layers"][0]["size"], 36);
    assert_eq!(serde_json::from_slice::<Value>(&transformed).unwrap()["scene"]["layers"][0]["size"], 54.0);
    assert_ne!(manifest["source_scene"]["sha256"], manifest["transformed_scene"]["sha256"]);
    let png = std::fs::read(manifest["preview"]["path"].as_str().unwrap()).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(manifest["preview"]["sha256"], format!("{:x}", Sha256::digest(&png)));
    assert_eq!(f.session.project, before);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
}

#[test]
fn changing_construction_setting_changes_actual_native_preview_pixels() {
    let mut f = fixture();
    let b = binding(&f.session);
    let a = graph_lecture_experiment::prepare(
        &mut f.session,
        &b,
        &f.reviewed,
        &json!({"text_size_scale":1.0}),
        "first",
        None,
        &f.root.join("attempt-a"),
        &AtomicBool::new(false),
    )
    .unwrap();
    let b_result = graph_lecture_experiment::prepare(
        &mut f.session,
        &b,
        &f.reviewed,
        &json!({"text_size_scale":1.5}),
        "first",
        None,
        &f.root.join("attempt-b"),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_ne!(a["preview"]["sha256"], b_result["preview"]["sha256"]);
    assert_eq!(a["input"]["artifact_sha256"], b_result["input"]["artifact_sha256"]);
}

#[test]
fn experiment_rejects_stale_original_bundle_and_unknown_scene() {
    let mut f = fixture();
    let b = binding(&f.session);
    let mut forged = f.reviewed.clone();
    forged["payload"]["scenes"][0]["scene"]["layers"][0]["text"] = json!("Forged payload");
    assert!(
        graph_lecture_experiment::prepare(&mut f.session, &b, &forged, &json!({}), "first", None, &f.root.join("forged"), &AtomicBool::new(false)).is_err()
    );
    assert!(
        graph_lecture_experiment::prepare(&mut f.session, &b, &f.reviewed, &json!({}), "missing", None, &f.root.join("absent"), &AtomicBool::new(false))
            .is_err()
    );
    assert!(
        graph_lecture_experiment::prepare(&mut f.session, &b, &f.reviewed, &json!({}), "../first", None, &f.root.join("invalid"), &AtomicBool::new(false))
            .is_err()
    );
    std::fs::write(&f.bundle, b"{}").unwrap();
    assert!(
        graph_lecture_experiment::prepare(&mut f.session, &b, &f.reviewed, &json!({}), "first", None, &f.root.join("stale"), &AtomicBool::new(false)).is_err()
    );
    assert!(!f.root.join("stale").exists());
}
