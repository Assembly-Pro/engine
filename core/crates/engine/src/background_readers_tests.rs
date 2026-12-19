//! Background jobs read media of their own (docs/perf-lanes/decoders.md): an in-app export,
//! render previews, Scene Edit Detection and mask tracking running in the background never ask
//! the shared source (the one monitors and playback read, and whose decoder they would seek) for
//! a frame. The shared source here is a probe that counts the frames asked of it; the file
//! behind it is real, so a private pool opens it again.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use assembly_media::{DemoScene, MediaSource, SharedSource};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

struct Probe(SharedSource, Arc<AtomicUsize>);

impl MediaSource for Probe {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.0.info()
    }
    fn video_frame(&self, req: assembly_media::FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.video_frame(req)
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.audio(start, frames, sample_rate)
    }
}

/// A session with one H.264 clip on V1/A1 whose shared source is a [`Probe`]; its count.
fn probed(name: &str) -> (Session, std::path::PathBuf, Arc<AtomicUsize>) {
    let dir = tmp_dir(name);
    let path = dir.join("clip.mp4");
    make_movie(&path, DemoScene::Aurora, 160, 90, 12);
    let (s, items, _) = session_with(&[&path]);
    let shared = s.source(items[0]).unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    s.media.insert_file(items[0], &path.to_string_lossy(), Arc::new(Probe(shared, asked.clone())));
    (s, dir, asked)
}

fn finish(s: &mut Session, job: u64) {
    for _ in 0..1200 {
        if s.jobs.iter().find(|j| j.id == job).is_some_and(|j| j.progress.finished.load(Ordering::Relaxed)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("job {job} never finished");
}

#[test]
fn a_background_export_reads_media_of_its_own() {
    let (mut s, dir, asked) = probed("bg-export");
    let (project, seq) = (s.project.clone(), s.state.active_sequence.unwrap());
    let settings = |p: &str| assembly_export::ExportSettings {
        format: assembly_export::Format::H264,
        path: dir.join(p).to_string_lossy().into_owned(),
        bitrate_kbps: 2000,
        ..Default::default()
    };
    let job = crate::export_tools::spawn_export(&mut s, project.clone(), seq, settings("bg.mp4"), "bg".into(), false).unwrap();
    finish(&mut s, job);
    assert!(s.jobs.iter().find(|j| j.id == job).unwrap().result.lock().unwrap().as_ref().unwrap().is_ok());
    assert_eq!(asked.load(Ordering::Relaxed), 0, "the background export read the shared source");
    // waiting for it (headless, nothing plays meanwhile) keeps reading the shared one
    crate::export_tools::spawn_export(&mut s, project, seq, settings("wait.mp4"), "wait".into(), true).unwrap();
    assert!(asked.load(Ordering::Relaxed) > 0);
    let (a, b) = (std::fs::read(dir.join("bg.mp4")).unwrap(), std::fs::read(dir.join("wait.mp4")).unwrap());
    assert_eq!(a, b, "same output bytes from either source");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_analysis_jobs_read_media_of_their_own() {
    let (mut s, dir, asked) = probed("bg-analysis");
    let c = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.select", json!({"clips": [c.0]})).unwrap();
    let r = s.execute("clip.sceneEditDetection", json!({"applyCuts": false, "generateMarkers": true})).unwrap();
    finish(&mut s, r["job"].as_u64().unwrap());
    crate::scene_detect::poll(&mut s);
    assert_eq!(asked.load(Ordering::Relaxed), 0, "Scene Edit Detection read the shared source");
    s.execute("clip.sceneEditDetection", json!({"wait": true, "applyCuts": false, "generateMarkers": true})).unwrap();
    assert!(asked.load(Ordering::Relaxed) > 0, "waiting for it reads the shared source");
    let _ = std::fs::remove_dir_all(&dir);
}
