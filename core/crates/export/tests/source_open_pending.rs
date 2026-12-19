//! Source resolution can defer before returning a silent placeholder (or no source).
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use assembly_export::{ExportError, ExportSettings, Exporter, Format, Progress, Step, export, write_wav};
use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::{FrameRequest, MediaError, MediaInfo, MediaSource, SharedSource};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_render::{SourceMap, SourceProvider};
use assembly_time::{FrameRate, Tick, TimeRange};

struct Placeholder {
    info: MediaInfo,
    fail: bool,
}

impl MediaSource for Placeholder {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, _: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        Err(MediaError::NoStream("video"))
    }
    fn audio(&self, _: i64, frames: usize, rate: u32) -> assembly_media::Result<AudioBuffer> {
        if self.fail {
            return Err(MediaError::Decode("fixture: true audio failure".into()));
        }
        Ok(AudioBuffer::silence(rate, 2, frames))
    }
}

struct DeferredOpen {
    item: ItemId,
    healthy: SourceMap,
    placeholder: Option<SharedSource>,
    ready: AtomicBool,
    opens: AtomicUsize,
    worker_opens: AtomicUsize,
}

impl SourceProvider for DeferredOpen {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        if item == self.item && !self.ready.load(Ordering::Relaxed) {
            self.opens.fetch_add(1, Ordering::Relaxed);
            if rayon::current_thread_index().is_some() {
                self.worker_opens.fetch_add(1, Ordering::Relaxed);
            }
            assembly_media::pending::mark();
            return self.placeholder.clone();
        }
        self.healthy.source(item)
    }
}

fn fixture() -> (Arc<Project>, ItemId, ItemId, SourceMap) {
    let pcm: Vec<f32> = (0..48_000).flat_map(|i| [((i % 173) as f32 - 86.0) / 256.0; 2]).collect();
    let source = assembly_media::open_bytes("deferred.wav", write_wav(&pcm, 2, 48_000, 16).into(), &[]).unwrap();
    let mut project = Project::new("deferred source open");
    let seq = project.new_sequence("s", SequenceSettings { width: 16, height: 16, frame_rate: FrameRate::FPS_24, ..Default::default() }, 0, 2, None);
    let mut sources = SourceMap::default();
    let mut deferred = None;
    for track in 0..2 {
        let item = project.add_item(
            "deferred.wav",
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::File { path: "deferred.wav".into() },
                info: source.info().clone(),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
        let clip = project.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick::from_units(1, 1)), FrameRate::FPS_24).unwrap();
        project.sequence_mut(seq).unwrap().audio_tracks[track].items.push(clip);
        sources.0.insert(item, source.clone());
        deferred = Some(item);
    }
    (Arc::new(project), seq, deferred.unwrap(), sources)
}

fn check_retry(with_placeholder: bool, loudness: bool) {
    let (project, seq, item, healthy) = fixture();
    let placeholder = with_placeholder.then(|| Arc::new(Placeholder { info: healthy.source(item).unwrap().info().clone(), fail: false }) as SharedSource);
    let sources = DeferredOpen { item, healthy, placeholder, ready: AtomicBool::new(false), opens: AtomicUsize::new(0), worker_opens: AtomicUsize::new(0) };
    let prefix = std::env::temp_dir().join(format!("fc-source-open-{}-{with_placeholder}-{loudness}", std::process::id()));
    let pending_path = prefix.with_extension("pending.mov");
    let healthy_path = prefix.with_extension("healthy.mov");
    let mut settings = ExportSettings { format: Format::Mjpeg, path: pending_path.to_string_lossy().into_owned(), ..Default::default() };
    settings.effects.loudness.enabled = loudness;
    let progress = Progress::default();
    let mut job = Exporter::new(project.clone(), seq, &settings, &progress).unwrap();
    job.set_batch(16);
    let workers = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let _ = assembly_media::pending::take();
    for _ in 0..2 {
        let before = std::fs::read(&pending_path).ok();
        let done = progress.done.load(Ordering::Relaxed);
        let step = workers.install(|| job.step(&sources, &progress)).unwrap();
        assert!(matches!(step, Step::Pending), "deferred source resolution must stop export: {step:?}");
        assert_eq!(progress.done.load(Ordering::Relaxed), done);
        assert_eq!(std::fs::read(&pending_path).ok(), before);
        assert!(!progress.finished.load(Ordering::Relaxed));
        assert!(progress.loudness.lock().unwrap().is_none());
    }
    assert!(sources.opens.load(Ordering::Relaxed) >= 2);
    assert_eq!(sources.worker_opens.load(Ordering::Relaxed), sources.opens.load(Ordering::Relaxed));
    assert!(!assembly_media::pending::is_set(), "source open defers on Rayon workers, not the caller");
    sources.ready.store(true, Ordering::Relaxed);
    let mut completed = false;
    for _ in 0..16 {
        match workers.install(|| job.step(&sources, &progress)).unwrap() {
            Step::Done(_) => {
                completed = true;
                break;
            }
            Step::Progress => {}
            Step::Pending => panic!("ready source must export"),
        }
    }
    assert!(completed);
    let baseline = ExportSettings { path: healthy_path.to_string_lossy().into_owned(), ..settings };
    workers.install(|| export(&project, seq, &baseline, &sources.healthy, &Progress::default())).unwrap();
    let actual = std::fs::read(&pending_path).unwrap();
    let expected = std::fs::read(&healthy_path).unwrap();
    let _ = std::fs::remove_file(pending_path);
    let _ = std::fs::remove_file(healthy_path);
    assert_eq!(actual, expected, "retried source open must preserve all encoded bytes");
}

