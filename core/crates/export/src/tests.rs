use super::*;
use assembly_media::generators::GeneratorSource;
use assembly_media::{FrameRequest, Generator, MediaSource};
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, SequenceSettings, TrackKind};
use assembly_render::SourceMap;
use assembly_time::TICKS_PER_SECOND;
use std::sync::atomic::{AtomicBool, AtomicUsize};

pub(crate) fn project() -> (Arc<Project>, ItemId, SourceMap) {
    project_with(Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] })
}

/// The `project()` sequence with `video` on V1.
pub(crate) fn project_with(video: Generator) -> (Arc<Project>, ItemId, SourceMap) {
    let mut p = Project::new("x");
    let g = GeneratorSource::new(video, 320, 180, FrameRate::FPS_24, Tick(2 * TICKS_PER_SECOND));
    let tone = GeneratorSource::new(Generator::Tone { hz: 440.0, db: -6.0 }, 320, 180, FrameRate::FPS_24, Tick(2 * TICKS_PER_SECOND));
    let add = |p: &mut Project, g: &GeneratorSource| {
        let info = g.info().clone();
        p.add_item(
            &info.name.clone(),
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::Generator(g.generator.clone()),
                info,
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        )
    };
    let red = add(&mut p, &g);
    let t = add(&mut p, &tone);
    let seq = p.new_sequence("s", SequenceSettings { width: 320, height: 180, frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 1, None);
    let r = FrameRate::FPS_24;
    let v = p.make_track_item(red, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
    let a = p.make_track_item(t, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(v);
    p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(a);
    let mut m = SourceMap::default();
    m.0.insert(red, Arc::new(g));
    m.0.insert(t, Arc::new(tone));
    (Arc::new(p), seq, m)
}

fn tmp(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("fc-export-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name).to_string_lossy().to_string()
}

#[test]
fn mjpeg_mov_roundtrip() {
    let (p, seq, m) = project();
    let path = tmp("out.mov");
    let prog = Progress::default();
    let r = export(&p, seq, &ExportSettings { format: Format::Mjpeg, path: path.clone(), ..Default::default() }, &m, &prog).unwrap();
    assert_eq!(r.frames, 24);
    assert!(prog.finished.load(Ordering::Relaxed));
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("out.mov", bytes).unwrap();
    let info = src.info();
    assert_eq!(info.video.as_ref().unwrap().width, 320);
    assert!((info.duration.seconds() - 1.0).abs() < 0.05, "{}", info.duration.seconds());
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 2))).unwrap().to_rgba8();
    assert!(f[0] > 230 && f[1] < 30, "{:?}", &f[..4]);
    let a = src.audio(0, 24_000, 48_000).unwrap();
    let pk = a.peaks()[0];
    assert!((pk - 0.5).abs() < 0.05, "tone at -6 dB: {pk}");
    if let Some(ffprobe) = assembly_testkit::ffprobe_or_skip("export mjpeg frame count") {
        let out = std::process::Command::new(ffprobe)
            .args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0", &path])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "24");
    }
}

/// EXP-080: Set Start Timecode writes a timecode track the decoder reads back; Render Alpha
/// Channel Only turns the opaque red matte white.
#[test]
fn start_timecode_and_alpha_only() {
    let (p, seq, m) = project();
    let path = tmp("tc_alpha.mov");
    let mut s =
        ExportSettings { format: Format::Mjpeg, path: path.clone(), start_timecode: Some("01:00:00:00".into()), alpha_only: true, ..Default::default() };
    s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(6)));
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("tc_alpha.mov", bytes).unwrap();
    assert_eq!(src.info().start_timecode, Some(24 * 3600));
    let f = src.video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
    assert!(f[0] > 240 && f[1] > 240 && f[2] > 240, "alpha as white: {:?}", &f[..4]);
    let bad = ExportSettings { start_timecode: Some("nope".into()), path: tmp("bad_tc.mov"), ..s };
    assert!(export(&p, seq, &bad, &m, &Progress::default()).is_err(), "a bad timecode is an error");
}

#[test]
fn wav_png_gif() {
    let (p, seq, m) = project();
    for (fmt, name) in [(Format::Wav, "a.wav"), (Format::Gif, "a.gif"), (Format::PngSequence, "seq.png")] {
        let path = tmp(name);
        let prog = Progress::default();
        let mut s = ExportSettings { format: fmt, path: path.clone(), scale: 0.5, ..Default::default() };
        s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(6)));
        let r = export(&p, seq, &s, &m, &prog).unwrap();
        assert!(r.bytes > 0, "{fmt:?}");
    }
    assert!(std::path::Path::new(&tmp("seq005.png")).exists());
}

/// EXP-009: AAC audio only — an .m4a with one AAC track that decodes back to the tone.
#[test]
fn aac_audio_only_m4a_roundtrip() {
    let (p, seq, m) = project();
    let settings = presets::find_builtin("AAC Audio 320 kbps").unwrap().settings;
    assert_eq!((settings.format.extension(), settings.has_video(), settings.audio_codec()), ("m4a", false, AudioCodec::Aac));
    assert!(settings.summary(320, 180, FrameRate::FPS_24, 48_000, Tick(TICKS_PER_SECOND)).audio.starts_with("AAC, 320 kbps"));
    let path = tmp("audio.m4a");
    let r = export(&p, seq, &ExportSettings { path: path.clone(), ..settings }, &m, &Progress::default()).unwrap();
    assert!(r.bytes > 10_000, "{}", r.bytes);
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("audio.m4a", bytes).unwrap();
    assert!(src.info().video.is_none());
    assert!((src.info().duration.seconds() - 1.0).abs() < 0.05, "{}", src.info().duration.seconds());
    let pk = src.audio(4_800, 24_000, 48_000).unwrap().peaks()[0];
    assert!((pk - 0.5).abs() < 0.06, "tone at -6 dB: {pk}");
    assert_eq!(Format::from_name("m4a"), Some(Format::Aac));
}

