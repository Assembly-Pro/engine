//! Export must reject a source that opens and decodes its beginning but fails later.
//! The generated PCM fixture and fault wrapper avoid codec/platform corruption heuristics.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use assembly_export::{ExportSettings, Format, Progress, export, write_wav};
use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::{FrameRequest, MediaError, MediaInfo, MediaSource, SharedSource};
use assembly_project::{
    ClipId, EffectInstance, ItemKind, Label, MediaClip, MediaRef, ParamValue, Project, SequenceSettings, Track, TrackId, TrackKind, find_effect,
};
use assembly_render::SourceMap;
use assembly_time::{FrameRate, Tick, TimeRange};

struct LateFailure {
    inner: SharedSource,
    failures: AtomicUsize,
}

impl MediaSource for LateFailure {
    fn info(&self) -> &MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, request: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        self.inner.video_frame(request)
    }
    fn audio(&self, start: i64, frames: usize, rate: u32) -> assembly_media::Result<AudioBuffer> {
        if start.saturating_add(frames as i64) > 24_000 {
            self.failures.fetch_add(1, Ordering::Relaxed);
            return Err(MediaError::Decode("fixture: damaged audio after sample 24000".into()));
        }
        self.inner.audio(start, frames, rate)
    }
}

fn check(format: Format) {
    let pcm = vec![0.25f32; 48_000 * 2];
    let bytes: Arc<[u8]> = write_wav(&pcm, 2, 48_000, 16).into();
    let opened = assembly_media::open_bytes("late-failure.wav", bytes, &[]).unwrap();
    let source = Arc::new(LateFailure { inner: opened, failures: AtomicUsize::new(0) });
    assert!(source.audio(0, 1024, 48_000).unwrap().peaks()[0] > 0.2);
    let mut project = Project::new("late decode failure");
    let item = project.add_item(
        "late-failure.wav",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::File { path: "late-failure.wav".into() },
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
    let seq = project.new_sequence("s", SequenceSettings { width: 16, height: 16, frame_rate: FrameRate::FPS_24, ..Default::default() }, 0, 1, None);
    let clip = project.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(1.0)), FrameRate::FPS_24).unwrap();
    project.sequence_mut(seq).unwrap().audio_tracks[0].items.push(clip);
    let mut sources = SourceMap::default();
    sources.0.insert(item, source.clone());
    let path = std::env::temp_dir().join(format!("fc-late-audio-{}-{}.{}", std::process::id(), format.label(), format.extension()));
    let progress = Progress::default();
    let result =
        export(&Arc::new(project), seq, &ExportSettings { format, path: path.to_string_lossy().into_owned(), ..Default::default() }, &sources, &progress);
    assert!(source.failures.load(Ordering::Relaxed) > 0, "fixture must reach the late decode failure");
    let detail = if result.is_ok() {
        let output = assembly_codecs::open_bytes("output", std::fs::read(&path).unwrap().into()).unwrap();
        let head = output.audio(0, 1024, 48_000).unwrap().peaks()[0];
        let tail = output.audio(40_000, 1024, 48_000).unwrap().peaks()[0];
        format!("export succeeded; emitted head peak={head}, tail peak={tail}, finished={}", progress.finished.load(Ordering::Relaxed))
    } else {
        format!("{result:?}")
    };
    let _ = std::fs::remove_file(&path);
    assert!(result.is_err(), "late audio decode failure must reject export: {detail}");
}

#[test]
fn pcm_export_rejects_late_audio_decode_failure() {
    check(Format::Wav);
}

#[test]
fn encoded_export_rejects_late_audio_decode_failure() {
    check(Format::Mjpeg);
}

struct PendingTail {
    inner: SharedSource,
    armed: std::sync::atomic::AtomicBool,
    ready: std::sync::atomic::AtomicBool,
    pending_from: i64,
    pending_reads: AtomicUsize,
    prepared_reads: AtomicUsize,
}

impl MediaSource for PendingTail {
    fn info(&self) -> &MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, request: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        self.inner.video_frame(request)
    }
    fn audio(&self, start: i64, frames: usize, rate: u32) -> assembly_media::Result<AudioBuffer> {
        if start >= self.pending_from && self.armed.load(Ordering::Relaxed) && !self.ready.load(Ordering::Relaxed) {
            self.pending_reads.fetch_add(1, Ordering::Relaxed);
            assembly_media::pending::mark();
            return Err(MediaError::Io("fixture: tail bytes still loading".into()));
        }
        if self.armed.load(Ordering::Relaxed) && start < self.pending_from {
            self.prepared_reads.fetch_add(1, Ordering::Relaxed);
        }
        self.inner.audio(start, frames, rate)
    }
}

#[derive(Clone, Copy, Debug)]
enum DelayPlacement {
    None,
    Track,
    Clip,
    Submix,
}

