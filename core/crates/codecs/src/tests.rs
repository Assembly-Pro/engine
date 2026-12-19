//! Oracle-backed tests (skipped when ffmpeg is unavailable).

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use assembly_media::FrameRequest;
use assembly_time::{TICKS_PER_SECOND, Tick};

fn ffmpeg() -> Option<&'static str> {
    ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].into_iter().find(|p| std::path::Path::new(p).exists())
}

fn fixture(name: &str, args: &[&str]) -> Option<Arc<[u8]>> {
    let ff = ffmpeg().or_else(|| {
        eprintln!("ffmpeg not found; skipping");
        None
    })?;
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/codecs");
    std::fs::create_dir_all(&dir).ok()?;
    let out = dir.join(name);
    if !out.exists() {
        let st = Command::new(ff).args(["-y", "-v", "error"]).args(args).arg(&out).status().ok()?;
        if !st.success() {
            eprintln!("fixture {name} failed; skipping");
            return None;
        }
    }
    Some(std::fs::read(out).ok()?.into())
}

#[test]
fn mjpeg_mov_with_pcm() {
    let Some(b) = fixture(
        "red_mjpeg.mov",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x240:r=24:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:d=2",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
            "-c:a",
            "pcm_s16le",
            "-shortest",
        ],
    ) else {
        return;
    };
    let src = crate::open_bytes("red_mjpeg.mov", b).unwrap();
    let info = src.info().clone();
    assert_eq!(info.video.as_ref().unwrap().width, 320);
    assert_eq!(info.video.as_ref().unwrap().frame_rate, assembly_time::FrameRate::FPS_24);
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND))).unwrap();
    let px = f.to_rgba8();
    let c = &px[(120 * 320 + 160) * 4..][..3];
    assert!(c[0] > 230 && c[1] < 30 && c[2] < 30, "{c:?}");
    let a = src.audio(0, 4800, 48_000).unwrap();
    let peak = a.peaks()[0];
    assert!(peak > 0.1, "{peak}");
}

#[test]
fn aac_mp4_decodes() {
    let Some(b) = fixture("tone_aac.mp4", &["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:d=3", "-c:a", "aac", "-b:a", "128k"]) else { return };
    let src = crate::open_bytes("tone_aac.mp4", b).unwrap();
    assert!(src.info().audio.as_ref().unwrap().codec.contains("AAC"));
    // read in the middle (random access) and sequentially
    let a = src.audio(48_000, 4800, 48_000).unwrap();
    let p = a.peaks()[0];
    assert!(p > 0.05 && p < 1.0, "{p}");
    let b2 = src.audio(48_000 + 4800, 4800, 44_100).unwrap();
    assert!(b2.peaks()[0] > 0.05);
}

#[test]
fn mp3_file_decodes() {
    let Some(b) = fixture("tone.mp3", &["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:d=2", "-c:a", "libmp3lame", "-b:a", "192k"]) else { return };
    let src = crate::open_bytes("tone.mp3", b).unwrap();
    assert!((src.info().duration.seconds() - 2.0).abs() < 0.2, "{}", src.info().duration.seconds());
    let a = src.audio(44_100, 4410, 44_100).unwrap();
    assert!(a.peaks()[0] > 0.1);
}

#[test]
fn aiff_file_decodes() {
    // 0.1 s of 48 kHz 16-bit stereo PCM: left a ramp, right silent (AIFF, big-endian samples)
    let frames = 4800u32;
    let mut b = b"FORM".to_vec();
    b.extend((4 + 26 + 16 + frames * 4).to_be_bytes());
    b.extend(b"AIFFCOMM");
    b.extend(18u32.to_be_bytes());
    b.extend(2u16.to_be_bytes());
    b.extend(frames.to_be_bytes());
    b.extend(16u16.to_be_bytes());
    b.extend([0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]); // 48000 as an 80-bit extended float
    b.extend(b"SSND");
    b.extend((8 + frames * 4).to_be_bytes());
    b.extend([0; 8]);
    for i in 0..frames {
        b.extend(((i as i16) * 4).to_be_bytes());
        b.extend(0i16.to_be_bytes());
    }
    let src = crate::open_bytes("tone.aif", b.into()).unwrap();
    assert!((src.info().duration.seconds() - 0.1).abs() < 1e-3, "{}", src.info().duration.seconds());
    let a = src.audio(0, 4800, 48_000).unwrap();
    assert_eq!(a.channels.len(), 2);
    assert!((a.channels[0][1000] - 4000.0 / 32768.0).abs() < 1e-4, "{}", a.channels[0][1000]);
    assert_eq!(a.channels[1][1000], 0.0);
}

#[test]
fn seek_backwards_and_forwards_mjpeg() {
    let Some(b) = fixture("counter_mjpeg.mov", &["-f", "lavfi", "-i", "testsrc2=s=160x120:r=25:d=3", "-c:v", "mjpeg"]) else { return };
    let src = crate::open_bytes("counter_mjpeg.mov", b).unwrap();
    let rate = src.info().frame_rate();
    let a = src.video_frame(FrameRequest::full(rate.tick_of(60))).unwrap();
    let b = src.video_frame(FrameRequest::full(rate.tick_of(10))).unwrap();
    let c = src.video_frame(FrameRequest::full(rate.tick_of(60))).unwrap();
    assert_eq!(a.to_rgba8(), c.to_rgba8());
    assert_ne!(a.to_rgba8(), b.to_rgba8());
}

#[test]
fn h264_mp4_decodes_and_seeks() {
    let Some(b) = fixture(
        "mandel_h264.mp4",
        &["-f", "lavfi", "-i", "mandelbrot=s=640x360:r=25", "-t", "4", "-c:v", "libx264", "-preset", "fast", "-bf", "3", "-g", "25", "-pix_fmt", "yuv420p"],
    ) else {
        return;
    };
    let src = crate::open_bytes("mandel_h264.mp4", b).unwrap();
    assert!(src.info().video.as_ref().unwrap().codec.contains("H.264"));
    let rate = src.info().frame_rate();
    let late = src.video_frame(FrameRequest::full(rate.tick_of(70))).unwrap();
    assert_eq!((late.width, late.height), (640, 360));
    let early = src.video_frame(FrameRequest::full(rate.tick_of(3))).unwrap();
    let again = src.video_frame(FrameRequest::full(rate.tick_of(70))).unwrap();
    assert_eq!(late.to_rgba8(), again.to_rgba8(), "random access is deterministic");
    assert_ne!(late.to_rgba8(), early.to_rgba8());
    // sequential access after a seek
    for f in 71..90 {
        src.video_frame(FrameRequest::full(rate.tick_of(f))).unwrap();
    }
}

#[test]
fn prores_mov_decodes() {
    let Some(b) = fixture("bars_prores.mov", &["-f", "lavfi", "-i", "smptehdbars=s=640x360:r=24:d=1", "-c:v", "prores_ks", "-profile:v", "3"]) else { return };
    let src = crate::open_bytes("bars_prores.mov", b).unwrap();
    assert!(src.info().video.as_ref().unwrap().codec.contains("ProRes"));
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 2))).unwrap();
    assert!(f.format_label().contains("4:2:2"));
    let px = f.to_rgba8();
    // leftmost bars area is 40% grey
    let c = &px[(100 * 640 + 20) * 4..][..3];
    assert!((c[0] as i32 - 104).abs() < 6, "{c:?}");
}