struct CancelAfterAudio {
    inner: assembly_media::SharedSource,
    progress: Arc<Progress>,
    reads: Arc<AtomicUsize>,
}

impl MediaSource for CancelAfterAudio {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.inner.info()
    }

    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        self.inner.video_frame(req)
    }

    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let result = self.inner.audio(start, frames, sample_rate);
        self.progress.cancel.store(true, Ordering::Relaxed);
        result
    }
}

#[test]
fn wav_and_aiff_cancel_before_publication_and_retry() {
    for (format, name) in [(Format::Wav, "cancelled-audio.wav"), (Format::Aiff, "cancelled-audio.aif")] {
        let (project, seq, sources) = project();
        let retry_sources = sources.clone();
        let path = tmp(name);
        let _ = std::fs::remove_file(&path);
        let progress = Arc::new(Progress::default());
        let reads = Arc::new(AtomicUsize::new(0));
        let sink_calls = Arc::new(AtomicUsize::new(0));
        let sink_count = sink_calls.clone();
        let settings = ExportSettings {
            format,
            path: path.clone(),
            sink: Some(OutputSink(Arc::new(move |_, _| {
                sink_count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }))),
            ..Default::default()
        };
        let source_progress = progress.clone();
        let source_reads = reads.clone();
        let provider = move |item: ItemId| {
            sources.0.get(&item).cloned().map(|inner| {
                Arc::new(CancelAfterAudio { inner, progress: source_progress.clone(), reads: source_reads.clone() }) as assembly_media::SharedSource
            })
        };

        progress.cancel.store(true, Ordering::Relaxed);
        assert!(matches!(export(&project, seq, &settings, &provider, &progress), Err(ExportError::Cancelled)));
        assert_eq!(reads.load(Ordering::Relaxed), 0, "{format:?} decoded after pre-cancellation");
        assert_eq!(sink_calls.load(Ordering::Relaxed), 0);
        assert!(!std::path::Path::new(&path).exists());

        progress.cancel.store(false, Ordering::Relaxed);
        assert!(matches!(export(&project, seq, &settings, &provider, &progress), Err(ExportError::Cancelled)));
        assert!(reads.load(Ordering::Relaxed) > 0, "{format:?} must cancel during an audio read");
        assert_eq!(sink_calls.load(Ordering::Relaxed), 0, "{format:?} published cancelled output");
        assert!(!std::path::Path::new(&path).exists());

        let disk_settings = ExportSettings { sink: None, ..settings };
        progress.cancel.store(false, Ordering::Relaxed);
        assert!(matches!(export(&project, seq, &disk_settings, &provider, &progress), Err(ExportError::Cancelled)));
        assert!(!std::path::Path::new(&path).exists(), "{format:?} created a cancelled file");

        let report = export(&project, seq, &disk_settings, &retry_sources, &Progress::default()).unwrap();
        assert!(report.bytes > 0);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), report.bytes);
    }
}

struct CancelAfterVideo {
    inner: assembly_media::SharedSource,
    progress: Arc<Progress>,
}

impl MediaSource for CancelAfterVideo {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        let result = self.inner.video_frame(req);
        self.progress.cancel.store(true, Ordering::Relaxed);
        result
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.inner.audio(start, frames, sample_rate)
    }
}

fn cancel_image_export_and_retry(format: Format, name: &str) {
    let (project, seq, sources) = project();
    let retry_sources = sources.clone();
    let progress = Arc::new(Progress::default());
    let provider = |item: ItemId| {
        sources.0.get(&item).cloned().map(|inner| Arc::new(CancelAfterVideo { inner, progress: progress.clone() }) as assembly_media::SharedSource)
    };
    let path = tmp(name);
    let output = if format == Format::Gif { path.clone() } else { pcm::image_sequence_path(&path, 0, 1) };
    let _ = std::fs::remove_file(&output);
    let sink_calls = Arc::new(AtomicUsize::new(0));
    let sink_count = sink_calls.clone();
    let settings = ExportSettings {
        format,
        path,
        range: Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1))),
        sink: Some(OutputSink(Arc::new(move |_, _| {
            sink_count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }))),
        ..Default::default()
    };
    assert!(matches!(export(&project, seq, &settings, &provider, &progress), Err(ExportError::Cancelled)), "{format:?}");
    assert_eq!(sink_calls.load(Ordering::Relaxed), 0);
    assert!(!progress.finished.load(Ordering::Relaxed));
    let disk = ExportSettings { sink: None, ..settings };
    progress.cancel.store(false, Ordering::Relaxed);
    assert!(matches!(export(&project, seq, &disk, &provider, &progress), Err(ExportError::Cancelled)), "{format:?}");
    assert!(!std::path::Path::new(&output).exists());
    let report = export(&project, seq, &disk, &retry_sources, &Progress::default()).unwrap();
    assert_eq!(report.frames, 1);
    assert_eq!(std::fs::metadata(&output).unwrap().len(), report.bytes);
    let decoded = image::open(&output).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (320, 180));
    std::fs::remove_file(output).unwrap();
}

#[test]
fn gif_cancels_before_publication_and_retries() {
    cancel_image_export_and_retry(Format::Gif, "cancel-final-frame.gif");
}

#[test]
fn image_sequences_cancel_before_publication_and_retry() {
    for (format, name) in
        [(Format::PngSequence, "cancel-final-frame.png"), (Format::TiffSequence, "cancel-final-frame.tif"), (Format::BmpSequence, "cancel-final-frame.bmp")]
    {
        cancel_image_export_and_retry(format, name);
    }
}

struct DeferredVideo {
    inner: assembly_media::SharedSource,
    ready: Arc<AtomicBool>,
    pending_reads: Arc<AtomicUsize>,
    defer_at: Option<Tick>,
}

