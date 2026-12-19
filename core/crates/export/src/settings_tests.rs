//! M6.5 export settings: image sequences, audio-only formats, frame size / rate / scaling,
//! loudness normalization, two-pass and CBR H.264, the video limiter, overlays, metadata and the
//! QuickTime multiplexer. ffprobe / ffmpeg are used only as external test oracles.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_media::generators::GeneratorSource;
use assembly_media::{FrameRequest, Generator, MediaSource};
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, SequenceSettings, TrackKind};
use assembly_render::SourceMap;
use assembly_time::TICKS_PER_SECOND;

use super::*;

/// A scratch directory under the workspace `target/`, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let d = assembly_testkit::fixtures::workspace_root().join("target").join("export-tests").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }
    fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A `w`×`h` 24 fps sequence: a colour matte (1 s) and optionally a 440 Hz tone at `tone_db`.
fn matte(color: [f32; 4], w: u32, h: u32, tone_db: Option<f32>) -> (Arc<Project>, ItemId, SourceMap) {
    let mut p = Project::new("m");
    let r = FrameRate::FPS_24;
    let dur = Tick(2 * TICKS_PER_SECOND);
    let mut m = SourceMap::default();
    let mut add = |p: &mut Project, g: GeneratorSource| {
        let info = g.info().clone();
        let id = p.add_item(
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
        );
        m.0.insert(id, Arc::new(g) as Arc<dyn MediaSource>);
        id
    };
    let v = add(&mut p, GeneratorSource::new(Generator::ColorMatte { color }, w, h, r, dur));
    let a = tone_db.map(|db| add(&mut p, GeneratorSource::new(Generator::Tone { hz: 440.0, db }, w, h, r, dur)));
    let seq = p.new_sequence("s", SequenceSettings { width: w, height: h, frame_rate: r, ..Default::default() }, 1, 1, None);
    let vi = p.make_track_item(v, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(vi);
    if let Some(a) = a {
        let ai = p.make_track_item(a, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
        p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(ai);
    }
    (Arc::new(p), seq, m)
}

fn ffprobe_json(args: &[&str], path: &str) -> Option<serde_json::Value> {
    let ffprobe = assembly_testkit::ffprobe_or_skip("export settings")?;
    let mut a = vec!["-v", "error", "-of", "json"];
    a.extend_from_slice(args);
    a.push(path);
    let out = std::process::Command::new(ffprobe).args(&a).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(serde_json::from_slice(&out.stdout).unwrap())
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    v.sort();
    v
}

#[test]
fn image_sequences_are_numbered_like_premiere() {
    let (p, seq, m) = matte([1.0, 0.0, 0.0, 1.0], 320, 180, None);
    for (fmt, ext) in [(Format::PngSequence, "png"), (Format::TiffSequence, "tif"), (Format::BmpSequence, "bmp"), (Format::JpegSequence, "jpg")] {
        let dir = Scratch::new(&format!("seq-{ext}"));
        let mut s = ExportSettings { format: fmt, path: dir.path(&format!("Shot 01.{ext}")), scale: 0.5, ..Default::default() };
        s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(12)));
        let prog = Progress::default();
        let r = export(&p, seq, &s, &m, &prog).unwrap();
        assert_eq!(r.frames, 12);
        assert_eq!(prog.done.load(Ordering::Relaxed), 12);
        let want: Vec<String> = (0..12).map(|i| format!("Shot 01{i:03}.{ext}")).collect();
        assert_eq!(files_in(&dir.0), want, "{fmt:?}");
        let img = image::open(dir.0.join(&want[5])).unwrap().to_rgb8();
        assert_eq!((img.width(), img.height()), (160, 90));
        let px = img.get_pixel(80, 45).0;
        assert!(px[0] > 240 && px[1] < 15, "{fmt:?} {px:?}");
    }
}

