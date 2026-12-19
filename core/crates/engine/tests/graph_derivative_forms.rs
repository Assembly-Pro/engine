use assembly_engine::{
    Session,
    workflow::{graph_derivative_forms as forms, graph_derivatives},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-derivative-forms-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 4 * 8000], 1, 8000)).unwrap();
    std::fs::write(
        root.join("transcript.json"),
        serde_json::to_vec(&json!({"words":[{"word":"Synthetic","start":0,"end":1},{"word":"lecture","start":1,"end":3}]})).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"human-lecture","title":"Synthetic lecture","durationSeconds":4,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]})).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("lecture.assembly")})).unwrap();
    Fixture { root, s }
}
fn binding(f: &Fixture) -> Value {
    json!({"project_path":f.s.path,"sequence":f.s.state.active_sequence.map(|id|id.0),"project_revision":f.s.revision})
}
fn out(f: &Fixture, name: &str) -> PathBuf {
    PathBuf::from(format!("{}.fcgraph-jobs", f.s.path.as_deref().unwrap())).join(name)
}
fn decision() -> Value {
    json!({"approved":true,"values":{"selection_method":"Human reviewed transcript and source frames","clips":[{"id":"opening","title":"Opening","start":0,"end":1,"rationale":"Sets up the idea"},{"id":"answer","title":"Answer","start":1,"end":3,"rationale":"Complete spoken answer"}],"thumbnails":[{"id":"cover","title":"Lecture cover","sourceSeconds":2,"rationale":"Clear source moment"}]}})
}
#[test]
fn human_two_clips_and_one_thumbnail_are_host_bound_without_source_edits() {
    let f = fixture();
    let before = f.s.project.clone();
    let undo = f.s.history.undo.len();
    let bound = binding(&f);
    let form = forms::form(&f.s, &bound).unwrap();
    assert_eq!(form["initial"]["clips"], json!([]));
    assert!(form["context"]["frame_step_seconds"].as_f64().unwrap() > 0.0);
    let envelope = forms::decide(&f.s, &bound, &decision(), &out(&f, "valid"), &AtomicBool::new(false)).unwrap();
    assert_eq!(envelope["contract"], "lecture-selections/1");
    assert_eq!(envelope["payload"]["clips"].as_array().unwrap().len(), 2);
    assert_eq!(envelope["payload"]["thumbnails"].as_array().unwrap().len(), 1);
    assert_eq!(
        envelope,
        graph_derivatives::load_selections(
            std::path::Path::new(envelope["path"].as_str().unwrap()),
            std::path::Path::new(envelope["transcript_path"].as_str().unwrap()),
            &AtomicBool::new(false)
        )
        .unwrap()
    );
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.history.undo.len(), undo);
}
#[test]
fn wrong_native_binding_off_grid_and_out_of_source_ranges_are_rejected() {
    let f = fixture();
    let mut wrong = binding(&f);
    wrong["project_revision"] = json!(f.s.revision + 1);
    assert!(forms::form(&f.s, &wrong).is_err());
    assert!(forms::decide(&f.s, &wrong, &decision(), &out(&f, "wrong"), &AtomicBool::new(false)).is_err());
    let mut cases = vec![];
    let mut d = decision();
    d["values"]["clips"][0]["start"] = json!(0.001);
    cases.push(d);
    let mut d = decision();
    d["values"]["clips"][1]["end"] = json!(5);
    cases.push(d);
    let mut d = decision();
    d["values"]["thumbnails"][0]["sourceSeconds"] = json!(4);
    cases.push(d);
    let mut d = decision();
    d["approved"] = json!(false);
    cases.push(d);
    let mut d = decision();
    d["values"]["clips"][1]["id"] = json!("opening");
    cases.push(d);
    for (i, d) in cases.into_iter().enumerate() {
        let path = out(&f, &format!("invalid-{i}"));
        assert!(forms::decide(&f.s, &binding(&f), &d, &path, &AtomicBool::new(false)).is_err());
        assert!(!path.exists());
    }
}
#[test]
fn owned_artifacts_are_never_overwritten_and_cancelled_work_writes_nothing() {
    let f = fixture();
    let path = out(&f, "kept");
    forms::decide(&f.s, &binding(&f), &decision(), &path, &AtomicBool::new(false)).unwrap();
    let bytes = std::fs::read(path.join("selections.json")).unwrap();
    assert!(forms::decide(&f.s, &binding(&f), &decision(), &path, &AtomicBool::new(false)).is_err());
    assert_eq!(std::fs::read(path.join("selections.json")).unwrap(), bytes);
    let cancelled = out(&f, "cancelled");
    assert!(forms::decide(&f.s, &binding(&f), &decision(), &cancelled, &AtomicBool::new(true)).is_err());
    assert!(!cancelled.exists());
    assert!(forms::decide(&f.s, &binding(&f), &decision(), &f.root.join("outside"), &AtomicBool::new(false)).is_err());
}