fn delay(time: f64, feedback: f64) -> EffectInstance {
    let mut effect = find_effect("delay").unwrap().instance();
    for (key, value) in [("delay", time), ("feedback", feedback), ("mix", 100.0)] {
        effect.param_mut(key).unwrap().value = ParamValue::Float(value);
    }
    effect
}

fn check_pending_audio_retry(placement: DelayPlacement, committed_frames: u64, long_tail: bool) {
    check_pending_audio_retry_options(placement, committed_frames, long_tail, true, false);
}

fn check_pending_audio_retry_options(placement: DelayPlacement, committed_frames: u64, long_tail: bool, loudness: bool, initial_pending: bool) {
    use assembly_export::{Exporter, Step};
    use std::sync::atomic::AtomicBool;

    // Varying samples make skipped/repeated tail audio visible in the byte comparison.
    let duration = if committed_frames == 0 { 2 } else { 8 };
    let pcm: Vec<f32> = (0..48_000 * duration)
        .flat_map(|i| {
            let sample = ((i % 173) as f32 - 86.0) / 256.0;
            [sample, -sample]
        })
        .collect();
    let opened = assembly_media::open_bytes("pending-tail.wav", write_wav(&pcm, 2, 48_000, 16).into(), &[]).unwrap();
    let source = Arc::new(PendingTail {
        inner: opened.clone(),
        armed: AtomicBool::new(initial_pending),
        ready: AtomicBool::new(false),
        pending_from: committed_frames as i64 * 2_000 + 32_000,
        pending_reads: AtomicUsize::new(0),
        prepared_reads: AtomicUsize::new(0),
    });
    let mut project = Project::new("pending audio retry");
    let item = project.add_item(
        "pending-tail.wav",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::File { path: "pending-tail.wav".into() },
            info: opened.info().clone(),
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
    let seq = project.new_sequence("s", SequenceSettings { width: 16, height: 16, frame_rate: FrameRate::FPS_24, ..Default::default() }, 0, 1, None);
    let mut clip = project
        .make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(duration as f64)), FrameRate::FPS_24)
        .unwrap();
    let effect = delay(if long_tail { 1.8 } else { 0.01 }, if long_tail { 95.0 } else { 0.0 });
    let sequence = project.sequence_mut(seq).unwrap();
    // Project IDs are local counters; keep independently configured cases out of global caches.
    static CASE_ID: AtomicUsize = AtomicUsize::new(1);
    let case_id = CASE_ID.fetch_add(1, Ordering::Relaxed) as u64 * 10_000;
    sequence.audio_tracks[0].id = TrackId(case_id);
    clip.id = ClipId(case_id + 1);
    match placement {
        DelayPlacement::None => {}
        DelayPlacement::Track => sequence.audio_tracks[0].effects.push(effect),
        DelayPlacement::Clip => clip.effects.push(effect),
        DelayPlacement::Submix => {
            let mut submix = Track::new(TrackId(case_id + 2), TrackKind::Audio, "delay submix".into());
            submix.effects.push(effect);
            sequence.audio_tracks[0].mixer.output = Some(submix.id);
            sequence.submix_tracks.push(submix);
        }
    }
    sequence.audio_tracks[0].items.push(clip);
    let project = Arc::new(project);
    let mut sources = SourceMap::default();
    sources.0.insert(item, source.clone());
    let mut healthy = SourceMap::default();
    healthy.0.insert(item, opened);
    let prefix = std::env::temp_dir().join(format!("fc-pending-audio-{}-{placement:?}-{committed_frames}-{long_tail}-{case_id}", std::process::id()));
    let pending_path = prefix.with_extension("pending.mov");
    let healthy_path = prefix.with_extension("healthy.mov");
    let mut settings = ExportSettings { format: Format::Mjpeg, path: pending_path.to_string_lossy().into_owned(), ..Default::default() };
    settings.effects.loudness.enabled = loudness;
    let progress = Progress::default();
    let mut job = Exporter::new(project.clone(), seq, &settings, &progress).unwrap();
    // Stage two interleave groups together; defer the second after the first was mixed.
    job.set_batch(32);
    let worker = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let baseline_progress = Progress::default();
    let baseline_settings = ExportSettings { path: healthy_path.to_string_lossy().into_owned(), ..settings.clone() };
    let mut baseline_project = (*project).clone();
    let baseline_sequence = baseline_project.sequence_mut(seq).unwrap();
    for track in baseline_sequence.audio_tracks.iter_mut().chain(&mut baseline_sequence.submix_tracks) {
        track.id.0 += 1_000_000;
        for clip in &mut track.items {
            clip.id.0 += 1_000_000;
        }
        if let Some(target) = &mut track.mixer.output {
            target.0 += 1_000_000;
        }
    }
    let mut baseline = Exporter::new(Arc::new(baseline_project), seq, &baseline_settings, &baseline_progress).unwrap();
    baseline.set_batch(32);
    let mut baseline_completed = false;
    for _ in 0..32 {
        if matches!(worker.install(|| baseline.step(&healthy, &baseline_progress)).unwrap(), Step::Done(_)) {
            baseline_completed = true;
            break;
        }
    }
    assert!(baseline_completed);
    let mut reached_pending = false;
    for _ in 0..32 {
        let done_before = progress.done.load(Ordering::Relaxed);
        if (!loudness || progress.loudness.lock().unwrap().is_some()) && done_before >= committed_frames {
            source.armed.store(true, Ordering::Relaxed);
        }
        let output_before = std::fs::read(&pending_path).ok();
        // Marking happens on a worker, so the caller's thread-local flag cannot carry it.
        let step = worker.install(|| job.step(&sources, &progress)).unwrap();
        if matches!(step, Step::Pending) {
            reached_pending = true;
            assert_eq!(progress.done.load(Ordering::Relaxed), done_before);
            assert_eq!(std::fs::read(&pending_path).ok(), output_before);
            let retry = worker.install(|| job.step(&sources, &progress)).unwrap();
            assert!(matches!(retry, Step::Pending), "not-ready retry must remain pending");
            assert_eq!(progress.done.load(Ordering::Relaxed), done_before);
            assert_eq!(std::fs::read(&pending_path).ok(), output_before);
            break;
        }
        assert!(!matches!(step, Step::Done(_)), "pending tail must be requested before completion");
    }
    assert!(reached_pending, "fixture must reach the tail at sample {}", source.pending_from);
    assert_eq!(progress.done.load(Ordering::Relaxed), committed_frames, "retry must happen after the requested committed prefix");
    assert!(source.pending_reads.load(Ordering::Relaxed) >= 2);
    assert!(source.prepared_reads.load(Ordering::Relaxed) >= 2, "first interleave group must be re-read after pending second group");
    assert!(!assembly_media::pending::is_set(), "pending flag must originate on worker");
    source.ready.store(true, Ordering::Relaxed);
    let mut completed = false;
    for _ in 0..32 {
        match worker.install(|| job.step(&sources, &progress)).unwrap() {
            Step::Done(_) => {
                completed = true;
                break;
            }
            Step::Progress => {}
            Step::Pending => panic!("ready tail must decode"),
        }
    }
    assert!(completed);
    let actual = std::fs::read(&pending_path).unwrap();
    let expected = std::fs::read(&healthy_path).unwrap();
    let _ = std::fs::remove_file(&pending_path);
    let _ = std::fs::remove_file(&healthy_path);
    assert_eq!(actual.len(), expected.len(), "retry must preserve the encoded output length");
    let first_difference = actual.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(
        first_difference, None,
        "retry must preserve every encoded video/audio byte ({placement:?}, committed frames={committed_frames}, long tail={long_tail})"
    );
}