#[test]
fn deferred_placeholder_open_retries_without_encoding_silence() {
    check_retry(true, false);
}

#[test]
fn deferred_absent_open_retries_without_encoding_silence() {
    check_retry(false, false);
}

#[test]
fn deferred_placeholder_open_retries_loudness_measurement() {
    check_retry(true, true);
}

#[test]
fn prior_thread_pending_does_not_defer_healthy_audio_or_hide_true_failure() {
    let (project, seq, item, mut sources) = fixture();
    let path = std::env::temp_dir().join(format!("fc-prior-pending-{}.wav", std::process::id()));
    let settings = ExportSettings { format: Format::Wav, path: path.to_string_lossy().into_owned(), ..Default::default() };
    // One worker ensures source resolution encounters the unrelated thread-local mark.
    let worker = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    worker.install(|| {
        assembly_media::pending::mark();
        export(&project, seq, &settings, &sources, &Progress::default()).unwrap();
        assert!(assembly_media::pending::take(), "the unrelated caller flag must be preserved");
    });
    let _ = std::fs::remove_file(&path);
    sources.0.insert(item, Arc::new(Placeholder { info: sources.source(item).unwrap().info().clone(), fail: true }));
    let result = worker.install(|| {
        assembly_media::pending::mark();
        let result = export(&project, seq, &settings, &sources, &Progress::default());
        assert!(assembly_media::pending::take());
        result
    });
    assert!(matches!(result, Err(ExportError::AudioDecode(_))), "unrelated prior pending must not hide a true error: {result:?}");
    assert!(!path.exists());
}

#[test]
fn true_audio_error_takes_priority_over_other_source_open_pending() {
    let (project, seq, item, mut healthy) = fixture();
    let failed = *healthy.0.keys().find(|&&id| id != item).unwrap();
    healthy.0.insert(failed, Arc::new(Placeholder { info: healthy.source(failed).unwrap().info().clone(), fail: true }));
    let sources =
        DeferredOpen { item, healthy, placeholder: None, ready: AtomicBool::new(false), opens: AtomicUsize::new(0), worker_opens: AtomicUsize::new(0) };
    let path = std::env::temp_dir().join(format!("fc-source-error-priority-{}.mov", std::process::id()));
    let settings = ExportSettings { format: Format::Mjpeg, path: path.to_string_lossy().into_owned(), ..Default::default() };
    let progress = Progress::default();
    let mut job = Exporter::new(project, seq, &settings, &progress).unwrap();
    job.set_batch(16);
    let workers = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let result = workers.install(|| job.step(&sources, &progress));
    assert!(sources.opens.load(Ordering::Relaxed) > 0);
    assert!(matches!(result, Err(ExportError::AudioDecode(_))), "true audio errors must take priority: {result:?}");
    assert_eq!(progress.done.load(Ordering::Relaxed), 0);
    assert!(!path.exists());
}
