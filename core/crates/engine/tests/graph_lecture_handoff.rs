use assembly_engine::{Session, workflow::graph_lecture};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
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
fn fixture(edited: bool) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-lecture-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 8 * 8000], 1, 8000)).unwrap();
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"lecture-fixture","title":"Synthetic lecture","durationSeconds":8,"sources":[{"id":"voice","role":"audio","file":"voice.wav"}]},"edits":[{"id":"cut-middle","kind":"cut","start":2,"end":3,"label":"Remove synthetic second","source":"ai","status":"approved"}]})).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    if edited {
        s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    }
    s.execute("file.saveAs", json!({"path":root.join("lecture.assembly")})).unwrap();
    Fixture { root, s }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}
fn spec(s: &Session) -> Value {
    let settings = &s.active_sequence().unwrap().settings;
    json!({"id":"title","source_id":"lecture-title","start":1,"end":5,"title":"Synthetic source scene","scene":{"version":2,"width":settings.width,"height":settings.height,"fps":settings.frame_rate.as_f64(),"duration":4,"source":{"format":"synthetic-authored-lecture"},"layers":[{"key":"title","name":"Authored title","kind":"text","text":"Original title","font":"Arial","style":"Regular","size":36,"position":[320,180],"fill":[1,1,1,1]}]}})
}
#[test]
fn bounded_context_reports_authoritative_native_state_without_mutating() {
    let f = fixture(true);
    let before = f.s.project.clone();
    let revision = f.s.revision;
    let context = graph_lecture::handoff_context(&f.s);
    assert_eq!(context["projectPath"], json!(f.s.path));
    assert_eq!(context["revision"], revision);
    assert_eq!(context["sessionId"], f.s.assistant_session_id);
    assert_eq!(context["projectEpoch"], f.s.assistant_project_epoch);
    assert_eq!(context["width"], 1920);
    assert_eq!(context["height"], 1080);
    assert_eq!(context["fps"], 30);
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.revision, revision);
}
#[test]
fn unsupported_dimensions_or_retimed_clock_do_not_offer_handoff() {
    let mut f = fixture(false);
    f.s.edit("Unsupported handoff dimensions", |project, state| {
        project.sequence_mut(state.active_sequence.unwrap()).unwrap().settings.width = 1280;
        Ok(())
    })
    .unwrap();
    assert!(graph_lecture::handoff_context(&f.s).is_null());
    let bound = binding(&f.s);
    let error = f.s.execute("workflow.graph", json!({"op":"inspect_lecture_bundle","path":f.root.join("missing.json"),"expected_binding":bound})).unwrap();
    assert_eq!(error["error"]["code"], "unsupported_lecture_context");
    let mut f = fixture(false);
    f.s.edit("Retimed source clock", |project, state| {
        project.sequence_mut(state.active_sequence.unwrap()).unwrap().audio_tracks[0].items[0].speed = 2.0;
        Ok(())
    })
    .unwrap();
    assert!(graph_lecture::handoff_context(&f.s).is_null());
    assert!(graph_lecture::handoff_context(&Session::default()).is_null());
}
#[test]
fn bundle_inspection_binds_exact_bytes_and_rejects_stale_binding_first() {
    let mut f = fixture(false);
    let file = f.root.join("handoff-scenes.json");
    let payload = json!({"version":1,"clock":"source","scenes":[spec(&f.s)]});
    let bytes = serde_json::to_vec(&payload).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    let before = f.s.project.clone();
    let revision = f.s.revision;
    let bound = binding(&f.s);
    let result = f.s.execute("workflow.graph", json!({"op":"inspect_lecture_bundle","path":file,"expected_binding":bound})).unwrap();
    assert_eq!(result["nativeValidation"], false);
    assert_eq!(result["bundle"], payload);
    assert_eq!(result["sha256"], format!("{:x}", Sha256::digest(&bytes)));
    assert_eq!(result["binding"], bound);
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.revision, revision);
    let mut stale = bound;
    stale["project_revision"] = json!(revision + 1);
    let error = f.s.execute("workflow.graph", json!({"op":"inspect_lecture_bundle","path":f.root.join("missing.json"),"expected_binding":stale})).unwrap();
    assert_eq!(error["error"]["code"], "stale_binding");
    let inspect = f.s.execute("workflow.graph", json!({"op":"inspect"})).unwrap();
    assert_eq!(inspect["lecture_context"], graph_lecture::handoff_context(&f.s));
}
