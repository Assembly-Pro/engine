use assembly_engine::{
    Session,
    workflow::graph_export::{self, ExportContext},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    session: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-export-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("voice.wav"),
        assembly_media::wav::write_wav16(&(0..3 * 8000).map(|n| (n as f32 * 0.17).sin() * 0.1).collect::<Vec<_>>(), 1, 8000),
    )
    .unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"export-source","title":"Export source","durationSeconds":3,"sources":[{"id":"voice","role":"audio","file":"voice.wav"}]},"edits":[]})).unwrap()).unwrap();
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("source.assembly")})).unwrap();
    Fixture { root, session }
}
fn binding(session: &Session) -> Value {
    json!({"project_path":session.path,"sequence":session.state.active_sequence.unwrap().0,"project_revision":session.revision})
}
fn context(f: &Fixture, name: &str) -> ExportContext {
    ExportContext { output_dir: PathBuf::from(format!("{}.fcgraph-jobs", f.session.path.as_ref().unwrap())).join(name), input_id: name.into() }
}
fn oracle(path: &str) {
    if let Some(ffprobe) = assembly_testkit::ffprobe_or_skip("native graph export") {
        let output = std::process::Command::new(ffprobe).args(["-v", "error", "-show_format", "-show_streams", "-of", "json", path]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!value["streams"].as_array().unwrap().is_empty());
    }
    if let Ok(output) = std::process::Command::new("ffmpeg").args(["-v", "error", "-xerror", "-i", path, "-f", "null", "-"]).output() {
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}
#[test]
fn actual_two_second_pcm_export_is_owned_verified_and_preserves_original_native_data() {
    let mut f = fixture();
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let undo = f.session.history.undo.len();
    let bytes = std::fs::read(f.root.join("source.assembly")).unwrap();
    let proposal = graph_export::plan(&f.session, &binding(&f.session), &json!({"format":"wav","range":"custom","start_seconds":0,"end_seconds":2})).unwrap();
    assert_eq!(proposal["expected"]["seconds"], 2.0);
    assert_eq!(proposal["expected"]["video"], false);
    let ctx = context(&f, "pcm-attempt");
    let result = graph_export::run(&mut f.session, &proposal, &ctx, Arc::new(AtomicBool::new(false)), &|_, _| {}).unwrap();
    assert_eq!(result["verified"], true);
    assert_eq!(result["sha256"].as_str().unwrap().len(), 64);
    assert!(result["byte_length"].as_u64().unwrap() > 1000);
    assert!(result["native_report"]["seconds"].as_f64().is_some_and(|elapsed| elapsed >= 0.0)); // Encoder wall time, not media duration.
    let info = &result["media_info"];
    assert!(info["video"].is_null());
    assert!(info["audio"]["codec"].as_str().unwrap().contains("PCM"));
    let source = f.session.media.open_file(result["path"].as_str().unwrap(), f.session.services.as_ref()).unwrap();
    assert!((source.info().duration.seconds() - 2.0).abs() < 0.0001);
    let audio = source.audio(0, 800, 8000).unwrap();
    assert!(audio.channels.iter().flatten().any(|sample| sample.abs() > 0.001));
    oracle(result["path"].as_str().unwrap());
    assert_eq!(f.session.project, before);
    assert_eq!(f.session.revision, revision);
    assert_eq!(f.session.history.undo.len(), undo);
    assert_eq!(std::fs::read(f.root.join("source.assembly")).unwrap(), bytes);
    assert!(
        graph_export::run(&mut f.session, &proposal, &ctx, Arc::new(AtomicBool::new(false)), &|_, _| {}).is_err(),
        "Never reuse or overwrite a completed output attempt"
    );
}
#[test]
fn real_small_native_video_export_has_expected_frames_and_streams() {
    let mut f = fixture();
    let proposal = graph_export::plan(
        &f.session,
        &binding(&f.session),
        &json!({"format":"mjpeg","range":"custom","start_seconds":0,"end_seconds":0.2,"width":64,"height":64,"fps":30,"audio":true}),
    )
    .unwrap();
    let ctx = context(&f, "video-attempt");
    let result = graph_export::run(&mut f.session, &proposal, &ctx, Arc::new(AtomicBool::new(false)), &|_, _| {}).unwrap();
    assert_eq!(result["native_report"]["frames"], 6);
    assert_eq!(result["media_info"]["video"]["width"], 64);
    assert_eq!(result["media_info"]["video"]["height"], 64);
    assert!(result["media_info"]["audio"].is_object());
    oracle(result["path"].as_str().unwrap());
}
#[test]
fn invalid_bounds_paths_formats_and_stale_source_bytes_fail_before_export() {
    let mut f = fixture();
    let binding = binding(&f.session);
    for invalid in [
        json!({"format":"wav","range":"custom","start_seconds":2,"end_seconds":1}),
        json!({"format":"wav","range":"entire","path":"/tmp/overwrite.wav"}),
        json!({"format":"png","range":"entire"}),
        json!({"preset":"missing","range":"entire"}),
        json!({"format":"wav","range":"custom","start_seconds":0,"end_seconds":4}),
        json!({"format":"wav","preset":"any","range":"entire"}),
    ] {
        assert!(graph_export::plan(&f.session, &binding, &invalid).is_err());
    }
    let proposal = graph_export::plan(&f.session, &binding, &json!({"format":"wav","range":"entire"})).unwrap();
    std::fs::write(f.root.join("voice.wav"), b"changed source").unwrap();
    let ctx = context(&f, "changed");
    assert!(graph_export::run(&mut f.session, &proposal, &ctx, Arc::new(AtomicBool::new(false)), &|_, _| {}).unwrap_err().contains("changed"));
    assert!(!ctx.output_dir.exists());
}
#[test]
fn external_destination_and_stale_native_binding_are_rejected() {
    let mut f = fixture();
    let proposal = graph_export::plan(&f.session, &binding(&f.session), &json!({"format":"wav","range":"entire"})).unwrap();
    let outside = ExportContext { output_dir: f.root.join("outside-owned-root"), input_id: "outside".into() };
    assert!(graph_export::run(&mut f.session, &proposal, &outside, Arc::new(AtomicBool::new(false)), &|_, _| {}).is_err());
    assert!(!outside.output_dir.exists());
    f.session.execute("file.newBin", json!({"name":"Manual edit"})).unwrap();
    let ctx = context(&f, "stale");
    assert!(graph_export::run(&mut f.session, &proposal, &ctx, Arc::new(AtomicBool::new(false)), &|_, _| {}).is_err());
    assert!(!ctx.output_dir.exists());
}
#[test]
fn cancellation_does_not_return_before_the_native_encoder_job_is_terminal() {
    let mut f = fixture();
    let proposal = graph_export::plan(
        &f.session,
        &binding(&f.session),
        &json!({"format":"mjpeg","range":"custom","start_seconds":0,"end_seconds":2,"width":320,"height":180}),
    )
    .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let cancel = flag.clone();
    let ctx = context(&f, "cancelled");
    let result = graph_export::run(&mut f.session, &proposal, &ctx, flag, &|_, _| {
        cancel.store(true, Ordering::Release);
    });
    assert!(result.unwrap_err().contains("cancelled"));
    assert!(f.session.jobs.last().unwrap().result.lock().unwrap().is_some(), "Host slot must remain occupied until the actual native worker has finished");
}

#[test]
fn freshly_authorized_exact_restored_project_rebases_revision_but_changed_content_does_not() {
    let mut f = fixture();
    let proposal = graph_export::plan(&f.session, &binding(&f.session), &json!({"format":"wav","range":"custom","start_seconds":0,"end_seconds":0.1})).unwrap();
    let before = f.session.project.clone();
    f.session.execute("file.newBin", json!({"name":"Temporary native change"})).unwrap();
    f.session.execute("edit.undo", json!({})).unwrap();
    assert_eq!(f.session.project, before);
    assert_ne!(proposal["binding"]["project_revision"], json!(f.session.revision));
    let context = context(&f, "restored-export");
    let result = graph_export::run(&mut f.session, &proposal, &context, Arc::new(AtomicBool::new(false)), &|_, _| {}).unwrap();
    assert_eq!(result["verified"], true);
    assert_eq!(result["binding"]["project_revision"], json!(f.session.revision));
}