#[test]
fn wav_and_aiff_audio_only() {
    let (p, seq, m) = matte([0.0, 0.0, 0.0, 1.0], 64, 36, Some(-6.0));
    let dir = Scratch::new("audio");
    // WAV, 24-bit mono at 44.1 kHz
    let wav = dir.path("a.wav");
    let mut s = ExportSettings { format: Format::Wav, path: wav.clone(), ..Default::default() };
    s.audio = AudioSettings { sample_rate: Some(44_100), channels: 1, bits: 24, ..Default::default() };
    s.range = Some(TimeRange::new(Tick::ZERO, Tick(TICKS_PER_SECOND / 2)));
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let b = std::fs::read(&wav).unwrap();
    assert_eq!(u16::from_le_bytes([b[22], b[23]]), 1, "mono");
    assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 44_100);
    assert_eq!(u16::from_le_bytes([b[34], b[35]]), 24);
    assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 22_050 * 3, "0.5 s of 24-bit mono");
    // AIFF, 16-bit stereo at the sequence rate
    let aif = dir.path("a.aif");
    let mut s = ExportSettings { format: Format::Aiff, path: aif.clone(), ..Default::default() };
    s.range = Some(TimeRange::new(Tick::ZERO, Tick(TICKS_PER_SECOND / 2)));
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let b = std::fs::read(&aif).unwrap();
    assert_eq!(&b[..4], b"FORM");
    assert_eq!(&b[8..12], b"AIFF");
    assert_eq!(u16::from_be_bytes([b[20], b[21]]), 2);
    assert_eq!(u32::from_be_bytes(b[22..26].try_into().unwrap()), 24_000);
    if let Some(j) = ffprobe_json(&["-show_streams"], &aif) {
        let st = &j["streams"][0];
        assert_eq!(st["codec_name"], "pcm_s16be");
        assert_eq!(st["sample_rate"], "48000");
        assert_eq!(st["channels"], 2);
    }
    if let Some(j) = ffprobe_json(&["-show_streams"], &wav) {
        assert_eq!(j["streams"][0]["codec_name"], "pcm_s24le");
    }
}

#[test]
fn bitrate_maximum_handles_large_targets() {
    let mut s = ExportSettings { bitrate_kbps: 3_000_000_000, max_bitrate_kbps: Some(3_500_000_000), ..Default::default() };
    let r = s.resolve(1920, 1080, FrameRate::FPS_30, 48_000);
    assert_eq!(r.target_kbps, 3_000_000_000);
    assert_eq!(r.max_kbps, 3_500_000_000);

    s.max_bitrate_kbps = None;
    assert_eq!(s.resolve(1920, 1080, FrameRate::FPS_30, 48_000).max_kbps, u32::MAX);
}

#[test]
fn frame_size_rate_and_scaling() {
    let (p, seq, m) = matte([1.0, 0.0, 0.0, 1.0], 320, 180, Some(-12.0));
    let dir = Scratch::new("size");
    let path = dir.path("square.mp4");
    let s = ExportSettings {
        format: Format::H264,
        path: path.clone(),
        frame_size: Some((256, 256)),
        frame_rate: Some(FrameRate::new(12, 1)),
        scaling: Scaling::ScaleToFit,
        ..Default::default()
    };
    let r = export(&p, seq, &s, &m, &Progress::default()).unwrap();
    assert_eq!(r.frames, 12, "1 s at 12 fps");
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("square.mp4", bytes).unwrap();
    let v = src.info().video.clone().unwrap();
    assert_eq!((v.width, v.height), (256, 256));
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 2))).unwrap().to_rgba8();
    let at = |x: usize, y: usize| &f[(y * 256 + x) * 4..(y * 256 + x) * 4 + 3];
    assert!(at(128, 128)[0] > 200, "picture in the middle: {:?}", at(128, 128));
    assert!(at(128, 10)[0] < 40, "letterbox bar on top: {:?}", at(128, 10));
    assert!(at(128, 245)[0] < 40, "letterbox bar below: {:?}", at(128, 245));
    if let Some(j) = ffprobe_json(&["-count_frames", "-show_streams", "-select_streams", "v:0"], &path) {
        let st = &j["streams"][0];
        assert_eq!(st["r_frame_rate"], "12/1");
        assert_eq!(st["nb_read_frames"], "12");
        assert_eq!(st["width"], 256);
    }
    // fill crops instead of letterboxing
    let path = dir.path("fill.mov");
    let s = ExportSettings {
        format: Format::ProRes,
        path: path.clone(),
        frame_size: Some((200, 200)),
        scaling: Scaling::ScaleToFill,
        include_audio: false,
        ..Default::default()
    };
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("fill.mov", bytes).unwrap();
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 2))).unwrap().to_rgba8();
    assert!(f[(5 * 200 + 100) * 4] > 200, "filled to the top edge");
}

/// Integrated loudness of planar audio.
fn lufs(planar: &[Vec<f32>], sr: u32) -> (f64, f64) {
    let refs: Vec<&[f32]> = planar.iter().map(Vec::as_slice).collect();
    let s = assembly_audio_dsp::loudness::measure(&refs, sr as f64);
    (s.integrated_lufs, s.true_peak_dbtp)
}

fn read_wav16(path: &str) -> Vec<Vec<f32>> {
    let b = std::fs::read(path).unwrap();
    let ch = u16::from_le_bytes([b[22], b[23]]) as usize;
    let data = &b[44..];
    let mut out = vec![Vec::new(); ch];
    for (i, s) in data.as_chunks::<2>().0.iter().enumerate() {
        out[i % ch].push(i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0);
    }
    out
}