#[test]
fn stepped_pending_audio_retry_preserves_output_and_matches_healthy_export() {
    check_pending_audio_retry(DelayPlacement::None, 0, false);
}

#[test]
fn stepped_pending_audio_retry_preserves_track_delay() {
    check_pending_audio_retry(DelayPlacement::Track, 0, false);
}

#[test]
fn stepped_pending_audio_retry_preserves_clip_delay() {
    check_pending_audio_retry(DelayPlacement::Clip, 0, false);
}

#[test]
fn stepped_pending_audio_retry_preserves_submix_delay() {
    check_pending_audio_retry(DelayPlacement::Submix, 0, false);
}

#[test]
fn stepped_pending_audio_retry_preserves_committed_track_delay_tail() {
    // Four seconds of committed state exceed the mixer's maximum three-second pre-roll.
    check_pending_audio_retry(DelayPlacement::Track, 96, true);
}

#[test]
fn stepped_pending_audio_retry_preserves_committed_clip_delay_tail() {
    check_pending_audio_retry(DelayPlacement::Clip, 96, true);
}

#[test]
fn stepped_pending_audio_retry_preserves_committed_submix_delay_tail() {
    check_pending_audio_retry(DelayPlacement::Submix, 96, true);
}

#[test]
fn stepped_pending_during_initial_loudness_preserves_track_delay() {
    check_pending_audio_retry_options(DelayPlacement::Track, 0, false, true, true);
}

#[test]
fn stepped_pending_without_loudness_preserves_committed_track_delay() {
    check_pending_audio_retry_options(DelayPlacement::Track, 96, true, false, false);
}

#[test]
fn stepped_pending_without_loudness_preserves_committed_clip_delay() {
    check_pending_audio_retry_options(DelayPlacement::Clip, 96, true, false, false);
}

#[test]
fn stepped_pending_without_loudness_preserves_committed_submix_delay() {
    check_pending_audio_retry_options(DelayPlacement::Submix, 96, true, false, false);
}
