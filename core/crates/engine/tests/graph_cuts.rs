use assembly_engine::{Session, workflow::graph_cuts};
use assembly_project::{ItemId, PodcastCutStatus};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
    source: ItemId,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-cuts-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 8 * 8000], 1, 8000)).unwrap();
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"cut-history-fixture","title":"Synthetic cut passes","durationSeconds":8,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[{"id":"one","kind":"cut","start":1,"end":2,"label":"First edit","source":"ai","status":"pending"},{"id":"two","kind":"cut","start":4,"end":5,"aiRefined":{"start":4.1,"end":4.9},"label":"Second edit","source":"ai","status":"pending"},{"id":"pace","kind":"cut","start":6,"end":6.5,"label":"Pause trim","source":"code","status":"pending"}]})).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    let source = s.state.active_sequence.unwrap();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, s, source }
}
fn bound(f: &Fixture) -> Value {
    json!({"project_path":f.s.path,"sequence":f.source.0,"project_revision":f.s.revision})
}
fn select_original(f: &mut Fixture) {
    f.s.state.active_sequence = Some(f.source);
}
fn apply_ids(f: &mut Fixture, ids: &[&str]) -> ItemId {
    select_original(f);
    for id in ["one", "two", "pace"] {
        f.s.execute("podcast.episode.reviewCut", json!({"id":id,"status":if ids.contains(&id){"approved"}else{"skipped"}})).unwrap();
    }
    f.s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    f.s.state.active_sequence.unwrap()
}
fn source_inputs(f: &Fixture) -> (Value, Value) {
    let record = &f.s.project.podcast_episodes[&f.source];
    let analysis: Value = serde_json::from_str(&record.documents["edits.json"]).unwrap();
    let transcript: Value = serde_json::from_str(&record.documents["transcript.json"]).unwrap();
    let a = format!("{:x}", Sha256::digest(record.documents["edits.json"].as_bytes()));
    let t = format!("{:x}", Sha256::digest(record.documents["transcript.json"].as_bytes()));
    let input = format!("{:x}", Sha256::digest(serde_json::to_vec(&(a.clone(), t.clone())).unwrap()));
    let context = json!({"binding":bound(f),"documents":{"edits.json":analysis,"transcript.json":transcript},"analysis_sha256":a,"transcript_sha256":t,"input_sha256":input});
    let suggestions = json!({"binding":bound(f),"input_sha256":input,"candidates":[{"id":"one","start":1,"end":2},{"id":"two","start":4.1,"end":4.9},{"id":"pace","start":6,"end":6.5}]});
    (context, suggestions)
}
fn merged(f: &Fixture, prior: ItemId) -> Value {
    let history = graph_cuts::previous(&f.s, &bound(f), prior.0).unwrap();
    let (context, suggestions) = source_inputs(f);
    graph_cuts::merge_candidates(&context, &suggestions, &history).unwrap()
}
#[test]
fn actual_native_two_pass_history_carries_only_verified_removals_and_preserves_manual_finishing() {
    let mut f = fixture();
    let first = apply_ids(&mut f, &["one"]);
    f.s.execute("timeline.setTrack", json!({"track":"A1","volumeDb":-9})).unwrap();
    let first_native = f.s.project.sequence(first).unwrap().clone();
    select_original(&mut f);
    let source_before = f.s.project.sequence(f.source).unwrap().clone();
    let native_before = f.s.project.clone();
    let suggestions = merged(&f, first);
    assert_eq!(suggestions["previous_cut_ids"], json!(["one"]));
    assert_eq!(suggestions["candidates"].as_array().unwrap().len(), 2);
    assert!(suggestions.get("decisions").is_none(), "History never pre-approves new suggestions");
    let continuation = graph_cuts::cumulative_decisions(
        &f.s,
        &suggestions,
        &json!({"decisions":{"two":"approved","pace":"later"},"confirmed_cumulative_cut_ids":["one","two"]}),
    )
    .unwrap();
    assert_eq!(continuation["decisions"], json!({"one":"approved","two":"approved","pace":"skipped"}));
    assert!(continuation["reuse_result"].is_null());
    assert_eq!(f.s.project, native_before);
    let map: BTreeMap<String, String> = serde_json::from_value(continuation["decisions"].clone()).unwrap();
    for (id, status) in map {
        f.s.execute("podcast.episode.reviewCut", json!({"id":id,"status":status})).unwrap();
    }
    f.s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    let second = f.s.state.active_sequence.unwrap();
    assert_ne!(first, second);
    assert_eq!(f.s.project.sequence(first).unwrap(), &first_native);
    assert_eq!(f.s.project.sequence(f.source).unwrap(), &source_before);
    assert_eq!(f.s.project.sequence(second).unwrap().audio_tracks[0].volume_db, 0.0, "Earlier manual gain is preserved on its version, not silently merged");
    select_original(&mut f);
    let next = graph_cuts::previous(&f.s, &bound(&f), second.0).unwrap();
    assert_eq!(next["previous_cut_ids"], json!(["one", "two"]));
}
#[test]
fn no_new_approval_reuses_prior_result_with_no_native_write_and_requires_exact_confirmation() {
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["one"]);
    select_original(&mut f);
    let suggestions = merged(&f, prior);
    let before = f.s.project.clone();
    let undo = f.s.history.undo.len();
    let result =
        graph_cuts::cumulative_decisions(&f.s, &suggestions, &json!({"decisions":{"two":"skipped","pace":"later"},"confirmed_cumulative_cut_ids":["one"]}))
            .unwrap();
    assert_eq!(result["reuse_result"]["sequence"], prior.0);
    assert_eq!(result["reuse_result"]["no_change"], true);
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.history.undo.len(), undo);
    for confirmation in [json!([]), json!(["one", "one"]), json!(["one", "two"])] {
        assert!(
            graph_cuts::cumulative_decisions(
                &f.s,
                &suggestions,
                &json!({"decisions":{"two":"skipped","pace":"later"},"confirmed_cumulative_cut_ids":confirmation})
            )
            .is_err()
        );
    }
    assert!(
        graph_cuts::cumulative_decisions(&f.s, &suggestions, &json!({"decisions":{"two":"approved"},"confirmed_cumulative_cut_ids":["one","two"]})).is_err()
    );
}
#[test]
fn unknown_prior_ids_changed_analysis_and_wrong_episode_or_source_are_rejected() {
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["one"]);
    select_original(&mut f);
    f.s.edit("Corrupt prior cut ID", |p, _| {
        p.podcast_episodes.get_mut(&prior).unwrap().cut_review.insert("unknown".into(), PodcastCutStatus::Approved);
        Ok(())
    })
    .unwrap();
    assert!(graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap_err().contains("unknown"));
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["one"]);
    select_original(&mut f);
    let source = f.source;
    f.s.edit("Change original analysis", |p, _| {
        let record = p.podcast_episodes.get_mut(&source).unwrap();
        let mut sheet: Value = serde_json::from_str(&record.documents["edits.json"]).unwrap();
        sheet["edits"][0]["end"] = json!(2.1);
        record.documents.insert("edits.json".into(), serde_json::to_string(&sheet).unwrap().into());
        Ok(())
    })
    .unwrap();
    assert!(graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap_err().contains("edits.json"));
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["one"]);
    select_original(&mut f);
    f.s.edit("Wrong prior package", |p, _| {
        p.podcast_episodes.get_mut(&prior).unwrap().package_path.push_str("/other");
        Ok(())
    })
    .unwrap();
    assert!(graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap_err().contains("package"));
    assert!(graph_cuts::previous(&f.s, &bound(&f), f.source.0).is_err());
    assert!(graph_cuts::previous(&f.s, &bound(&f), u64::MAX).is_err());
}
#[test]
fn exact_native_pacing_and_refined_range_union_are_verified_not_guessed_from_ids() {
    let mut f = fixture();
    select_original(&mut f);
    f.s.execute("podcast.episode.reviewCut", json!({"id":"one","status":"approved"})).unwrap();
    f.s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    let prior = f.s.state.active_sequence.unwrap();
    select_original(&mut f);
    let history = graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap();
    assert_eq!(
        history["previous_cut_ids"],
        json!(["one", "pace"]),
        "Native automatic pacing already present in the prior result is carried, never newly inferred"
    );
    f.s.edit("Corrupt native removal ticks", |p, _| {
        p.podcast_episodes.get_mut(&prior).unwrap().applied_cuts[0].duration.0 += 1;
        Ok(())
    })
    .unwrap();
    assert!(graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap_err().contains("union"));
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["two"]);
    select_original(&mut f);
    let history = graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap();
    assert_eq!(history["previous_removals"][0]["start"], 4.1);
    assert_eq!(history["previous_removals"][0]["end"], 4.9);
}
#[test]
fn finishing_summaries_do_not_authorize_cuts_and_history_or_candidate_tampering_fails() {
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["one"]);
    select_original(&mut f);
    f.s.edit("Record manual finishing", |p, _| {
        p.podcast_episodes.get_mut(&prior).unwrap().applied_decisions = vec!["12 camera shots".into(), "Podcast captions".into()];
        Ok(())
    })
    .unwrap();
    let history = graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap();
    assert_eq!(history["previous_cut_ids"], json!(["one"]));
    assert_eq!(history["finishing_decisions"].as_array().unwrap().len(), 2);
    let (context, suggestions) = source_inputs(&f);
    let mut corrupted = history.clone();
    corrupted["previous_cut_ids"] = json!(["one", "two"]);
    assert!(graph_cuts::merge_candidates(&context, &suggestions, &corrupted).is_err());
    let mut suggestions = graph_cuts::merge_candidates(&context, &suggestions, &history).unwrap();
    suggestions["candidates"][0]["end"] = json!(5.0);
    assert!(
        graph_cuts::cumulative_decisions(
            &f.s,
            &suggestions,
            &json!({"decisions":{"two":"approved","pace":"later"},"confirmed_cumulative_cut_ids":["one","two"]})
        )
        .unwrap_err()
        .contains("range")
    );
}