#[test]
fn loudness_normalization_hits_target_and_true_peak() {
    let (p, seq, m) = matte([0.0, 0.0, 0.0, 1.0], 64, 36, Some(-6.0));
    let dir = Scratch::new("loud");
    for target in [-23.0, -16.0, -14.0] {
        let path = dir.path(&format!("n{}.wav", -target as i32));
        let mut s = ExportSettings { format: Format::Wav, path: path.clone(), ..Default::default() };
        s.effects.loudness = LoudnessNormalization { enabled: true, target_lufs: target, true_peak_dbtp: -1.0, ..Default::default() };
        let prog = Progress::default();
        export(&p, seq, &s, &m, &prog).unwrap();
        let (i, tp) = lufs(&read_wav16(&path), 48_000);
        assert!((i - target).abs() < 0.5, "target {target}: measured {i:.2} LUFS");
        assert!(tp <= -0.9, "true peak {tp:.2} dBTP");
        let rep = prog.loudness.lock().unwrap().unwrap();
        assert!((rep.measured_lufs - (target - rep.gain_db)).abs() < 1e-6);
    }
    // a target the peaks cannot reach: the limiter holds the true-peak ceiling
    let path = dir.path("hot.wav");
    let mut s = ExportSettings { format: Format::Wav, path: path.clone(), ..Default::default() };
    s.effects.loudness = LoudnessNormalization { enabled: true, target_lufs: -3.0, true_peak_dbtp: -3.0, ..Default::default() };
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let (_, tp) = lufs(&read_wav16(&path), 48_000);
    assert!(tp <= -2.8, "limited true peak {tp:.2} dBTP");
    // and through the stepped H.264 + AAC path, decoded by our AAC decoder
    let path = dir.path("loud.mp4");
    let mut s = ExportSettings { format: Format::H264, path: path.clone(), ..Default::default() };
    s.effects.loudness = LoudnessNormalization { enabled: true, target_lufs: -20.0, true_peak_dbtp: -1.0, ..Default::default() };
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = assembly_codecs::open_bytes("loud.mp4", bytes).unwrap();
    let a = src.audio(4800, 38_400, 48_000).unwrap();
    let (i, _) = lufs(&a.channels, 48_000);
    assert!((i + 20.0).abs() < 0.5, "AAC: {i:.2} LUFS");
}

/// A 440 Hz square wave at +6 dBFS (the `matte` tone's sign, doubled): a hot mix whose edges overshoot
/// between samples and in a lossy encode.
struct Hot(Arc<dyn MediaSource>);

impl MediaSource for Hot {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.0.info()
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        self.0.video_frame(req)
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        let mut b = self.0.audio(start, frames, sample_rate)?;
        b.channels.iter_mut().flatten().for_each(|x| *x = 2.0 * x.signum());
        Ok(b)
    }
}

/// True peak (dBTP) of an exported file by ffmpeg's ebur128 (the external oracle), when ffmpeg is installed.
fn ffmpeg_true_peak(path: &str) -> Option<f64> {
    let ffmpeg = assembly_testkit::ffmpeg_or_skip("output ceiling true peak")?;
    let out =
        std::process::Command::new(ffmpeg).args(["-nostats", "-hide_banner", "-i", path, "-af", "ebur128=peak=true", "-f", "null", "-"]).output().unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    let tail = &log[log.rfind("True peak:").unwrap()..];
    tail.lines().find_map(|l| l.trim().strip_prefix("Peak:")).and_then(|v| v.trim().trim_end_matches("dBFS").trim().parse().ok())
}