impl MediaSource for DeferredVideo {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        if !self.ready.load(Ordering::Relaxed) && self.defer_at.is_none_or(|time| req.time >= time) {
            self.pending_reads.fetch_add(1, Ordering::Relaxed);
            return Err(assembly_media::MediaError::Io(assembly_media::pending::would_block().to_string()));
        }
        self.inner.video_frame(req)
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.inner.audio(start, frames, sample_rate)
    }
}

#[test]
fn pending_image_frames_do_not_publish_and_can_retry() {
    let workers = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    for (format, name) in [
        (Format::Gif, "pending-frame.gif"),
        (Format::PngSequence, "pending-frame.png"),
        (Format::TiffSequence, "pending-frame.tif"),
        (Format::BmpSequence, "pending-frame.bmp"),
    ] {
        let (project, seq, mut sources) = project();
        let ready = Arc::new(AtomicBool::new(false));
        let pending_reads = Arc::new(AtomicUsize::new(0));
        for source in sources.0.values_mut() {
            if source.info().video.is_some() {
                *source = Arc::new(DeferredVideo { inner: source.clone(), ready: ready.clone(), pending_reads: pending_reads.clone(), defer_at: None });
            }
        }
        let path = tmp(name);
        let output = if format == Format::Gif { path.clone() } else { pcm::image_sequence_path(&path, 0, 1) };
        let _ = std::fs::remove_file(&output);
        let sink_calls = Arc::new(AtomicUsize::new(0));
        let sink_count = sink_calls.clone();
        let settings = ExportSettings {
            format,
            path,
            range: Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1))),
            sink: Some(OutputSink(Arc::new(move |_, _| {
                sink_count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }))),
            ..Default::default()
        };
        let result = workers.install(|| export(&project, seq, &settings, &sources, &Progress::default()));
        assert!(matches!(result, Err(ExportError::MediaPending)), "{format:?}: {result:?}");
        assert!(pending_reads.load(Ordering::Relaxed) > 0, "{format:?}");
        assert_eq!(sink_calls.load(Ordering::Relaxed), 0, "{format:?}");
        assert!(!std::path::Path::new(&output).exists(), "{format:?}");

        let disk = ExportSettings { sink: None, ..settings };
        let result = workers.install(|| export(&project, seq, &disk, &sources, &Progress::default()));
        assert!(matches!(result, Err(ExportError::MediaPending)), "{format:?}: {result:?}");
        assert!(!std::path::Path::new(&output).exists(), "{format:?}");
        ready.store(true, Ordering::Relaxed);
        let report = workers.install(|| export(&project, seq, &disk, &sources, &Progress::default())).unwrap();
        assert_eq!(report.frames, 1, "{format:?}");
        assert_eq!(std::fs::metadata(&output).unwrap().len(), report.bytes);
        let decoded = image::open(&output).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (320, 180));
        let pixel = decoded.to_rgba8().get_pixel(0, 0).0;
        assert!(pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40, "{format:?}: {pixel:?}");
        std::fs::remove_file(output).unwrap();
    }
}

#[test]
fn mixed_ready_and_pending_stills_only_publish_ready_frame() {
    let (project, seq, mut sources) = project();
    let ready = Arc::new(AtomicBool::new(false));
    let pending_reads = Arc::new(AtomicUsize::new(0));
    for source in sources.0.values_mut() {
        if source.info().video.is_some() {
            *source = Arc::new(DeferredVideo {
                inner: source.clone(),
                ready: ready.clone(),
                pending_reads: pending_reads.clone(),
                defer_at: Some(FrameRate::FPS_24.tick_of(1)),
            });
        }
    }
    let path = tmp("mixed-ready-pending.png");
    let ready_output = pcm::image_sequence_path(&path, 0, 2);
    let pending_output = pcm::image_sequence_path(&path, 1, 2);
    let _ = std::fs::remove_file(&ready_output);
    let _ = std::fs::remove_file(&pending_output);
    let settings =
        ExportSettings { format: Format::PngSequence, path, range: Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(2))), ..Default::default() };
    let workers = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let result = workers.install(|| export(&project, seq, &settings, &sources, &Progress::default()));
    assert!(matches!(result, Err(ExportError::MediaPending)), "{result:?}");
    assert!(pending_reads.load(Ordering::Relaxed) > 0);
    assert!(!std::path::Path::new(&pending_output).exists());
    let decoded = image::open(&ready_output).unwrap();
    let pixel = decoded.to_rgba8().get_pixel(0, 0).0;
    assert!(pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40, "{pixel:?}");
    std::fs::remove_file(ready_output).unwrap();
}

struct ReentrantPendingVideo {
    inner: assembly_media::SharedSource,
    project: Arc<Project>,
    seq: ItemId,
    sources: SourceMap,
    settings: ExportSettings,
    inner_succeeded: Arc<AtomicBool>,
}

impl MediaSource for ReentrantPendingVideo {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, _: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        let pending = assembly_media::pending::would_block();
        let result = export(&self.project, self.seq, &self.settings, &self.sources, &Progress::default());
        self.inner_succeeded.store(result.is_ok(), Ordering::Relaxed);
        Err(assembly_media::MediaError::Io(pending.to_string()))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.inner.audio(start, frames, sample_rate)
    }
}

