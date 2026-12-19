use assembly_engine::{Session, workflow::graph_content};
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
    let root = std::env::temp_dir().join(format!("appa-graph-content-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("speech.wav"), assembly_media::wav::write_wav16(&vec![0.1; 8000], 1, 8000)).unwrap();
    Fixture { root, session: Session::default() }
}
#[test]
fn actual_pcm_media_is_inspected_hashed_and_rechecked_without_native_edits() {
    let f = fixture();
    let before = f.session.project.clone();
    let revision = f.session.revision;
    let cancel = AtomicBool::new(false);
    let artifact = graph_content::read_media(&f.session, &f.root.join("speech.wav"), &cancel).unwrap();
    assert_eq!(artifact.media_info["audio"]["sample_rate"], 8000);
    assert_eq!(artifact.sha256.len(), 64);
    assert!(artifact.bytes > 16000);
    graph_content::verify_media(&artifact, &cancel).unwrap();
    std::fs::write(&artifact.path, b"changed source").unwrap();
    assert!(graph_content::verify_media(&artifact, &cancel).unwrap_err().contains("changed"));
    assert_eq!(f.session.project, before);
    assert_eq!(f.session.revision, revision);
}
#[test]
fn cancellation_and_invalid_paths_fail_before_creating_job_outputs() {
    let f = fixture();
    let cancel = Arc::new(AtomicBool::new(true));
    assert!(graph_content::read_media(&f.session, &f.root.join("speech.wav"), &cancel).unwrap_err().contains("cancelled"));
    assert!(graph_content::read_media(&f.session, &PathBuf::from("relative.wav"), &AtomicBool::new(false)).is_err());
    assert!(graph_content::hash_file(&f.root.join("missing"), &AtomicBool::new(false)).is_err());
    assert_eq!(std::fs::read_dir(&f.root).unwrap().count(), 1);
}