/// The output ceiling (default -1 dBTP): a hot mix comes out at or under -1 dBTP as PCM and after AAC
/// encoding (read by our decoder and by ffmpeg); turned off it goes over; quiet audio passes unchanged.
#[test]
fn output_ceiling_holds_true_peak_after_aac_and_leaves_quiet_audio_alone() {
    let dir = Scratch::new("ceiling");
    let (p, seq, mut m) = matte([0.0, 0.0, 0.0, 1.0], 64, 36, Some(-6.0));
    let tone = p.sequence(seq).unwrap().audio_tracks[0].items[0].item;
    let src = m.0[&tone].clone();
    m.0.insert(tone, Arc::new(Hot(src)));
    assert_eq!(ExportSettings::default().audio.true_peak_ceiling_dbtp, Some(-1.0));
    for (format, kbps, name) in [
        (Format::Wav, 320, "hot.wav"),
        (Format::Aac, 320, "hot.m4a"),
        (Format::Aac, 192, "hot192.m4a"),
        (Format::Aac, 128, "hot128.m4a"),
        (Format::Aac, 64, "hot64.m4a"),
        (Format::H264, 320, "hot.mp4"),
    ] {
        let path = dir.path(name);
        let mut s = ExportSettings { format, path: path.clone(), ..Default::default() };
        s.audio.bitrate_kbps = kbps;
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        let audio = if format == Format::Wav {
            read_wav16(&path)
        } else {
            let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
            assembly_codecs::open_bytes(name, bytes).unwrap().audio(0, 48_000, 48_000).unwrap().channels
        };
        let (i, tp) = lufs(&audio, 48_000);
        assert!(tp <= -1.0, "{name}: true peak {tp:.2} dBTP");
        assert!(i > -6.0, "{name}: still a hot mix ({i:.1} LUFS), only its peaks held");
        if let Some(tp) = ffmpeg_true_peak(&path) {
            assert!(tp <= -1.0, "{name}: ffmpeg true peak {tp:.2} dBTP");
        }
    }
    // a broadcast ceiling: lower still
    let path = dir.path("broadcast.m4a");
    let mut s = ExportSettings { format: Format::Aac, path: path.clone(), ..Default::default() };
    s.audio.true_peak_ceiling_dbtp = Some(-2.0);
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let (_, tp) = lufs(&assembly_codecs::open_bytes("broadcast.m4a", bytes).unwrap().audio(0, 48_000, 48_000).unwrap().channels, 48_000);
    assert!(tp <= -2.0, "broadcast: {tp:.2} dBTP");
    // off (`null`): the same mix clips
    let path = dir.path("off.wav");
    let mut s = ExportSettings { format: Format::Wav, path: path.clone(), ..Default::default() };
    s.audio.true_peak_ceiling_dbtp = None;
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let (_, tp) = lufs(&read_wav16(&path), 48_000);
    assert!(tp > -0.5, "no ceiling: {tp:.2} dBTP");
    // quiet material (a -6 dBFS tone): bit-for-bit what it was without the ceiling
    let (p, seq, m) = matte([0.0, 0.0, 0.0, 1.0], 64, 36, Some(-6.0));
    let wav = |ceiling: Option<f64>, name: &str| {
        let path = dir.path(name);
        let mut s = ExportSettings { format: Format::Wav, path: path.clone(), ..Default::default() };
        s.audio.true_peak_ceiling_dbtp = ceiling;
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        std::fs::read(&path).unwrap()
    };
    assert!(wav(Some(-1.0), "quiet-on.wav") == wav(None, "quiet-off.wav"), "quiet audio is untouched by the ceiling");
}

#[test]
fn loudness_standards_and_tolerance() {
    let mut ln = LoudnessNormalization::default();
    assert_eq!(ln.standard(), None, "the default (-23 LUFS, no tolerance, -2 dBTP) is Custom");
    assert_eq!(ln.gain_db(-30.0), 7.0, "no tolerance: always normalize");
    assert!(ln.set_standard("EBU R128"));
    assert_eq!((ln.target_lufs, ln.tolerance_lu, ln.true_peak_dbtp), (-23.0, 1.0, -1.0));
    assert_eq!(ln.standard(), Some("EBU R128"));
    assert_eq!(ln.gain_db(-23.8), 0.0, "within ±1 LU: left alone");
    assert!((ln.gain_db(-25.0) - 2.0).abs() < 1e-9, "outside: brought to the target");
    assert_eq!(ln.gain_db(f64::NEG_INFINITY), 0.0, "silence: no gain");
    assert!(ln.set_standard("ATSC A/85"));
    assert_eq!((ln.target_lufs, ln.tolerance_lu, ln.true_peak_dbtp), (-24.0, 2.0, -2.0));
    for (name, target, ..) in LOUDNESS_STANDARDS {
        assert!(ln.set_standard(name));
        assert_eq!((ln.standard(), ln.target_lufs), (Some(name), target));
    }
    assert!(!ln.set_standard("Broadcast 9000"));
    // end to end: a programme within the tolerance is exported unchanged
    let (p, seq, m) = matte([0.0, 0.0, 0.0, 1.0], 64, 36, Some(-6.0));
    let dir = Scratch::new("loud-tol");
    let path = dir.path("tol.wav");
    let mut s = ExportSettings { format: Format::Wav, path: path.clone(), ..Default::default() };
    s.effects.loudness = LoudnessNormalization { enabled: true, target_lufs: -23.0, true_peak_dbtp: 0.0, tolerance_lu: 40.0 };
    let prog = Progress::default();
    export(&p, seq, &s, &m, &prog).unwrap();
    assert_eq!(prog.loudness.lock().unwrap().unwrap().gain_db, 0.0);
}