#[test]
fn nested_ready_export_preserves_outer_pending_frame() {
    let (project, seq, mut outer_sources) = project();
    let inner_sources = outer_sources.clone();
    let inner_path = tmp("nested-ready-inner.png");
    let outer_path = tmp("nested-pending-outer.png");
    let inner_output = pcm::image_sequence_path(&inner_path, 0, 1);
    let outer_output = pcm::image_sequence_path(&outer_path, 0, 1);
    let _ = std::fs::remove_file(&inner_output);
    let _ = std::fs::remove_file(&outer_output);
    let one_frame = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1)));
    let inner_settings = ExportSettings { format: Format::PngSequence, path: inner_path, range: one_frame, ..Default::default() };
    let outer_settings = ExportSettings { format: Format::PngSequence, path: outer_path, range: one_frame, ..Default::default() };
    let inner_succeeded = Arc::new(AtomicBool::new(false));
    for source in outer_sources.0.values_mut() {
        if source.info().video.is_some() {
            *source = Arc::new(ReentrantPendingVideo {
                inner: source.clone(),
                project: project.clone(),
                seq,
                sources: inner_sources.clone(),
                settings: inner_settings.clone(),
                inner_succeeded: inner_succeeded.clone(),
            });
        }
    }
    let worker = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let result = worker.install(|| export(&project, seq, &outer_settings, &outer_sources, &Progress::default()));
    assert!(matches!(result, Err(ExportError::MediaPending)), "{result:?}");
    assert!(inner_succeeded.load(Ordering::Relaxed));
    assert!(!std::path::Path::new(&outer_output).exists());
    let decoded = image::open(&inner_output).unwrap().to_rgba8();
    let pixel = decoded.get_pixel(0, 0).0;
    assert!(pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40, "{pixel:?}");
    std::fs::remove_file(inner_output).unwrap();
}

#[test]
fn unrelated_worker_pending_does_not_reject_ready_still() {
    let (project, seq, sources) = project();
    let path = tmp("stale-worker-pending.png");
    let output = pcm::image_sequence_path(&path, 0, 1);
    let _ = std::fs::remove_file(&output);
    let settings =
        ExportSettings { format: Format::PngSequence, path, range: Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1))), ..Default::default() };
    let worker = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let report = worker
        .install(|| {
            assembly_media::pending::mark();
            export(&project, seq, &settings, &sources, &Progress::default())
        })
        .unwrap();
    assert_eq!(report.frames, 1);
    std::fs::remove_file(output).unwrap();
}

#[test]
fn prores_export_roundtrip() {
    let (p, seq, m) = project();
    let path = tmp("pr.mov");
    export(&p, seq, &ExportSettings { format: Format::ProRes, path: path.clone(), ..Default::default() }, &m, &Progress::default()).unwrap();
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("pr.mov", bytes).unwrap();
    assert!(src.info().video.as_ref().unwrap().codec.contains("ProRes 422 HQ"));
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 3))).unwrap().to_rgba8();
    assert!(f[0] > 240 && f[1] < 15 && f[2] < 15, "{:?}", &f[..4]);
}

/// EXP-039: 4444 / 4444 XQ were silently encoded as 422 HQ. In memory only (no movie written):
/// the encoder emits ap4h/ap4x 4:4:4 frames carrying the alpha channel.
#[test]
fn prores_4444_profiles_encode_444_with_alpha() {
    let (w, h) = (64u32, 32u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
        px.copy_from_slice(&[220, 30, 30, if i % (w as usize) < 32 { 255 } else { 0 }]);
    }
    for (name, fourcc) in [("4444", b"ap4h"), ("4444xq", b"ap4x")] {
        // w12-prj: alpha only with Include Alpha Channel (off by default, as the reference editor)
        let s = ExportSettings { format: Format::ProRes, prores_profile: name.into(), include_alpha: true, ..Default::default() };
        let mut enc = prores_factory(Format::ProRes, w, h, FrameRate::FPS_24, &s).unwrap().unwrap();
        let pkt = enc.encode(&EncoderFrame { width: w, height: h, rgba: &rgba, hdr: None, yuv: None, index: 0 }).unwrap();
        assert_eq!(&enc.sample_entry().format.0, fourcc, "{name}");
        let f = assembly_prores::decode_frame(&pkt[0].data).unwrap();
        assert_eq!(f.chroma, assembly_prores::ChromaFormat::Yuv444, "{name}");
        let a = f.alpha.as_ref().expect("alpha plane");
        let max = (1u32 << f.bit_depth) - 1;
        assert!(u32::from(a[0]) > max * 9 / 10 && u32::from(a[40]) < max / 10, "{name}: alpha {} / {}", a[0], a[40]);
        assert_eq!(enc.sample_entry().video.unwrap().depth, 32, "{name}: depth 32 with alpha");
        let s = ExportSettings { include_alpha: false, ..s };
        let mut enc = prores_factory(Format::ProRes, w, h, FrameRate::FPS_24, &s).unwrap().unwrap();
        let pkt = enc.encode(&EncoderFrame { width: w, height: h, rgba: &rgba, hdr: None, yuv: None, index: 0 }).unwrap();
        assert!(assembly_prores::decode_frame(&pkt[0].data).unwrap().alpha.is_none(), "{name}: no alpha plane without the tick");
        assert_eq!(enc.sample_entry().video.unwrap().depth, 24, "{name}: depth 24 without alpha");
    }
    assert!(matches!(prores_profile("hq"), assembly_prores::Profile::Hq));
}

#[test]
fn dnxhr_export_roundtrip() {
    let (p, seq, m) = project();
    for (profile, label) in [("hq", "DNxHR HQ"), ("hqx", "DNxHR HQX"), ("sq", "DNxHR SQ"), ("444", "DNxHR 444")] {
        let path = tmp(&format!("dnx_{profile}.mov"));
        let s = ExportSettings { format: Format::DnxHr, path: path.clone(), dnx_profile: profile.into(), ..Default::default() };
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
        let src = assembly_codecs::open_bytes("dnx.mov", bytes).unwrap();
        let info = src.info().video.clone().unwrap();
        assert_eq!(info.codec, label);
        let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 3))).unwrap();
        let chroma = if profile == "444" { "4:4:4" } else { "4:2:2" };
        assert!(f.format_label().contains(chroma), "{profile}: {}", f.format_label());
        let px = f.to_rgba8();
        assert!(px[0] > 240 && px[1] < 15 && px[2] < 15, "{profile}: {:?}", &px[..4]);
    }
}