#[test]
fn same_path_recording_replacement_does_not_pass_native_media_identity_checks() {
    let mut f = fixture();
    let prior = apply_ids(&mut f, &["one"]);
    select_original(&mut f);
    std::fs::write(f.root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.8; 8 * 8000], 1, 8000)).unwrap();
    assert!(graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap_err().contains("replaced"));
}

#[test]
fn video_native_frame_rounding_is_carried_as_exact_ticks_while_refined_source_ranges_stay_visible() {
    let mut f = fixture();
    let source = f.source;
    f.s.edit("Use synthetic fractional refined cut", |p, _| {
        let record = p.podcast_episodes.get_mut(&source).unwrap();
        let mut sheet: Value = serde_json::from_str(&record.documents["edits.json"]).unwrap();
        sheet["edits"][1]["aiRefined"] = json!({"start":4.11,"end":4.89});
        record.documents.insert("edits.json".into(), serde_json::to_string(&sheet).unwrap().into());
        Ok(())
    })
    .unwrap();
    let settings = f.s.active_sequence().unwrap().settings.clone();
    f.s.execute("podcast.graphic.importScene",json!({"scene":{"version":2,"width":settings.width,"height":settings.height,"fps":settings.frame_rate.as_f64(),"duration":8,"source":{"kind":"synthetic-cut-clock-fixture"},"layers":[{"key":"plate","name":"Synthetic picture clock","kind":"rect","rect":[100,100],"position":[100,100],"fill":[0,0,0,1]}]},"time":0})).unwrap();
    let prior = apply_ids(&mut f, &["two"]);
    select_original(&mut f);
    let history = graph_cuts::previous(&f.s, &bound(&f), prior.0).unwrap();
    let actual = f.s.project.podcast_episodes[&prior].applied_cuts[0];
    assert_eq!(history["previous_removals"][0]["start"], 4.11);
    assert_eq!(history["previous_removals"][0]["range"]["start"], actual.start.0);
    assert_eq!(actual.start, settings.frame_rate.snap_nearest(assembly_time::Tick::from_seconds_f64(4.11)));
    assert_eq!(history["applied_cuts"], serde_json::to_value(&f.s.project.podcast_episodes[&prior].applied_cuts).unwrap());
}