#[test]
fn two_pass_and_cbr_h264() {
    let (p, seq, m) = matte([0.2, 0.5, 0.8, 1.0], 320, 180, None);
    let dir = Scratch::new("2pass");
    for mode in [BitrateMode::Vbr2Pass, BitrateMode::Cbr] {
        let path = dir.path(&format!("{mode:?}.mp4"));
        let s = ExportSettings { format: Format::H264, path: path.clone(), bitrate_mode: mode, bitrate_kbps: 2000, include_audio: false, ..Default::default() };
        let prog = Progress::default();
        let r = export(&p, seq, &s, &m, &prog).unwrap();
        assert_eq!(r.frames, 24);
        let passes = if mode == BitrateMode::Vbr2Pass { 2 } else { 1 };
        assert_eq!(prog.total.load(Ordering::Relaxed), 24 * passes);
        assert_eq!(prog.done.load(Ordering::Relaxed), 24 * passes);
        let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
        let src = assembly_codecs::open_bytes("x.mp4", bytes).unwrap();
        let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 2))).unwrap().to_rgba8();
        assert!((f[2] as i32 - 204).abs() < 12 && (f[1] as i32 - 127).abs() < 12, "{mode:?}: {:?}", &f[..4]);
    }
}

#[test]
fn h264_profile_level_and_keyframes() {
    let (p, seq, m) = matte([0.5, 0.5, 0.5, 1.0], 320, 180, None);
    let dir = Scratch::new("profile");
    let path = dir.path("main.mp4");
    let s = ExportSettings {
        format: Format::H264,
        path: path.clone(),
        h264_profile: H264Profile::Main,
        h264_level: Some(51),
        keyframe_distance: Some(6),
        include_audio: false,
        ..Default::default()
    };
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    if let Some(j) = ffprobe_json(&["-show_streams"], &path) {
        assert_eq!(j["streams"][0]["profile"], "Main");
        assert_eq!(j["streams"][0]["level"], 51);
    }
    if let Some(j) = ffprobe_json(&["-show_frames", "-select_streams", "v:0", "-show_entries", "frame=key_frame"], &path) {
        let keys = j["frames"].as_array().unwrap().iter().filter(|f| f["key_frame"] == 1).count();
        assert_eq!(keys, 4, "24 frames, a keyframe every 6");
    }
}

/// HEVC on the software encoder (no hardware encoder is registered in this crate's tests): an
/// `hvc1` MP4 (or QuickTime) with every frame, AAC audio, Main or Main 10; it decodes back to the
/// matte, and ffprobe (oracle, when installed) agrees on codec, tag, profile, frames and duration.
#[test]
fn hevc_exports_hvc1_main_and_main10() {
    assert_eq!(Format::from_name("H.265"), Some(Format::Hevc));
    assert_eq!(Format::from_name("hevc").map(Format::id), Some("hevc"));
    let mov = ExportSettings { format: Format::Hevc, multiplexer: Multiplexer::Mov, ..Default::default() };
    assert_eq!((mov.extension(), mov.audio_codec()), ("mov", AudioCodec::Aac));
    let two_pass = ExportSettings { format: Format::Hevc, bitrate_mode: BitrateMode::Vbr2Pass, ..Default::default() };
    assert!(two_pass.validate().is_err(), "HEVC is one pass");
    let s: ExportSettings = serde_json::from_value(serde_json::json!({"format": "hevc", "hevcProfile": "main10"})).unwrap();
    assert_eq!((s.format, s.hevc_profile), (Format::Hevc, HevcProfile::Main10));

    let (p, seq, m) = matte([0.2, 0.5, 0.8, 1.0], 320, 180, Some(-12.0));
    let dir = Scratch::new("hevc");
    for (profile, name, pix) in [(HevcProfile::Main, "Main", "yuv420p"), (HevcProfile::Main10, "Main 10", "yuv420p10le")] {
        let path = dir.path(&format!("{name}.mp4"));
        let s = ExportSettings { format: Format::Hevc, hevc_profile: profile, path: path.clone(), bitrate_kbps: 2000, ..Default::default() };
        let r = export(&p, seq, &s, &m, &Progress::default()).unwrap();
        assert_eq!(r.frames, 24);
        let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
        let file = assembly_isobmff::open(&*bytes).unwrap();
        let vt = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
        let t = &file.tracks[vt];
        assert_eq!(&t.entries[0].format.0, b"hvc1", "{name}");
        assert_eq!(t.samples.len(), 24, "{name}: every frame muxed");
        assert_eq!(t.duration, u64::from(t.timescale), "{name}: 1 s");
        assert!(file.track_of_kind(assembly_isobmff::TrackKind::Audio).is_some(), "{name}: audio track");
        let src = assembly_codecs::open_bytes("x.mp4", bytes).unwrap();
        let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 2))).unwrap().to_rgba8();
        assert!((f[2] as i32 - 204).abs() < 12 && (f[1] as i32 - 127).abs() < 12, "{name}: {:?}", &f[..4]);
        let args = ["-count_frames", "-select_streams", "v:0", "-show_entries", "stream=codec_name,codec_tag_string,profile,pix_fmt,nb_read_frames,duration"];
        if let Some(j) = ffprobe_json(&args, &path) {
            let st = &j["streams"][0];
            assert_eq!((st["codec_name"].as_str(), st["codec_tag_string"].as_str()), (Some("hevc"), Some("hvc1")), "{name}");
            assert_eq!((st["profile"].as_str(), st["pix_fmt"].as_str()), (Some(name), Some(pix)));
            assert_eq!(st["nb_read_frames"], "24", "{name}");
            assert_eq!(st["duration"], "1.000000", "{name}");
        }
    }
}