/// Burn-in: an H.264 export of a dark-blue matte with a caption, decoded by ffmpeg (external test
/// oracle only), has bright caption pixels in the lower part of the frame, and none without
/// `burn_captions` or above the caption.
#[test]
fn caption_burn_in_h264_ffmpeg_oracle() {
    let Some(ffmpeg) = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].into_iter().find(|p| std::path::Path::new(p).exists()) else {
        eprintln!("ffmpeg not found; skipping oracle test");
        return;
    };
    let mut p = Project::new("cap");
    let (w, h) = (640u32, 360u32);
    let g = GeneratorSource::new(Generator::ColorMatte { color: [0.0, 0.0, 0.2, 1.0] }, w, h, FrameRate::FPS_24, Tick(2 * TICKS_PER_SECOND));
    let info = g.info().clone();
    let matte = p.add_item(
        "matte",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(g.generator.clone()),
            info,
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
    let r = FrameRate::FPS_24;
    let seq = p.new_sequence("s", SequenceSettings { width: w, height: h, frame_rate: r, ..Default::default() }, 1, 0, None);
    let v = p.make_track_item(matte, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
    let tid = assembly_project::TrackId(p.alloc_id());
    let cid = assembly_project::ClipId(p.alloc_id());
    let mut ct = assembly_project::CaptionTrack::new(tid, "Subtitle".into(), assembly_project::CaptionFormat::Subtitle);
    ct.style.background = false;
    ct.captions.push(assembly_project::Caption {
        id: cid,
        start: Tick::ZERO,
        duration: r.tick_of(24),
        text: "BURNED IN".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    });
    let q = p.sequence_mut(seq).unwrap();
    q.video_tracks[0].items.push(v);
    q.caption_tracks.push(ct);
    let mut m = SourceMap::default();
    m.0.insert(matte, Arc::new(g));
    let p = Arc::new(p);
    let decode = |burn: bool| -> Vec<u8> {
        let path = tmp(if burn { "burn.mp4" } else { "noburn.mp4" });
        let s = ExportSettings { format: Format::H264, path: path.clone(), include_audio: false, burn_captions: burn, ..Default::default() };
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        let out = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-i", &path, "-vf", "select=eq(n\\,12)", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.stdout.len(), (w * h * 3) as usize);
        out.stdout
    };
    let bright = |rgb: &[u8], y0: u32, y1: u32, x0: u32, x1: u32| -> usize {
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| ((y * w + x) * 3) as usize)).filter(|&i| rgb[i] > 200 && rgb[i + 1] > 200 && rgb[i + 2] > 200).count()
    };
    let with = decode(true);
    let without = decode(false);
    let lower = bright(&with, h * 2 / 3, h, 0, w);
    assert!(lower > 300, "white caption text in the lower third: {lower}");
    assert_eq!(bright(&with, 0, h / 2, 0, w), 0, "nothing above the caption");
    assert_eq!(bright(&without, 0, h, 0, w), 0, "no burn-in unless asked");
    // centred: text on both sides of the centre line
    let (left, right) = (bright(&with, h * 2 / 3, h, 0, w / 2), bright(&with, h * 2 / 3, h, w / 2, w));
    assert!(left > 100 && right > 100, "{left} / {right}");
}

/// HDR sequences export PQ / HLG with colour signalling in the bitstream (VUI, ProRes header) and
/// the container (`colr`, `mdcv`, `clli`); our demuxer and ffprobe both read it back, and the
/// picture survives the round trip.
#[test]
fn hdr_exports_signal_pq_and_hlg() {
    use assembly_color::{ColorPipeline, Transfer, WorkingSpace};
    for (ws, fmt, ext, transfer, ff_transfer) in [
        (WorkingSpace::Rec2100Pq, Format::ProRes, "mov", Transfer::Pq, "smpte2084"),
        (WorkingSpace::Rec2100Pq, Format::H264, "mp4", Transfer::Pq, "smpte2084"),
        (WorkingSpace::Rec2100Hlg, Format::ProRes, "mov", Transfer::Hlg, "arib-std-b67"),
        (WorkingSpace::Rec2100Hlg, Format::H264, "mp4", Transfer::Hlg, "arib-std-b67"),
    ] {
        let (p, seq, m) = project();
        let mut p = (*p).clone();
        p.sequence_mut(seq).unwrap().settings.color = ColorPipeline { working: ws, ..ColorPipeline::REC709 };
        let p = Arc::new(p);
        let path = tmp(&format!("hdr-{}.{ext}", ws.id()));
        let s = ExportSettings { format: fmt, path: path.clone(), include_audio: false, ..Default::default() };
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        // our demuxer/decoder sees the signalling
        let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
        let src = assembly_codecs::open_bytes(&path, bytes).unwrap();
        let v = src.info().video.clone().unwrap();
        assert_eq!(v.color.transfer, transfer, "{path}");
        assert_eq!(v.color.primaries, assembly_color::Primaries::Bt2020, "{path}");
        assert_eq!(v.color.matrix, assembly_color::Matrix::Bt2020Ncl, "{path}");
        // PQ exports carry mastering metadata (1000 cd/m² peak; MaxCLL 0 = unknown), which sets
        // the tone-mapping peak when the file is used again
        if transfer == Transfer::Pq {
            let hdr = v.hdr.unwrap_or_else(|| panic!("{path}: no HDR metadata"));
            assert_eq!((hdr.mastering_max_nits, hdr.max_cll, hdr.peak_nits()), (Some(1000.0), None, Some(1000.0)), "{path}");
        }
        // 709 red matte → BT.2020 HDR → decoded back into Rec. 709 (tone mapped) stays red. HLG
        // comes back darker: HDR video is tone mapped as macOS does it, which fits HLG's whole
        // 1000 cd/m² range into SDR (no reference-white anchoring; crates/color README), 0.47 here.
        let f = src.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        let back = assembly_render::colorman::decode(&Project::new("x"), ItemId(0), &f, 1, &ColorPipeline::REC709);
        let c = assembly_render::Image::unpremul(back.get(160, 90));
        let min_red = if transfer == Transfer::Hlg { 0.4 } else { 0.6 };
        assert!(c[0] > min_red && c[1] < 0.05 && c[2] < 0.05, "{path}: {c:?}");
        // ffprobe agrees
        let Some(ffprobe) = assembly_testkit::ffprobe_or_skip("hdr export signalling") else { continue };
        let out = std::process::Command::new(&ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=color_transfer,color_primaries,color_space:stream_side_data",
                "-of",
                "default=nw=1",
                &path,
            ])
            .output()
            .unwrap();
        let txt = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(txt.contains(&format!("color_transfer={ff_transfer}")), "{path}: {txt}");
        assert!(txt.contains("color_primaries=bt2020"), "{path}: {txt}");
        assert!(txt.contains("color_space=bt2020nc"), "{path}: {txt}");
        if transfer == Transfer::Pq {
            assert!(txt.contains("Mastering display metadata") && txt.contains("max_luminance=10000000/10000"), "{path}: {txt}");
            assert!(txt.contains("Content light level metadata"), "{path}: {txt}");
        }
        eprintln!("{path}:\n{txt}");
    }
}