#[test]
fn dnxhd_and_dnxhr_movs_decode() {
    for (name, args, codec, fmt) in [
        ("bars_dnxhr_hq.mov", &["-c:v", "dnxhd", "-profile:v", "dnxhr_hq", "-pix_fmt", "yuv422p"][..], "DNxHR HQ", "4:2:2"),
        ("bars_dnxhr_hqx.mov", &["-c:v", "dnxhd", "-profile:v", "dnxhr_hqx", "-pix_fmt", "yuv422p10le"][..], "DNxHR HQX", "4:2:2"),
        ("bars_dnxhd_1251.mov", &["-c:v", "dnxhd", "-b:v", "90M", "-pix_fmt", "yuv422p"][..], "CID 1251", "4:2:2"),
    ] {
        let mut a = vec!["-f", "lavfi", "-i", if name.contains("1251") { "smptehdbars=s=1280x720:r=50:d=0.2" } else { "smptehdbars=s=640x360:r=24:d=0.5" }];
        a.extend_from_slice(args);
        let Some(b) = fixture(name, &a) else { return };
        let src = crate::open_bytes(name, b).unwrap();
        let info = src.info().video.clone().unwrap();
        assert!(info.codec.contains(codec), "{}", info.codec);
        let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 10))).unwrap();
        assert!(f.format_label().contains(fmt), "{}", f.format_label());
        let w = f.width as usize;
        let px = f.to_rgba8();
        // leftmost bars area is 40% grey
        let c = &px[(100 * w + 20) * 4..][..3];
        assert!((c[0] as i32 - 104).abs() < 6, "{name}: {c:?}");
    }
}

/// Solid-colour Matroska fixtures: decoded frames must match the colour, audio must be a 1 kHz tone.
fn check_mkv(name: &str, vcodec: &[&str], acodec: &[&str]) {
    let mut args: Vec<&str> =
        vec!["-f", "lavfi", "-i", "color=c=0x3060c0:s=320x240:r=25:d=2", "-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000:d=2"];
    args.extend_from_slice(vcodec);
    args.extend_from_slice(acodec);
    let Some(b) = fixture(name, &args) else { return };
    let src = crate::open_bytes(name, b).expect("open");
    let info = src.info();
    assert_eq!(info.container, "Matroska");
    let v = info.video.as_ref().expect("video");
    assert_eq!((v.width, v.height), (320, 240));
    assert_eq!(v.frame_rate.num as f64 / v.frame_rate.den as f64, 25.0);
    let d = info.duration.0 as f64 / TICKS_PER_SECOND as f64;
    assert!((d - 2.0).abs() < 0.1, "duration {d}");
    for secs in [0.0, 1.24, 0.4] {
        let f = src.video_frame(FrameRequest { time: Tick((secs * TICKS_PER_SECOND as f64) as i64), scale: 1.0 }).expect("frame");
        let rgba = f.to_rgba8();
        let px = &rgba[(120 * 320 + 160) * 4..][..3];
        for (got, want) in px.iter().zip([0x30u8, 0x60, 0xc0]) {
            assert!((*got as i32 - want as i32).abs() <= 6, "{name} at {secs}s: {px:?}");
        }
    }
    let a = src.audio(24_000, 4800, 48_000).expect("audio");
    let peak = a.channels[0].iter().fold(0f32, |m, s| m.max(s.abs()));
    assert!(peak > 0.05 && peak < 1.0, "{name}: audio peak {peak}");
}

#[test]
fn matroska_h264_aac() {
    check_mkv("blue_h264_aac.mkv", &["-c:v", "libx264", "-bf", "2", "-pix_fmt", "yuv420p"], &["-c:a", "aac"]);
}