#[test]
fn video_limiter_clamps_luma() {
    let (p, seq, m) = matte([1.0, 1.0, 1.0, 1.0], 64, 36, None);
    let dir = Scratch::new("limiter");
    let mut s = ExportSettings { format: Format::PngSequence, path: dir.path("w.png"), ..Default::default() };
    s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1)));
    s.effects.video_limiter = VideoLimiter { enabled: true, min_percent: 0.0, max_percent: 80.0 };
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let img = image::open(dir.0.join("w000.png")).unwrap().to_rgb8();
    let mx = img.pixels().flat_map(|p| p.0).max().unwrap();
    assert!((200..=204).contains(&mx), "white limited to 80 %: {mx}");
    let mut px = vec![255u8, 255, 255, 255, 0, 0, 0, 255];
    limit_rgba8(&mut px, 10.0, 90.0);
    assert!(px[0] <= 230 && px[4] >= 25, "{px:?}");
}

#[test]
fn overlays_draw_where_placed() {
    let (p, seq, m) = matte([0.0, 0.0, 0.0, 1.0], 320, 180, None);
    let dir = Scratch::new("overlay");
    // a 10×10 green PNG as the image overlay
    let logo = dir.path("logo.png");
    image::RgbaImage::from_pixel(10, 10, image::Rgba([0, 255, 0, 255])).save(&logo).unwrap();
    let mut s = ExportSettings { format: Format::PngSequence, path: dir.path("o.png"), ..Default::default() };
    s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1)));
    s.effects.image_overlay = ImageOverlay { enabled: true, path: logo, placement: Placement::TopRight, size_percent: 10.0, ..Default::default() };
    s.effects.name_overlay =
        TextOverlay { enabled: true, text: "CLIENT REVIEW".into(), placement: Placement::BottomCenter, size_percent: 8.0, ..Default::default() };
    s.effects.timecode_overlay = TextOverlay { enabled: true, placement: Placement::TopLeft, size_percent: 8.0, ..Default::default() };
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let img = image::open(dir.0.join("o000.png")).unwrap().to_rgb8();
    let count = |x0: u32, x1: u32, y0: u32, y1: u32, f: &dyn Fn([u8; 3]) -> bool| {
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| f(img.get_pixel(x, y).0)).count()
    };
    let green = |p: [u8; 3]| p[1] > 200 && p[0] < 60;
    let white = |p: [u8; 3]| p[0] > 200 && p[1] > 200 && p[2] > 200;
    assert!(count(260, 320, 0, 60, &green) > 200, "logo top right");
    assert_eq!(count(0, 160, 0, 180, &green), 0, "no logo on the left");
    assert!(count(60, 260, 140, 180, &white) > 50, "name bottom centre");
    assert!(count(0, 160, 0, 40, &white) > 50, "timecode top left");
    assert_eq!(count(0, 320, 70, 110, &white), 0, "nothing in the middle");
}