#[test]
fn existing_export_destinations_and_source_aliases_are_preserved() {
    let path = tmp("preserved-source.mp4");
    let bytes = std::env::var_os("ASSEMBLY_EXPORT_PRESERVATION_SOURCE")
        .or_else(|| std::env::var_os("FILMCRAFT_EXPORT_PRESERVATION_SOURCE"))
        .map(|source| std::fs::read(source).unwrap())
        .unwrap_or_else(|| b"disposable source bytes".to_vec());
    std::fs::write(&path, &bytes).unwrap();
    let settings = ExportSettings::default();
    assert!(Out::create_path(&settings, &path).is_err());
    assert!(write_output(&settings, &path, b"replacement".to_vec()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    #[cfg(unix)]
    {
        let alias = tmp("preserved-source-alias.mp4");
        let _ = std::fs::remove_file(&alias);
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        assert!(Out::create_path(&settings, &alias).is_err());
        let hard = tmp("preserved-source-hardlink.mp4");
        let _ = std::fs::remove_file(&hard);
        std::fs::hard_link(&path, &hard).unwrap();
        assert!(write_output(&settings, &hard, b"replacement".to_vec()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    let fresh = tmp("preserved-fresh.mp4");
    let _ = std::fs::remove_file(&fresh);
    let output = Out::create_path(&settings, &fresh).unwrap();
    assert!(Out::create_path(&settings, &fresh).is_err());
    drop(output);
    let retry = tmp("preserved-retry.mp4");
    let _ = std::fs::remove_file(&retry);
    assert!(write_output(&settings, &retry, b"new export".to_vec()).is_ok());
    assert_eq!(std::fs::read(&retry).unwrap(), b"new export");
    println!("preserved source: {path}; retry output: {retry}");
}

#[cfg(unix)]
#[test]
fn cancelled_partial_export_retries_same_destination() {
    let (p, seq, sources) = project();
    let path = tmp("cancelled-partial-retry.mov");
    let _ = std::fs::remove_file(&path);
    let settings = ExportSettings { format: Format::Mjpeg, path: path.clone(), ..Default::default() };
    let progress = Progress::default();
    let mut exporter = Exporter::new(p.clone(), seq, &settings, &progress).unwrap();
    exporter.set_batch(16);
    assert!(matches!(exporter.step(&sources, &progress).unwrap(), Step::Progress));
    let partial = partial_path_of(&path);
    assert!(std::path::Path::new(&partial).exists(), "test must cancel after creating output");
    assert!(!std::path::Path::new(&path).exists(), "an unfinished export is never at the destination");
    progress.cancel.store(true, Ordering::Relaxed);
    assert!(matches!(exporter.step(&sources, &progress), Err(ExportError::Cancelled)));
    assert!(!std::path::Path::new(&partial).exists(), "cancel must release partial output immediately");
    let report = export(&p, seq, &settings, &sources, &Progress::default()).unwrap();
    let completed = std::fs::read(&path).unwrap();
    assert!(report.bytes > 0);
    assert!(export(&p, seq, &settings, &sources, &Progress::default()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), completed);
}

/// An export killed mid-way (no destructor runs) leaves only its hidden partial file, never a broken file at the
/// destination; the retry clears that partial and exports. A partial still in use by a running export blocks.
#[test]
fn killed_export_leaves_no_destination_and_retry_succeeds() {
    let settings = ExportSettings::default();
    let path = tmp("killed-export.mp4");
    let _ = std::fs::remove_file(&path);
    let mut output = Out::create_path(&settings, &path).unwrap();
    output.write_all(b"half a movie, no moov").unwrap();
    output.flush().unwrap();
    let partial = partial_path_of(&path);
    assert!(std::path::Path::new(&partial).exists());
    assert!(!std::path::Path::new(&path).exists(), "nothing that looks finished at the destination");
    assert!(Out::create_path(&settings, &path).is_err(), "a partial in use is a running export");
    // a kill: the file stays, its lock goes with the process (here: the held file is swapped for an unlocked copy)
    std::mem::forget(output);
    std::fs::rename(&partial, format!("{partial}.held")).unwrap();
    std::fs::copy(format!("{partial}.held"), &partial).unwrap();
    std::fs::remove_file(format!("{partial}.held")).unwrap();
    write_output(&settings, &path, b"complete".to_vec()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"complete");
    assert!(!std::path::Path::new(&partial).exists(), "the retry cleared the left-over partial");
}

fn partial_path_of(path: &str) -> String {
    let p = std::path::Path::new(path);
    p.with_file_name(format!(".{}.partial", p.file_name().unwrap().to_string_lossy())).to_string_lossy().into_owned()
}

#[cfg(unix)]
#[test]
fn abandoned_and_panicking_outputs_release_owned_files() {
    let settings = ExportSettings::default();
    for panic in [false, true] {
        let path = tmp(if panic { "panic-owned.mov" } else { "abandoned-owned.mov" });
        let _ = std::fs::remove_file(&path);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut output = Out::create_path(&settings, &path).unwrap();
            output.write_all(b"partial encoded bytes").unwrap();
            if panic {
                panic!("synthetic encoder failure");
            }
        }));
        assert!(!std::path::Path::new(&path).exists());
        write_output(&settings, &path, b"complete".to_vec()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"complete");
    }
}

#[cfg(unix)]
#[test]
fn failed_output_flush_releases_partial_file_for_retry() {
    let path = tmp("failed-flush-retry.mov");
    let _ = std::fs::remove_file(&path);
    drop(create_output_file(&path).unwrap());
    let file = std::fs::File::open(&path).unwrap();
    let identity = file.metadata().unwrap();
    let mut output =
        Out::File(std::io::BufWriter::new(file), OutputOwnership { path: path.clone(), publish: None, complete: false, identity: Box::new(identity) });
    output.write_all(b"buffered output").unwrap();
    assert!(output.finish_path(&ExportSettings::default(), &path).is_err());
    assert!(!std::path::Path::new(&path).exists());
    write_output(&ExportSettings::default(), &path, b"complete".to_vec()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"complete");
}

#[cfg(unix)]
#[test]
fn partial_output_cleanup_preserves_replacement_paths() {
    let settings = ExportSettings::default();
    for symlink in [false, true] {
        let path = tmp(if symlink { "partial-replaced-link.mov" } else { "partial-replaced-file.mov" });
        let renamed = format!("{path}.moved");
        let target = format!("{path}.source");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&renamed);
        let mut output = Out::create_path(&settings, &path).unwrap();
        output.write_all(b"attempt-owned partial").unwrap();
        output.flush().unwrap();
        // the attempt writes its partial file; something else takes that name meanwhile
        let path = partial_path_of(&path);
        std::fs::rename(&path, &renamed).unwrap();
        if symlink {
            std::fs::write(&target, b"unrelated source bytes").unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
        } else {
            std::fs::write(&path, b"unrelated replacement bytes").unwrap();
        }
        drop(output);
        assert_eq!(std::fs::read(&renamed).unwrap(), b"attempt-owned partial");
        assert_eq!(std::fs::read(&path).unwrap(), if symlink { b"unrelated source bytes".as_slice() } else { b"unrelated replacement bytes".as_slice() });
        if symlink {
            assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
        }
    }
}

#[test]
fn h264_extreme_bitrate_initializes_and_exports() {
    let (project, seq, sources) = project();
    for (index, max) in [None, Some(u32::MAX), Some(1)].into_iter().enumerate() {
        let path = tmp(&format!("extreme-bitrate-{index}.mp4"));
        let settings = ExportSettings {
            format: Format::H264,
            path: path.clone(),
            bitrate_kbps: u32::MAX,
            max_bitrate_kbps: max,
            include_audio: false,
            range: Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1))),
            ..Default::default()
        };
        assert!(h264_factory(Format::H264, 320, 180, FrameRate::FPS_24, &settings).unwrap().is_ok());
        let report = export(&project, seq, &settings, &sources, &Progress::default()).unwrap();
        assert_eq!(report.frames, 1);
        let source = assembly_codecs::open_bytes("extreme.mp4", std::fs::read(&path).unwrap().into()).unwrap();
        let frame = source.video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
        assert!(frame[0] > 230 && frame[1] < 30 && frame[2] < 30);
        std::fs::remove_file(path).unwrap();
    }
}