#[test]
fn matroska_hevc_flac() {
    check_mkv("blue_hevc_flac.mkv", &["-c:v", "libx265", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p"], &["-c:a", "flac"]);
}

#[test]
fn matroska_prores_pcm() {
    check_mkv("blue_prores_pcm.mkv", &["-c:v", "prores_ks", "-profile:v", "2"], &["-c:a", "pcm_s16le"]);
}

/// Path of a fixture under `target/fixtures/codecs/`, generated with ffmpeg when missing
/// (`None` when ffmpeg or the encoder is unavailable).
fn fixture_path(name: &str, args: &[&str]) -> Option<PathBuf> {
    fixture(name, args)?;
    Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/codecs").join(name))
}

/// ffmpeg's decode of `src` as raw planar video (the oracle).
fn reference_yuv(src: &std::path::Path, pix_fmt: &str) -> Option<Vec<u8>> {
    let name = format!("{}.{pix_fmt}.yuv", src.file_name()?.to_str()?);
    let path = src.to_str()?;
    let b = fixture(&name, &["-i", path, "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", pix_fmt])?;
    Some(b.to_vec())
}

/// Planes of a decoded YUV frame as little-endian bytes (ffmpeg rawvideo layout).
fn yuv_bytes(f: &assembly_frame::VideoFrame) -> Vec<u8> {
    match &f.data {
        assembly_frame::PixelData::Yuv8 { planes, .. } => planes.iter().flat_map(|p| p.iter().copied()).collect(),
        assembly_frame::PixelData::Yuv16 { planes, .. } => planes.iter().flat_map(|p| p.iter().flat_map(|s| s.to_le_bytes())).collect(),
        _ => panic!("not a YUV frame: {}", f.format_label()),
    }
}

/// Random access into a VP9 file: frames requested out of order (seeks back and forth across key
/// frames, then sequential playback) are sample-exact against ffmpeg's decode.
fn check_vp9_seeks(name: &str, container: &str, pix_fmt: &str, extra: &[&str], frames: usize) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/codecs");
    let log = dir.join(format!("{name}.passlog")).to_string_lossy().into_owned();
    let mut args = vec!["-f", "lavfi", "-i", "testsrc2=s=352x288:r=25,noise=alls=8:allf=t", "-frames:v"];
    let n = frames.to_string();
    args.push(&n);
    args.extend_from_slice(&["-c:v", "libvpx-vp9", "-pix_fmt", pix_fmt, "-g", "25", "-b:v", "600k"]);
    args.extend_from_slice(extra);
    if extra.contains(&"-auto-alt-ref") {
        // libvpx only uses alternate reference frames in two-pass mode: run the first pass.
        let Some(ff) = ffmpeg() else { return };
        if !dir.join(name).exists() {
            let _ = std::fs::create_dir_all(&dir);
            let ok = Command::new(ff).args(["-y", "-v", "error"]).args(&args).args(["-pass", "1", "-passlogfile"]).arg(&log).args(["-f", "null", "-"]).status();
            if !ok.is_ok_and(|s| s.success()) {
                eprintln!("first pass for {name} failed; skipping");
                return;
            }
        }
        args.extend_from_slice(&["-pass", "2", "-passlogfile"]);
        args.push(&log);
    }
    let Some(path) = fixture_path(name, &args) else { return };
    let Some(reference) = reference_yuv(&path, pix_fmt) else { return };
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = crate::open_bytes(name, bytes).unwrap();
    let info = src.info().clone();
    assert_eq!(info.container, container);
    let v = info.video.as_ref().unwrap();
    assert!(v.codec.contains("VP9"), "{}", v.codec);
    assert_eq!((v.width, v.height), (352, 288));
    let frame_len = reference.len() / frames;
    let rate = info.frame_rate();
    let order: Vec<usize> = [frames - 3, 3, 40, 26, 24, frames - 1, 0, 12].into_iter().chain(30..45).filter(|&k| k < frames).collect();
    for k in order {
        let f = src.video_frame(FrameRequest::full(rate.tick_of(k as i64))).unwrap();
        assert_eq!((f.width, f.height), (352, 288));
        let got = yuv_bytes(&f);
        assert!(got == reference[k * frame_len..(k + 1) * frame_len], "{name}: frame {k} differs from ffmpeg");
    }
}

/// AV1 (libsvtav1) in MP4 / WebM: random access is sample-exact against libdav1d. `keyint`
/// "1" is all-intra; larger values give hierarchical inter GOPs (hidden ALTREFs, shown-existing
/// frames), so seeks decode forward from the previous key frame.
fn check_av1_seeks(name: &str, container: &str, pix_fmt: &str, frames: usize, keyint: &str) {
    let params = format!("keyint={keyint}");
    let n = frames.to_string();
    let args = [
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=320x240:r=25,noise=alls=8:allf=t",
        "-frames:v",
        &n,
        "-c:v",
        "libsvtav1",
        "-pix_fmt",
        pix_fmt,
        "-preset",
        "8",
        "-crf",
        "40",
        "-svtav1-params",
        &params,
    ];
    let Some(path) = fixture_path(name, &args) else { return };
    let ref_name = format!("{name}.{pix_fmt}.yuv");
    let p = path.to_str().unwrap();
    let Some(reference) = fixture(&ref_name, &["-c:v", "libdav1d", "-i", p, "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", pix_fmt]) else { return };
    let bytes: Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let src = crate::open_bytes(name, bytes).unwrap();
    let info = src.info().clone();
    assert_eq!(info.container, container);
    let v = info.video.as_ref().unwrap();
    assert!(v.codec.contains("AV1"), "{}", v.codec);
    assert_eq!((v.width, v.height), (320, 240));
    let frame_len = reference.len() / frames;
    let rate = info.frame_rate();
    for k in [frames - 1, 2, 7, 0, 5, 6, 3, frames / 2 + 1, frames - 2] {
        let f = src.video_frame(FrameRequest::full(rate.tick_of(k as i64))).unwrap();
        assert_eq!((f.width, f.height), (320, 240));
        assert!(yuv_bytes(&f) == reference[k * frame_len..(k + 1) * frame_len], "{name}: frame {k} differs from libdav1d");
    }
}

#[test]
fn mp4_av1_intra_seeks_bit_exact() {
    check_av1_seeks("noise_av1_intra.mp4", "MPEG-4", "yuv420p", 10, "1");
}

#[test]
fn mp4_av1_inter_gop_seeks_bit_exact() {
    check_av1_seeks("noise_av1_gop16.mp4", "MPEG-4", "yuv420p", 40, "16");
}

#[test]
fn webm_av1_inter_gop_10bit_seeks_bit_exact() {
    check_av1_seeks("noise_av1_gop16_10bit.webm", "WebM", "yuv420p10le", 24, "16");
}

#[test]
fn webm_av1_intra_10bit_seeks_bit_exact() {
    check_av1_seeks("noise_av1_intra_10bit.webm", "WebM", "yuv420p10le", 10, "1");
}

#[test]
fn webm_vp9_seeks_bit_exact() {
    check_vp9_seeks("noise_vp9.webm", "WebM", "yuv420p", &["-deadline", "realtime", "-speed", "8"], 60);
}

#[test]
fn webm_vp9_altref_superframes_seek_bit_exact() {
    // Good-quality encode with alternate reference frames: hidden frames packed into superframes.
    check_vp9_seeks("noise_vp9_altref.webm", "WebM", "yuv420p", &["-speed", "4", "-auto-alt-ref", "1", "-lag-in-frames", "16"], 60);
}

#[test]
fn mp4_vp9_10bit_seeks_bit_exact() {
    check_vp9_seeks("noise_vp9_10bit.mp4", "MPEG-4", "yuv420p10le", &["-profile:v", "2", "-deadline", "realtime", "-speed", "8"], 50);
}

#[test]
fn mkv_vp9_444_12bit_seeks_bit_exact() {
    check_vp9_seeks("noise_vp9_444_12bit.mkv", "Matroska", "yuv444p12le", &["-profile:v", "3", "-deadline", "realtime", "-speed", "8"], 30);
}

#[test]
fn mkv_vp9_422_seeks_bit_exact() {
    check_vp9_seeks("noise_vp9_422.mkv", "Matroska", "yuv422p", &["-profile:v", "1", "-deadline", "realtime", "-speed", "8"], 30);
}

/// Every sample flagged as sync (as in an MP4 without `stss`): the GOP cache must still start
/// decoding at a real VP9 key frame.
#[test]
fn vp9_random_access_ignores_bogus_sync_flags() {
    use crate::gop::{GopCache, VideoSamples};
    let Some(path) = fixture_path(
        "noise_vp9_g20.ivf",
        &["-f", "lavfi", "-i", "testsrc2=s=176x144:r=25", "-frames:v", "50", "-c:v", "libvpx-vp9", "-g", "20", "-deadline", "realtime", "-speed", "8"],
    ) else {
        return;
    };
    let Some(reference) = reference_yuv(&path, "yuv420p") else { return };
    let data = std::fs::read(&path).unwrap();
    let mut chunks = Vec::new();
    let mut p = 32;
    while p + 12 <= data.len() {
        let sz = u32::from_le_bytes(data[p..p + 4].try_into().unwrap()) as usize;
        chunks.push(data[p + 12..p + 12 + sz].to_vec());
        p += 12 + sz;
    }
    struct AllSync(Vec<Vec<u8>>);
    impl VideoSamples for AllSync {
        fn count(&self) -> usize {
            self.0.len()
        }
        fn pts(&self, i: usize) -> i64 {
            i as i64
        }
        fn sync_before(&self, i: usize) -> usize {
            i
        }
        fn sample_at(&self, t: i64) -> Option<usize> {
            (t >= 0 && (t as usize) < self.0.len()).then_some(t as usize)
        }
        fn read(&self, i: usize) -> crate::Result<Vec<u8>> {
            Ok(self.0[i].clone())
        }
        fn make_decoder(&self) -> crate::Result<Box<dyn crate::VideoDecoder>> {
            Ok(Box::new(crate::video::Vp9Decoder::new(None)))
        }
    }
    let s = AllSync(chunks);
    let cache = GopCache::new(None);
    let frame_len = 176 * 144 * 3 / 2;
    for k in [37usize, 5, 49, 21, 20, 19] {
        let f = cache.frame(&s, k as i64).unwrap();
        assert!(yuv_bytes(&f) == reference[k * frame_len..(k + 1) * frame_len], "frame {k} differs from ffmpeg");
    }
}

/// VP9 RGB (profile 1, colour space sRGB; planes G, B, R) decodes to RGBA in the right order.
#[test]
fn mkv_vp9_rgb() {
    let Some(b) = fixture(
        "orange_vp9_gbrp.mkv",
        &["-f", "lavfi", "-i", "color=c=0xe08020:s=128x96:r=25:d=0.4", "-c:v", "libvpx-vp9", "-pix_fmt", "gbrp", "-deadline", "realtime", "-lossless", "1"],
    ) else {
        return;
    };
    let src = crate::open_bytes("orange_vp9_gbrp.mkv", b).unwrap();
    let f = src.video_frame(FrameRequest::full(Tick(TICKS_PER_SECOND / 5))).unwrap();
    let px = f.to_rgba8();
    let c = &px[(48 * 128 + 64) * 4..][..3];
    // (the lavfi colour source is converted to RGB by ffmpeg, which rounds by a level)
    for (got, want) in c.iter().zip([0xe0u8, 0x80, 0x20]) {
        assert!((*got as i32 - want as i32).abs() <= 2, "{c:?}");
    }
}

/// ffmpeg + libopus decode of a container fixture (pre-skip / codec delay / edit list applied) as
/// interleaved f32 at 48 kHz: the reference for our Opus path.
fn opus_reference(name: &str) -> Option<Vec<f32>> {
    let ff = ffmpeg()?;
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/codecs");
    let out = dir.join(format!("{name}.ref.f32"));
    let st = Command::new(ff)
        .args(["-y", "-v", "error", "-c:a", "libopus", "-i"])
        .arg(dir.join(name))
        .args(["-f", "f32le", "-ar", "48000"])
        .arg(&out)
        .status()
        .ok()?;
    if !st.success() {
        return None;
    }
    Some(std::fs::read(out).ok()?.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn snr_db(reference: &[f32], test: &[f32]) -> f64 {
    let (mut s, mut e) = (0f64, 0f64);
    for (r, t) in reference.iter().zip(test) {
        s += (*r as f64).powi(2);
        e += (*r as f64 - *t as f64).powi(2);
    }
    if e == 0.0 { 200.0 } else { 10.0 * (s.max(1e-20) / e).log10() }
}

/// Interleaves `frames` of `src.audio` from `start` (48 kHz).
fn read_interleaved(src: &assembly_media::SharedSource, start: i64, frames: usize) -> Vec<f32> {
    let a = src.audio(start, frames, 48_000).expect("audio");
    let ch = a.channels.len();
    let mut v = vec![0f32; frames * ch];
    for (c, chan) in a.channels.iter().enumerate() {
        for (i, s) in chan.iter().enumerate() {
            v[i * ch + c] = *s;
        }
    }
    v
}

/// Opus in a container: metadata, sample-exact alignment (pre-skip honoured) against libopus for a
/// sequential read, and the same samples after random access (pre-roll).
fn check_opus(name: &str, channels: usize, expr: &str, extra: &[&str], container: &str) {
    let mut args: Vec<&str> = vec!["-f", "lavfi", "-i", expr, "-t", "3", "-c:a", "libopus"];
    args.extend_from_slice(extra);
    let Some(b) = fixture(name, &args) else { return };
    let Some(reference) = opus_reference(name) else {
        eprintln!("libopus decoder unavailable; skipping {name}");
        return;
    };
    let src = crate::open_bytes(name, b).expect("open");
    let info = src.info().clone();
    assert_eq!(info.container, container);
    let a = info.audio.as_ref().expect("audio");
    assert_eq!((a.codec.as_str(), a.sample_rate, a.channels as usize), ("Opus", 48_000, channels));
    let d = info.duration.seconds();
    assert!((d - 3.0).abs() < 0.03, "{name}: duration {d}");
    let total = reference.len() / channels;
    assert!((total as i64 - 144_000).abs() < 960, "{name}: reference length {total}");

    // Sequential read in 100 ms blocks.
    let mut ours = Vec::with_capacity(reference.len());
    let mut pos = 0;
    while pos < total {
        let n = 4800.min(total - pos);
        ours.extend(read_interleaved(&src, pos as i64, n));
        pos += n;
    }
    let snr = snr_db(&reference, &ours);
    eprintln!("{name}: sequential SNR vs libopus {snr:.1} dB");
    assert!(snr > 40.0, "{name}: sequential SNR {snr:.1} dB");

    // Random access on a fresh source (cold decoder): 100 ms at 1.7 s, then back to 0.5 s.
    let src = crate::open_bytes(name, fixture(name, &args).expect("fixture")).expect("open");
    for start in [81_600usize, 24_000] {
        let got = read_interleaved(&src, start as i64, 4800);
        let want = &reference[start * channels..(start + 4800) * channels];
        let snr = snr_db(want, &got);
        eprintln!("{name}: random access at {start}: SNR {snr:.1} dB");
        assert!(snr > 40.0, "{name}: random access at {start}: SNR {snr:.1} dB");
    }
}

#[test]
fn opus_webm_stereo() {
    check_opus(
        "tones_opus.webm",
        2,
        "aevalsrc=0.4*sin(2*PI*440*t)+0.1*sin(2*PI*5000*t)|0.3*sin(2*PI*660*t)+0.1*sin(2*PI*3100*t):s=48000",
        &["-b:a", "128k"],
        "WebM",
    );
}

#[test]
fn opus_mkv_mono_speechlike_16k() {
    // Low bitrate VoIP mode exercises SILK/hybrid; the input rate is 16 kHz but Opus still outputs 48 kHz.
    check_opus("tones_opus_voip.mkv", 1, "aevalsrc=0.4*sin(2*PI*220*t)*(0.6+0.4*sin(2*PI*3*t)):s=16000", &["-b:a", "16k", "-application", "voip"], "Matroska");
}

#[test]
fn opus_mkv_surround_51() {
    check_opus(
        "tones_opus_51.mkv",
        6,
        "aevalsrc=0.3*sin(2*PI*300*t)|0.3*sin(2*PI*400*t)|0.3*sin(2*PI*500*t)|0.3*sin(2*PI*60*t)|0.3*sin(2*PI*700*t)|0.3*sin(2*PI*800*t):s=48000:c=5.1",
        &["-b:a", "256k"],
        "Matroska",
    );
}

#[test]
fn opus_mp4_stereo() {
    check_opus(
        "tones_opus.mp4",
        2,
        "aevalsrc=0.4*sin(2*PI*440*t)+0.1*sin(2*PI*5000*t)|0.3*sin(2*PI*660*t)+0.1*sin(2*PI*3100*t):s=48000",
        &["-b:a", "128k"],
        "MPEG-4",
    );
}

const SURROUND_TONES: [f64; 6] = [300.0, 400.0, 500.0, 60.0, 700.0, 800.0];
const SURROUND_SRC: &str =
    "aevalsrc=0.3*sin(2*PI*300*t)|0.3*sin(2*PI*400*t)|0.3*sin(2*PI*500*t)|0.3*sin(2*PI*60*t)|0.3*sin(2*PI*700*t)|0.3*sin(2*PI*800*t):s=48000:c=5.1";

/// The tone (index into `SURROUND_TONES`) loudest in each channel of 0.5 s read at 1 s.
fn surround_tones(src: &assembly_media::SharedSource) -> Vec<usize> {
    let a = src.audio(48_000, 24_000, 48_000).expect("audio");
    a.channels
        .iter()
        .map(|c| {
            let power = |f: f64| {
                let w = 2.0 * std::f64::consts::PI * f / 48_000.0;
                let (re, im) =
                    c.iter().enumerate().fold((0.0, 0.0), |(r, i), (n, &x)| (r + x as f64 * (w * n as f64).cos(), i + x as f64 * (w * n as f64).sin()));
                re * re + im * im
            };
            (0..6).max_by(|&a, &b| power(SURROUND_TONES[a]).total_cmp(&power(SURROUND_TONES[b]))).unwrap_or(0)
        })
        .collect()
}

/// AAC 5.1 comes out in WAV order (L R C LFE Ls Rs): it used to come out in AAC element order
/// (C L R Ls Rs LFE), so the centre (dialogue) played on the left.
#[test]
fn aac_51_channel_order() {
    let Some(b) = fixture("tones_aac_51.m4a", &["-f", "lavfi", "-i", SURROUND_SRC, "-t", "2", "-c:a", "aac", "-b:a", "384k"]) else { return };
    let src = crate::open_bytes("tones_aac_51.m4a", b).unwrap();
    assert_eq!(surround_tones(&src), vec![0, 1, 2, 3, 4, 5]);
}

/// Raw AC-3 and E-AC-3 files open as audio (they were "unrecognised format").
#[test]
fn ac3_and_eac3_files_open() {
    for (name, codec, label) in [("tones_51.ac3", "ac3", "AC-3"), ("tones_51.eac3", "eac3", "E-AC-3")] {
        let Some(b) = fixture(name, &["-f", "lavfi", "-i", SURROUND_SRC, "-t", "2", "-c:a", codec, "-b:a", "384k", "-f", codec]) else { return };
        let src = crate::open_bytes(name, b).unwrap();
        let a = src.info().audio.clone().unwrap();
        assert_eq!((a.codec.as_str(), a.channels, a.sample_rate), (label, 6, 48_000), "{name}");
        assert!((src.info().duration.seconds() - 2.0).abs() < 0.05, "{name}: {}", src.info().duration.seconds());
        assert_eq!(surround_tones(&src), vec![0, 1, 2, 3, 4, 5], "{name}");
    }
}

/// E-AC-3 (Dolby Digital Plus) inside MP4, Matroska and MPEG-TS plays (it was "unsupported audio";
/// only the raw elementary stream decoded).
#[test]
fn eac3_in_containers() {
    for (name, fmt) in [("tones_eac3_51.mp4", "mp4"), ("tones_eac3_51.mkv", "matroska"), ("tones_eac3_51.ts", "mpegts")] {
        let Some(b) = fixture(name, &["-f", "lavfi", "-i", SURROUND_SRC, "-t", "2", "-c:a", "eac3", "-b:a", "384k", "-f", fmt]) else { return };
        let src = crate::open_bytes(name, b).unwrap();
        let a = src.info().audio.clone().unwrap();
        assert_eq!((a.channels, a.sample_rate), (6, 48_000), "{name}: {}", a.codec);
        assert!(!a.codec.contains("unsupported"), "{name}: {}", a.codec);
        assert!((src.info().duration.seconds() - 2.0).abs() < 0.1, "{name}: {}", src.info().duration.seconds());
        assert_eq!(surround_tones(&src), vec![0, 1, 2, 3, 4, 5], "{name}");
    }
}

/// AVI (H.264 + MP3, Motion JPEG + PCM) opens, shows the right frames and plays its audio.
#[test]
fn avi_h264_and_mjpeg() {
    let src_args = |codec: &'static [&'static str], audio: &'static [&'static str]| -> Vec<&'static str> {
        let mut a = vec!["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25:d=2", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:d=2"];
        a.extend_from_slice(codec);
        a.extend_from_slice(audio);
        a
    };
    for (name, codec, audio) in [
        ("t_h264.avi", &["-c:v", "libx264", "-bf", "2", "-g", "12", "-pix_fmt", "yuv420p"][..], &["-c:a", "libmp3lame"][..]),
        ("t_mjpeg.avi", &["-c:v", "mjpeg", "-q:v", "3"][..], &["-c:a", "pcm_s16le"][..]),
    ] {
        let Some(b) = fixture(name, &src_args(codec, audio)) else { return };
        let src = crate::open_bytes(name, b).unwrap();
        let v = src.info().video.clone().unwrap();
        assert_eq!((v.width, v.height, v.frame_rate), (320, 240, assembly_time::FrameRate::FPS_25), "{name}");
        assert!((src.info().duration.seconds() - 2.0).abs() < 0.05, "{name}");
        // each frame against ffmpeg's decode of the same frame (scrambled order: every one a seek)
        let Some(ff) = ffmpeg() else { return };
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/codecs").join(name);
        let psnr_vs = |ours: &[u8], j: usize| {
            let o = Command::new(ff)
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-vf", &format!("select=eq(n\\,{j}),scale=in_range=auto:in_color_matrix=auto,format=rgb24"), "-frames:v", "1", "-f", "rawvideo", "-"])
                .output()
                .unwrap();
            assert_eq!(o.stdout.len(), ours.len(), "{name}: frame size");
            let mse = ours.iter().zip(&o.stdout).map(|(&a, &b)| (a as f64 - b as f64).powi(2)).sum::<f64>() / ours.len().max(1) as f64;
            10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10()
        };
        for k in [37usize, 3, 20, 48, 11] {
            let f = src.video_frame(FrameRequest::full(assembly_time::FrameRate::FPS_25.tick_of(k as i64))).unwrap();
            let ours: Vec<u8> = f.to_rgba8().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            // the right frame (clearly closer than its neighbours) at a sane quality (chroma
            // upsampling differs between JPEG decoders, so not bit-exact)
            let (p, before, after) = (psnr_vs(&ours, k), psnr_vs(&ours, k - 1), psnr_vs(&ours, k + 1));
            assert!(p > 25.0 && p > before + 2.0 && p > after + 2.0, "{name} frame {k}: PSNR {p:.1} (neighbours {before:.1} / {after:.1})");
        }
        let a = src.audio(24_000, 4800, 48_000).unwrap();
        assert!(a.peaks()[0] > 0.1, "{name}: audio {:?}", a.peaks());
    }
}

const STEREO_SRC: &str = "aevalsrc=0.3*sin(2*PI*440*t)|0.3*sin(2*PI*1000*t):s=48000:c=stereo";

/// Per channel: is 440 Hz (0) or 1000 Hz (1) louder in 0.5 s read at 1 s (48 kHz).
fn stereo_tones(src: &assembly_media::SharedSource) -> Vec<usize> {
    let a = src.audio(48_000, 24_000, 48_000).expect("audio");
    let power = |c: &[f32], f: f64| {
        let w = 2.0 * std::f64::consts::PI * f / 48_000.0;
        let (re, im) = c.iter().enumerate().fold((0.0, 0.0), |(r, i), (n, &x)| (r + x as f64 * (w * n as f64).cos(), i + x as f64 * (w * n as f64).sin()));
        re * re + im * im
    };
    a.channels.iter().map(|c| usize::from(power(c, 1000.0) > power(c, 440.0))).collect()
}

/// A raw ADTS `.aac` file opens and plays (it was "unrecognised format").
#[test]
fn raw_adts_aac_file() {
    let Some(b) = fixture("tones.aac", &["-f", "lavfi", "-i", STEREO_SRC, "-t", "2", "-c:a", "aac", "-b:a", "128k", "-f", "adts"]) else { return };
    let src = crate::open_bytes("tones.aac", b).unwrap();
    let a = src.info().audio.clone().unwrap();
    assert_eq!((a.codec.as_str(), a.channels, a.sample_rate), ("AAC", 2, 48_000));
    assert!((src.info().duration.seconds() - 2.0).abs() < 0.1, "{}", src.info().duration.seconds());
    assert_eq!(stereo_tones(&src), vec![0, 1]);
}

/// HE-AAC v1 (SBR) and v2 (SBR + PS) play at the right speed and pitch. Only the AAC-LC core is
/// decoded (half rate, so content above ~12 kHz is missing, and v2 comes out mono): this guards
/// against the core being played as if it were full rate (double speed / octave up). Needs the
/// AudioToolbox encoder (macOS ffmpeg); skipped elsewhere.
#[test]
fn he_aac_core_timing() {
    for (name, profile, rate, ch) in [("tones_he1.m4a", "4", "64k", 2usize), ("tones_he2.m4a", "28", "32k", 1)] {
        let Some(b) = fixture(name, &["-f", "lavfi", "-i", STEREO_SRC, "-t", "2", "-c:a", "aac_at", "-profile:a", profile, "-b:a", rate]) else { return };
        let src = crate::open_bytes(name, b).unwrap();
        let a = src.info().audio.clone().unwrap();
        assert_eq!((a.channels as usize, a.sample_rate), (ch, 24_000), "{name}");
        assert!((src.info().duration.seconds() - 2.0).abs() < 0.15, "{name}: {}", src.info().duration.seconds());
        let tones = stereo_tones(&src);
        if ch == 2 {
            assert_eq!(tones, vec![0, 1], "{name}");
        } else {
            // the mono downmix still holds both tones at their true pitch (none at the octave)
            let buf = src.audio(48_000, 24_000, 48_000).unwrap();
            let c = &buf.channels[0];
            let power = |f: f64| {
                let w = 2.0 * std::f64::consts::PI * f / 48_000.0;
                let (re, im) =
                    c.iter().enumerate().fold((0.0, 0.0), |(r, i), (n, &x)| (r + x as f64 * (w * n as f64).cos(), i + x as f64 * (w * n as f64).sin()));
                re * re + im * im
            };
            assert!(power(440.0) > 100.0 * power(880.0) && power(1000.0) > 100.0 * power(2000.0), "{name}");
        }
    }
}

/// `src` (an MP4) rewritten by our own MP4 writer with its video sample entry changed by `edit`.
fn remux_video_entry(src: &[u8], edit: impl FnOnce(&mut assembly_isobmff::SampleEntry)) -> Arc<[u8]> {
    use assembly_isobmff::{Brand, Mp4Writer, TrackConfig, WriteSample, WriterOptions};
    let file = assembly_isobmff::open(src).unwrap();
    let ti_src = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
    let t = &file.tracks[ti_src];
    let mut entry = t.entries[0].clone();
    edit(&mut entry);
    let mut w = Mp4Writer::new(std::io::Cursor::new(Vec::new()), WriterOptions::new(Brand::Mp4)).unwrap();
    let ti = w.add_track(TrackConfig::new(entry, t.timescale)).unwrap();
    for (i, s) in t.samples.iter().enumerate() {
        let data = file.read_sample(src, ti_src, i).unwrap();
        w.write_sample(ti, WriteSample { data: &data, duration: s.duration, composition_offset: (s.pts - s.dts) as i32, is_sync: s.is_sync }).unwrap();
    }
    w.finish().unwrap().into_inner().into()
}

/// `src` (an MP4) rewritten with its video sample entry renamed to `format` and carrying the Dolby
/// Vision record `dv` (no RPU NAL units: the decoders only look at the base layer). `keep_colr`
/// false drops the `colr` box, as some DV muxers do.
fn with_dolby_vision(src: &[u8], format: &[u8; 4], dv: assembly_isobmff::DoviConfig, keep_colr: bool) -> Arc<[u8]> {
    remux_video_entry(src, |entry| {
        entry.format = assembly_isobmff::FourCc(*format);
        let v = entry.video.as_mut().unwrap();
        v.dolby_vision = Some(dv);
        if !keep_colr {
            v.color = None;
        }
    })
}

fn dovi(profile: u8, bl_compat_id: u8) -> assembly_isobmff::DoviConfig {
    assembly_isobmff::DoviConfig { version_major: 1, version_minor: 0, profile, level: 5, rpu_present: true, el_present: false, bl_present: true, bl_compat_id }
}

#[test]
fn dolby_vision_profile_8_decodes_its_base_layer() {
    use assembly_color::{Primaries, Transfer};
    let x265 = ["-c:v", "libx265", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p10le", "-g", "10", "-tag:v", "hvc1"];
    // iPhone-style: hvc1 + dvvC 8.4 + colr (HLG)
    let hlg = [
        &["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25", "-t", "1"][..],
        &x265,
        &["-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc"],
    ]
    .concat();
    // no colour signalled anywhere (bare VUI): the DV config has to say what the base layer is
    let bare = [&["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25", "-t", "1"][..], &x265].concat();
    let (Some(hlg), Some(bare)) = (fixture("dv_base_hlg.mp4", &hlg), fixture("dv_base_bare.mp4", &bare)) else { return };
    let cases = [
        ("hvc1 8.4", with_dolby_vision(&hlg, b"hvc1", dovi(8, 4), true), Transfer::Hlg),
        ("dvh1 8.4 no colr", with_dolby_vision(&bare, b"dvh1", dovi(8, 4), false), Transfer::Hlg),
        ("dvhe 8.1 no colr", with_dolby_vision(&bare, b"dvhe", dovi(8, 1), false), Transfer::Pq),
    ];
    for (name, bytes, transfer) in cases {
        let src = crate::open_bytes("dv.mp4", bytes).unwrap();
        assert_eq!(src.video_unsupported(), None, "{name}");
        let info = src.info().video.clone().unwrap();
        assert!(info.codec.contains("HEVC"), "{name}: {}", info.codec);
        assert_eq!((info.color.transfer, info.color.primaries), (transfer, Primaries::Bt2020), "{name}");
        let f = src.video_frame(FrameRequest::full(info.frame_rate.tick_of(12))).unwrap();
        assert_eq!((f.width, f.height, f.color.transfer), (320, 240, transfer), "{name}");
    }
}

#[test]
fn dolby_vision_profile_5_is_refused_with_a_reason() {
    let args = [
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=320x240:r=25",
        "-t",
        "1",
        "-c:v",
        "libx265",
        "-x265-params",
        "log-level=error",
        "-pix_fmt",
        "yuv420p10le",
        "-tag:v",
        "hvc1",
    ];
    let Some(bare) = fixture("dv_base_bare_p5.mp4", &args) else { return };
    let src = crate::open_bytes("p5.mp4", with_dolby_vision(&bare, b"dvh1", dovi(5, 0), false)).unwrap();
    let why = src.video_unsupported().expect("profile 5 has no viewable base layer");
    assert!(why.contains("Dolby Vision profile 5"), "{why}");
    assert!(src.video_frame(FrameRequest::full(Tick::ZERO)).is_err());
}

/// Uncompressed QuickTime video (2vuy / v210 / raw RGB) is sample-exact against ffmpeg's decode.
#[test]
fn uncompressed_mov_matches_ffmpeg() {
    let src = ["-f", "lavfi", "-i", "testsrc2=s=70x40:r=25", "-t", "0.4"];
    let cases: [(&str, &[&str], &str); 4] = [
        ("unc_2vuy.mov", &["-c:v", "rawvideo", "-pix_fmt", "uyvy422", "-tag:v", "2vuy"], "yuv422p"),
        ("unc_v210.mov", &["-c:v", "v210"], "yuv422p10le"),
        ("unc_rgb24.mov", &["-c:v", "rawvideo", "-pix_fmt", "rgb24", "-tag:v", "raw "], "rgba"),
        ("unc_argb.mov", &["-c:v", "rawvideo", "-pix_fmt", "argb", "-tag:v", "raw "], "rgba"),
    ];
    for (name, enc, pix) in cases {
        let Some(path) = fixture_path(name, &[&src[..], enc].concat()) else { return };
        let Some(reference) = reference_yuv(&path, pix) else { return };
        let s = crate::open_bytes(name, std::fs::read(&path).unwrap().into()).unwrap();
        assert_eq!(s.video_unsupported(), None, "{name}");
        let v = s.info().video.clone().unwrap();
        assert!(v.codec.starts_with("Uncompressed"), "{name}: {}", v.codec);
        let frame_len = reference.len() / 10;
        for k in [7usize, 0, 4] {
            let f = s.video_frame(FrameRequest::full(v.frame_rate.tick_of(k as i64))).unwrap();
            assert_eq!((f.width, f.height), (70, 40), "{name}");
            let got = if pix == "rgba" { f.to_rgba8() } else { yuv_bytes(&f) };
            assert!(got == reference[k * frame_len..(k + 1) * frame_len], "{name}: frame {k} differs from ffmpeg");
        }
    }
}

/// DTS and Dolby TrueHD (no decoder) keep the picture and say plainly why there is no sound. DTS
/// in MP4 used to be read as AAC ("aac: invalid data").
#[test]
fn dts_truehd_clear_failure() {
    for (name, codec, fmt, label) in [
        ("t_dts.mkv", "dca", "matroska", "DTS"),
        ("t_dts.mp4", "dca", "mp4", "DTS"),
        ("t_thd.mkv", "truehd", "matroska", "Dolby TrueHD"),
        ("t_thd.mp4", "truehd", "mp4", "Dolby TrueHD"),
        ("t_dts.m2ts", "dca", "mpegts", "DTS"),
        ("t_thd.m2ts", "truehd", "mpegts", "Dolby TrueHD"),
    ] {
        let mut args = vec![
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:r=25:d=1",
            "-f",
            "lavfi",
            "-i",
            STEREO_SRC,
            "-t",
            "1",
            "-c:v",
            "libx264",
            "-c:a",
            codec,
            "-strict",
            "-2",
        ];
        if name.ends_with(".m2ts") {
            args.extend(["-mpegts_m2ts_mode", "1"]);
        }
        args.extend(["-f", fmt]);
        let Some(b) = fixture(name, &args) else { continue };
        let src = crate::open_bytes(name, b).unwrap();
        assert!(src.info().video.is_some(), "{name}");
        assert!(src.info().audio.as_ref().unwrap().codec.starts_with(label), "{name}: {:?}", src.info().audio);
        let err = src.audio(0, 100, 48_000).unwrap_err().to_string();
        assert!(err.contains(&format!("{label} audio is not supported")), "{name}: {err}");
    }
}

/// `.y4m` (8/10-bit, 4:2:0 / 4:2:2 / 4:4:4, mono) is sample-exact against ffmpeg's decode.
#[test]
fn y4m_matches_ffmpeg() {
    let src = ["-f", "lavfi", "-i", "testsrc2=s=70x40:r=30000/1001", "-t", "0.34"];
    for (name, pix) in
        [("y4m_420.y4m", "yuv420p"), ("y4m_422p10.y4m", "yuv422p10le"), ("y4m_444.y4m", "yuv444p"), ("y4m_420p12.y4m", "yuv420p12le"), ("y4m_mono.y4m", "gray")]
    {
        let Some(path) = fixture_path(name, &[&src[..], &["-pix_fmt", pix, "-strict", "-1"]].concat()) else { return };
        let Some(reference) = reference_yuv(&path, pix) else { return };
        let s = crate::open_bytes(name, std::fs::read(&path).unwrap().into()).unwrap();
        let v = s.info().video.clone().unwrap();
        assert_eq!((v.width, v.height, v.frame_rate), (70, 40, assembly_time::FrameRate::FPS_29_97), "{name}");
        let frame_len = reference.len() / 10;
        for k in [9usize, 0, 5] {
            let f = s.video_frame(FrameRequest::full(v.frame_rate.tick_of(k as i64))).unwrap();
            let mut got = yuv_bytes(&f);
            if pix == "gray" {
                got.truncate(70 * 40);
            }
            assert!(got == reference[k * frame_len..(k + 1) * frame_len], "{name}: frame {k} differs from ffmpeg");
        }
    }
}

/// VP8 has no decoder: the file opens (with its audio) and names the format in the slate reason.
#[test]
fn vp8_webm_is_refused_with_a_reason() {
    let Some(b) = fixture("vp8.webm", &["-f", "lavfi", "-i", "testsrc2=s=64x48:r=25", "-t", "0.2", "-c:v", "libvpx"]) else { return };
    let s = crate::open_bytes("vp8.webm", b).unwrap();
    let why = s.video_unsupported().expect("no VP8 decoder");
    assert!(why.contains("VP8") && why.contains("convert"), "{why}");
}

/// No colr box: the stream's own VUI colour (primaries, transfer, matrix) is what the clip and
/// its frames report, so HDR files don't come out as BT.709.
#[test]
fn stream_vui_colour_without_a_colr_box() {
    use assembly_color::{Matrix, Primaries, Transfer};
    let src = ["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25", "-t", "0.4"];
    let cases: [(&str, Vec<&str>, Transfer); 2] = [
        (
            "vui_hevc_hlg2.mp4",
            [
                &src[..],
                &["-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-x265-params", "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc"],
            ]
            .concat(),
            Transfer::Hlg,
        ),
        (
            "vui_h264_pq2.mp4",
            [&src[..], &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-x264-params", "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc"]].concat(),
            Transfer::Pq,
        ),
    ];
    for (name, args, transfer) in cases {
        let Some(b) = fixture(name, &args) else { return };
        let bytes = remux_video_entry(&b, |e| e.video.as_mut().unwrap().color = None);
        let s = crate::open_bytes(name, bytes).unwrap();
        let c = s.info().video.as_ref().unwrap().color;
        assert_eq!((c.primaries, c.transfer, c.matrix), (Primaries::Bt2020, transfer, Matrix::Bt2020Ncl), "{name}: clip colour");
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        assert_eq!((f.color.primaries, f.color.transfer), (Primaries::Bt2020, transfer), "{name}: frame colour");
    }
}

/// MPEG-2 CRC-32 of a PSI section.
fn crc32_mpeg(b: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &x in b {
        c ^= (x as u32) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 { (c << 1) ^ 0x04C1_1DB7 } else { c << 1 };
        }
    }
    c
}

/// `ts` with a DOVI video stream descriptor (tag 0xB0, `body`) added to the first video ES of
/// every PMT section (one-packet PMTs, as ffmpeg writes them).
fn with_ts_dovi_descriptor(ts: &[u8], body: &[u8]) -> Arc<[u8]> {
    let mut out = ts.to_vec();
    let pmt_pid = 0x1000u16; // ffmpeg's default
    for pk in out.chunks_exact_mut(188) {
        let pid = (((pk[1] & 0x1F) as u16) << 8) | pk[2] as u16;
        if pid != pmt_pid || pk[1] & 0x40 == 0 || pk[3] & 0x20 != 0 {
            continue;
        }
        let sec_at = 5 + pk[4] as usize;
        let sec = &pk[sec_at..];
        let sec_len = (((sec[1] & 0x0F) as usize) << 8) | sec[2] as usize;
        let prog_info = (((sec[10] & 0x0F) as usize) << 8) | sec[11] as usize;
        let es_at = 12 + prog_info;
        let es_info = (((sec[es_at + 3] & 0x0F) as usize) << 8) | sec[es_at + 4] as usize;
        let mut d = vec![0xB0, body.len() as u8];
        d.extend_from_slice(body);
        let mut new = sec[..3 + sec_len - 4].to_vec();
        let ins = es_at + 5 + es_info;
        new.splice(ins..ins, d.iter().copied());
        let (nl, ne) = (sec_len + d.len(), es_info + d.len());
        new[1] = (new[1] & 0xF0) | (nl >> 8) as u8;
        new[2] = nl as u8;
        new[es_at + 3] = (new[es_at + 3] & 0xF0) | (ne >> 8) as u8;
        new[es_at + 4] = ne as u8;
        let crc = crc32_mpeg(&new);
        new.extend_from_slice(&crc.to_be_bytes());
        assert!(sec_at + new.len() <= 188);
        pk[sec_at..sec_at + new.len()].copy_from_slice(&new);
    }
    out.into()
}

/// Dolby Vision in a transport stream: profile 5 (DOVI descriptor in the PMT) gets the clear
/// refusal; profile 8.1 keeps playing.
#[test]
fn dolby_vision_in_mpeg_ts() {
    let args = ["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25", "-t", "0.4", "-c:v", "libx265", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p10le"];
    let Some(ts) = fixture("dv_base.ts", &args) else { return };
    // version 1.0, profile 5 level 6, RPU + BL, compat 0
    let p5 = with_ts_dovi_descriptor(&ts, &[1, 0, 0x0A, 0x35, 0x00]);
    let s = crate::open_bytes("p5.ts", p5).unwrap();
    let why = s.video_unsupported().expect("profile 5 refused");
    assert!(why.contains("Dolby Vision profile 5"), "{why}");
    // profile 8.1 (HDR10 base)
    let p8 = with_ts_dovi_descriptor(&ts, &[1, 0, 0x10, 0x35, 0x10]);
    let s = crate::open_bytes("p8.ts", p8).unwrap();
    assert_eq!(s.video_unsupported(), None);
    s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
}

/// An AVIF still (ffmpeg's libsvtav1) opens as a still through the reader path and the byte path,
/// matching ffmpeg's own decode; damaged files never panic.
#[test]
fn avif_still() {
    let Some(b) = fixture("still.avif", &["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=1", "-frames:v", "1", "-c:v", "libsvtav1", "-pix_fmt", "yuv420p"])
    else {
        return;
    };
    let reader: assembly_media::SharedReader = Arc::new(assembly_media::reader::MemReader(b.clone()));
    for s in [
        crate::open_bytes("photo.avif", b.clone()).unwrap(),
        assembly_media::reader::open_reader("photo.avif", reader, &crate::reader_openers(), &crate::openers()).unwrap(),
    ] {
        assert_eq!(s.info().kind, assembly_media::MediaKind::Still);
        let v = s.info().video.as_ref().unwrap();
        assert_eq!((v.width, v.height, v.codec.as_str()), (64, 48, "AVIF"));
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        assert_eq!((f.width, f.height), (64, 48));
    }
    let ours = crate::open_bytes("photo.avif", b.clone()).unwrap().video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/codecs");
    let out = Command::new(ffmpeg().unwrap())
        .args(["-v", "error", "-i"])
        .arg(dir.join("still.avif"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()
        .unwrap();
    if out.status.success() && out.stdout.len() == ours.len() {
        let worst = ours.iter().zip(&out.stdout).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 8, "differs from ffmpeg by {worst}");
    }
    for cut in (0..b.len()).step_by(7) {
        let _ = crate::open_bytes("photo.avif", b[..cut].into());
    }
}

/// H.264 4:4:4 (what ffmpeg makes from RGB sources; some screen recorders' lossless setting) has no decoder here: it
/// says so when the file opens (the unsupported slate and import warning) instead of decoding to black frames.
#[test]
fn h264_444_is_unsupported_up_front() {
    let Some(b) =
        fixture("h264_444.mp4", &["-f", "lavfi", "-i", "testsrc=size=320x180:rate=30", "-t", "1", "-c:v", "libx264", "-pix_fmt", "yuv444p", "-f", "mp4"])
    else {
        return;
    };
    let src = crate::open_bytes("h264_444.mp4", b).unwrap();
    let why = src.video_unsupported().expect("4:4:4 H.264 is refused when opened");
    assert!(why.contains("chroma_format_idc 3"), "{why}");
    let Some(b) =
        fixture("h264_420.mp4", &["-f", "lavfi", "-i", "testsrc=size=320x180:rate=30", "-t", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-f", "mp4"])
    else {
        return;
    };
    assert_eq!(crate::open_bytes("h264_420.mp4", b).unwrap().video_unsupported(), None, "4:2:0 still opens");
    let Some(b) = fixture(
        "hevc_444.mp4",
        &["-f", "lavfi", "-i", "testsrc=size=320x180:rate=30", "-t", "1", "-c:v", "libx265", "-pix_fmt", "yuv444p", "-tag:v", "hvc1", "-f", "mp4"],
    ) else {
        return;
    };
    let why = crate::open_bytes("hevc_444.mp4", b).unwrap().video_unsupported().expect("4:4:4 HEVC is refused when opened");
    assert!(why.contains("HEVC") && why.contains("chroma_format_idc 3"), "{why}");
}