#[test]
fn metadata_and_quicktime_multiplexer() {
    let (p, seq, m) = matte([0.0, 0.0, 1.0, 1.0], 160, 90, Some(-12.0));
    let dir = Scratch::new("meta");
    let path = dir.path("m.mov");
    let mut s = ExportSettings { format: Format::H264, path: path.clone(), multiplexer: Multiplexer::Mov, ..Default::default() };
    s.metadata = ExportMetadata { title: "Test Title".into(), creator: "Assembly Pro Engine Tests".into(), copyright: "CC0".into(), ..Default::default() };
    s.audio.codec = AudioCodec::Pcm;
    s.audio.bits = 24;
    assert_eq!(s.extension(), "mov");
    let r = export(&p, seq, &s, &m, &Progress::default()).unwrap();
    assert!(r.extra_files.is_empty(), "no sidecar unless asked");
    // EXP-050: Create Sidecar File writes the fields to m.xmp too
    assert!(!std::path::Path::new(&dir.path("m.xmp")).exists());
    let side = dir.path("m2.xmp");
    let mut s = ExportSettings { path: dir.path("m2.mov"), ..s };
    s.metadata.sidecar = true;
    s.metadata.comment = "a < b & \"c\"".into();
    let r = export(&p, seq, &s, &m, &Progress::default()).unwrap();
    assert_eq!(r.extra_files, [side.as_str()]);
    let xmp = std::fs::read_to_string(&side).unwrap();
    assert!(xmp.contains("<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Test Title</rdf:li>"), "{xmp}");
    assert!(xmp.contains("<rdf:li>Assembly Pro Engine Tests</rdf:li>") && xmp.contains(">CC0<"), "{xmp}");
    assert!(xmp.contains("<xmpDM:logComment>a &lt; b &amp; &quot;c&quot;</xmpDM:logComment>"), "{xmp}");
    assert!(!xmp.contains("dc:description"), "empty fields are left out");
    if let Some(j) = ffprobe_json(&["-show_format", "-show_streams"], &path) {
        assert!(j["format"]["format_name"].as_str().unwrap().contains("mov"));
        let tags = &j["format"]["tags"];
        assert_eq!(tags["title"], "Test Title");
        assert_eq!(tags["copyright"], "CC0");
        let codecs: Vec<&str> = j["streams"].as_array().unwrap().iter().map(|s| s["codec_name"].as_str().unwrap()).collect();
        assert_eq!(codecs, ["h264", "pcm_s24le"]);
    }
}

/// EXP-036: Field Order Upper / Lower First writes interlaced ProRes (frame header interlace mode
/// and QuickTime `fiel`; ffprobe, an external oracle only, reports the field order); the
/// picture still decodes. Encoders without interlaced coding refuse the setting honestly.
#[test]
fn prores_field_order_writes_interlaced_frames() {
    let (p, seq, m) = matte([0.0, 0.0, 1.0, 1.0], 160, 90, None);
    let dir = Scratch::new("fields");
    for (order, mode, probe) in [
        (FieldOrder::UpperFirst, assembly_prores::Interlace::TopFieldFirst, "tt"),
        (FieldOrder::LowerFirst, assembly_prores::Interlace::BottomFieldFirst, "bb"),
    ] {
        let path = dir.path(&format!("{probe}.mov"));
        let mut s = ExportSettings { format: Format::ProRes, path: path.clone(), field_order: order, include_audio: false, ..Default::default() };
        s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(3)));
        export(&p, seq, &s, &m, &Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let f = assembly_isobmff::open(bytes.as_slice()).unwrap();
        let v = f.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
        let fi = f.tracks[v].video().unwrap().field_info.unwrap();
        assert_eq!((fi.fields, fi.detail), (2, if order == FieldOrder::UpperFirst { 1 } else { 6 }));
        let frame = f.read_sample(bytes.as_slice(), v, 0).unwrap();
        let (hdr, ..) = assembly_prores::FrameHeader::parse(&frame).unwrap();
        assert_eq!(hdr.interlace, mode);
        let src = assembly_codecs::open_bytes("x.mov", bytes.into()).unwrap();
        let px = src.video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
        assert!(px[2] > 200 && px[0] < 40, "the blue matte survives both fields: {:?}", &px[..4]);
        if let Some(j) = ffprobe_json(&["-show_streams"], &path) {
            assert_eq!(j["streams"][0]["field_order"], probe, "{j}");
        }
        // ffmpeg's own ProRes decoder reads both fields back (external oracle only)
        if let Some(ffmpeg) = assembly_testkit::ffmpeg_or_skip("interlaced prores") {
            let o = std::process::Command::new(ffmpeg)
                .args(["-v", "error", "-i", &path, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .unwrap();
            assert_eq!(o.stdout.len(), 160 * 90 * 3, "{}", String::from_utf8_lossy(&o.stderr));
            assert!(o.stdout.chunks_exact(3).all(|p| p[2] > 200 && p[0] < 40), "ffmpeg decodes the blue matte on every line");
        }
    }
    let s = ExportSettings { format: Format::H264, path: "unused.mp4".into(), field_order: FieldOrder::UpperFirst, ..Default::default() };
    let e = export(&p, seq, &s, &m, &Progress::default()).unwrap_err();
    assert!(e.to_string().contains("only ProRes"), "{e}");
}

#[test]
fn settings_serde_and_estimates() {
    let s: ExportSettings = serde_json::from_value(serde_json::json!({"format": "prores", "frameSize": [1280, 720], "proresProfile": "lt"})).unwrap();
    assert_eq!(s.format, Format::ProRes);
    assert_eq!(s.frame_size, Some((1280, 720)));
    assert!(s.include_audio, "defaults fill the rest");
    let back: ExportSettings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    assert_eq!(back.prores_profile, "lt");
    // 10 s of 20 Mbps H.264 + 320 kbps AAC ≈ 25.4 MB
    let h = ExportSettings::default();
    let b = h.estimate_bytes(1920, 1080, FrameRate::FPS_25, 48_000, Tick(10 * TICKS_PER_SECOND));
    assert!((b as f64 - 25.4e6).abs() < 0.2e6, "{b}");
    assert_eq!(format_bytes(b), "25 MB");
    // adaptive bitrate scales with the frame size
    let a = ExportSettings { adaptive_bitrate: Some(0.2), ..Default::default() };
    assert_eq!(a.resolve(1920, 1080, FrameRate::FPS_30, 48_000).target_kbps, 12_442);
    assert_eq!(a.resolve(3840, 2160, FrameRate::FPS_30, 48_000).target_kbps, 49_766);
}

#[test]
fn builtin_presets_are_valid_and_unique() {
    let all = builtin_presets();
    assert!(all.len() >= 24);
    let mut keys: Vec<String> = all.iter().map(|p| presets::preset_key(&p.name)).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), all.len(), "unique names");
    for p in &all {
        p.settings.validate().unwrap();
        assert!(p.builtin && !p.category.is_empty() && !p.description.is_empty(), "{}", p.name);
    }
    assert_eq!(presets::find_builtin("match source - adaptive high bitrate").unwrap().name, presets::DEFAULT_PRESET);
    let json = serde_json::to_value(&all[0]).unwrap();
    let back: ExportPreset = serde_json::from_value(json).unwrap();
    assert_eq!(back.settings.adaptive_bitrate, Some(0.2));
}