/// EXP-079: exporting a 24 fps sequence at 48 fps — Frame Sampling shows the red clip at the
/// in-between frame, Frame Blending mixes it with the next (blue) sequence frame.
#[test]
fn time_interpolation_frame_blending_mixes_neighbour_frames() {
    let mut p = Project::new("x");
    let r = FrameRate::FPS_24;
    let mut m = SourceMap::default();
    let seq = p.new_sequence("s", SequenceSettings { width: 32, height: 18, frame_rate: r, ..Default::default() }, 1, 0, None);
    for (k, color) in [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]].into_iter().enumerate() {
        let g = GeneratorSource::new(Generator::ColorMatte { color }, 32, 18, r, Tick(TICKS_PER_SECOND));
        let info = g.info().clone();
        let media = MediaClip {
            media: MediaRef::Generator(g.generator.clone()),
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        };
        let id = p.add_item(&format!("m{k}"), Label::Iris, ItemKind::Media(media), None);
        let ti = p.make_track_item(id, TrackKind::Video, r.tick_of(k as i64), TimeRange::new(Tick::ZERO, r.tick_of(1)), r).unwrap();
        p.sequence_mut(seq).unwrap().video_tracks[0].items.push(ti);
        m.0.insert(id, Arc::new(g));
    }
    let p = Arc::new(p);
    let px = |interp| {
        let st =
            ExportSettings { format: Format::PngSequence, frame_rate: Some(FrameRate { num: 48, den: 1 }), time_interpolation: interp, ..Default::default() };
        let pipe = pipeline::Pipeline::new(p.clone(), seq, &st, false).unwrap();
        let rgba = pipe.frame(1, &m).0;
        (rgba[0], rgba[2])
    };
    let (red, blue) = px(assembly_project::TimeInterpolation::FrameSampling);
    assert!(red > 240 && blue < 10, "sampling: the red frame ({red}, {blue})");
    let (red, blue) = px(assembly_project::TimeInterpolation::FrameBlending);
    assert!(red > 60 && blue > 60, "blending: half red, half blue ({red}, {blue})");
    // matching rates never blend
    let st = ExportSettings { format: Format::PngSequence, time_interpolation: assembly_project::TimeInterpolation::FrameBlending, ..Default::default() };
    let pipe = pipeline::Pipeline::new(p.clone(), seq, &st, false).unwrap();
    let rgba = pipe.frame(0, &m).0;
    assert!(rgba[0] > 240 && rgba[2] < 10);
}