/// EXP-084: DPX (10-bit RGB, method A) and Targa (RGBA) sequences are numbered like the others;
/// the DPX header and packed pixels follow SMPTE 268M; ffprobe (oracle, when installed) reads both.
#[test]
fn dpx_and_targa_sequences() {
    let (p, seq, m) = matte([1.0, 0.0, 0.0, 1.0], 320, 180, None);
    for (fmt, ext) in [(Format::DpxSequence, "dpx"), (Format::TargaSequence, "tga")] {
        assert_eq!(Format::from_name(ext), Some(fmt));
        let dir = Scratch::new(&format!("seq-{ext}"));
        let mut s = ExportSettings { format: fmt, path: dir.path(&format!("Shot.{ext}")), scale: 0.5, ..Default::default() };
        s.range = Some(TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(3)));
        assert!(s.is_image_sequence());
        let r = export(&p, seq, &s, &m, &Progress::default()).unwrap();
        assert_eq!(r.frames, 3);
        let want: Vec<String> = (0..3).map(|i| format!("Shot{i:03}.{ext}")).collect();
        assert_eq!(files_in(&dir.0), want, "{fmt:?}");
        let bytes = std::fs::read(dir.0.join(&want[1])).unwrap();
        if fmt == Format::DpxSequence {
            let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
            assert_eq!(&bytes[..4], b"SDPX");
            assert_eq!((be(4), be(16) as usize, be(772), be(776)), (2048, bytes.len(), 160, 90));
            assert_eq!((bytes[800], bytes[803]), (50, 10), "RGB, 10-bit");
            let px = be(2048 + 4 * (45 * 160 + 80));
            let (r, g, b) = (px >> 22, (px >> 12) & 1023, (px >> 2) & 1023);
            assert!(r > 960 && g < 60 && b < 60, "{r} {g} {b}");
        } else {
            let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap().to_rgba8();
            assert_eq!((img.width(), img.height()), (160, 90));
            let px = img.get_pixel(80, 45).0;
            assert!(px[0] > 240 && px[1] < 15 && px[3] == 255, "{px:?}");
        }
        // ffprobe as an external oracle only
        if let Ok(o) = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_name,width,height", "-of", "csv=p=0"])
            .arg(dir.0.join(&want[0]))
            .output()
        {
            let out = String::from_utf8_lossy(&o.stdout);
            assert!(out.contains("160,90"), "{fmt:?}: {out} {}", String::from_utf8_lossy(&o.stderr));
        }
    }
}