/// EXP-039: a ProRes 4444 export keeps the sequence's transparency (a half-size clip over an empty
/// frame: alpha 1 on the clip, 0 around it); 422 HQ stays opaque. Decoded by our own decoder.
#[test]
fn prores_4444_export_keeps_sequence_alpha() {
    let (p, seq, m) = project();
    let mut p = (*p).clone();
    let q = p.sequence_mut(seq).unwrap();
    for it in q.video_tracks.iter_mut().flat_map(|t| t.items.iter_mut()) {
        if let Some(mo) = it.effect_mut("motion") {
            mo.params.get_mut("scale").unwrap().value = assembly_project::ParamValue::Float(50.0);
        }
    }
    let p = Arc::new(p);
    // w12-prj: alpha only with Include Alpha Channel (the reference editor); 4444 without it is opaque
    for (profile, alpha, transparent) in [("4444", true, true), ("4444xq", true, true), ("hq", true, false), ("4444", false, false)] {
        let path = tmp(&format!("alpha_{profile}_{alpha}.mov"));
        let s = ExportSettings {
            format: Format::ProRes,
            path: path.clone(),
            prores_profile: profile.into(),
            include_audio: false,
            include_alpha: alpha,
            ..Default::default()
        };
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let src = assembly_codecs::open_bytes("a.mov", bytes.into()).unwrap();
        let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 3))).unwrap().to_rgba8();
        let w = src.info().video.as_ref().unwrap().width as usize;
        let h = f.len() / 4 / w;
        let (centre, corner) = (f[((h / 2) * w + w / 2) * 4 + 3], f[3]);
        assert!(centre > 250, "{profile}: clip opaque ({centre})");
        assert_eq!(corner < 5, transparent, "{profile} alpha {alpha}: corner alpha {corner}");
        // external oracle: ffprobe reports an alpha pixel format only with the tick
        if profile.starts_with("4444")
            && let Some(ffprobe) = assembly_testkit::ffprobe_or_skip("prores alpha")
        {
            let o = std::process::Command::new(ffprobe)
                .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", &path])
                .output()
                .unwrap();
            let pix = String::from_utf8_lossy(&o.stdout).trim().to_string();
            assert_eq!(pix.starts_with("yuva444"), alpha, "{profile} alpha {alpha}: ffprobe {pix}");
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// EXP-049: Export ▸ Effects ▸ colour grade Look / LUT applies a LUT to the finished picture: an
/// inverting `.cube` file turns the red matte cyan; a built-in look changes it; a missing LUT is an
/// error, not a silent export without it.
#[test]
fn export_lut_applies_to_the_output() {
    let (p, seq, m) = project();
    let cube = tmp("invert.cube");
    let mut text = String::from("LUT_3D_SIZE 2\n");
    for b in 0..2 {
        for g in 0..2 {
            for r in 0..2 {
                text += &format!("{} {} {}\n", 1 - r, 1 - g, 1 - b);
            }
        }
    }
    std::fs::write(&cube, text).unwrap();
    let one = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1)));
    let pixel = |name: &str, lut: Option<&str>| {
        let path = tmp(name);
        let mut s = ExportSettings { format: Format::PngSequence, path: path.clone(), range: one, ..Default::default() };
        if let Some(l) = lut {
            s.effects.lut = crate::settings::ExportLut { enabled: true, lut: l.into() };
        }
        export(&p, seq, &s, &m, &Progress::default()).map(|_| {
            let out = pcm::image_sequence_path(&path, 0, 1);
            let px = image::open(&out).unwrap().to_rgba8().get_pixel(10, 10).0;
            let _ = std::fs::remove_file(out);
            px
        })
    };
    let plain = pixel("lut-none.png", None).unwrap();
    assert!(plain[0] > 240 && plain[1] < 15 && plain[2] < 15, "{plain:?}");
    let inv = pixel("lut-inv.png", Some(&cube)).unwrap();
    assert!(inv[0] < 15 && inv[1] > 240 && inv[2] > 240, "inverted: {inv:?}");
    let look = assembly_render::luts::builtins().iter().find(|b| b.id.starts_with("look-")).unwrap().id.clone();
    let looked = pixel("lut-look.png", Some(&format!("builtin:{look}"))).unwrap();
    assert_ne!(looked, plain, "the look changes the picture");
    assert!(pixel("lut-missing.png", Some("/nonexistent/x.cube")).is_err());
    assert!(pixel("lut-missing2.png", Some("lib:nope")).is_err());
}

#[test]
fn frame_span_ends_on_the_nearest_frame() {
    let r = FrameRate::FPS_30;
    let secs = |a: f64, b: f64| TimeRange::from_bounds(Tick::from_seconds_f64(a), Tick::from_seconds_f64(b));
    // a still asked for in seconds, ending a hair into the next frame: one frame, not two
    assert_eq!(frame_span(r, secs(5.5, 5.5334)), (165, 166));
    assert_eq!(frame_span(r, secs(5.5, 5.52)), (165, 166), "a sub-frame range is still one frame");
    assert_eq!(frame_span(r, TimeRange::from_bounds(r.tick_of(3), r.tick_of(10))), (3, 10), "aligned ranges are unchanged");
    assert_eq!(frame_span(r, TimeRange::new(r.tick_of(3), Tick::ZERO)), (3, 3), "an empty range has no frames");
    let ntsc = FrameRate { num: 24000, den: 1001 };
    assert_eq!(frame_span(ntsc, secs(1.0, 1.25)), (23, 30), "starts on the frame on screen at the start");
}
