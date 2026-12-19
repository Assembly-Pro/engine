//! Image sequences and Broadcast WAV against ffmpeg: ffmpeg writes numbered stills (PNG, JPEG,
//! TIFF, BMP, WebP when available) and BWF files; the sequence frames must equal ffmpeg's decode of
//! the same image2 sequence (lossless formats exactly, JPEG within a few levels), and the BWF
//! TimeReference must give the start timecode.

mod common;

use std::path::Path;
use std::sync::Arc;

use assembly_media::sequence::{FrameLoader, ImageSequenceSource, Numbered, sequence_frames};
use assembly_media::{FrameRequest, MediaKind, MediaSource};
use assembly_time::FrameRate;
use common::*;

#[test]
fn standalone_mp3_removes_encoder_padding_on_the_source_clock() {
    let ff = assembly_testkit::require_ffmpeg!();
    let path = dir().join("podcast-gapless.mp3");
    assert!(
        std::process::Command::new(&ff)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "aevalsrc=0.3*sin(2*PI*(400+1800*t)*t):s=48000:d=2.137", "-c:a", "libmp3lame", "-b:a", "192k",])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let expected = ffmpeg_audio_f32(&ff, &path, &[]);
    let source = assembly_codecs::audio::AudioFileSource::decode("podcast.mp3", std::fs::read(&path).unwrap().into()).unwrap();
    let frames = source.info().duration.seconds() * 48000.0;
    assert_eq!(frames.round() as usize, expected.len(), "encoded padding must not lengthen the episode");
    let actual = source.audio(0, expected.len(), 48000).unwrap();
    let error = actual.channels[0].iter().zip(&expected).map(|(a, b)| (a - b).abs()).fold(0.0_f32, f32::max);
    assert!(error < 0.001, "MP3 decoder must keep the same sample clock; max error {error}");
}

#[test]
fn aac_edit_offset_is_applied_once_when_resampling_after_seeks() {
    let ff = assembly_testkit::require_ffmpeg!();
    let path = dir().join("podcast-aac-clock.m4a");
    assert!(
        std::process::Command::new(&ff)
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=0.3*sin(2*PI*(300+800*t)*t):s=44100:d=2",
                "-c:a",
                "aac",
                "-aac_pns",
                "0",
                "-b:a",
                "192k",
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let expected = ffmpeg_audio_f32(&ff, &path, &[]);
    let source = assembly_codecs::Mp4Source::open("podcast.m4a", std::fs::read(&path).unwrap().into()).unwrap();
    for rate in [44100, 48000] {
        for at in [1.6, 0.2, 0.8] {
            let start = (at * rate as f64) as i64;
            let actual = source.audio(start, 2048, rate).unwrap();
            let error = actual.channels[0]
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let x = (start as usize + i) as f64 * 44100.0 / rate as f64;
                    let j = x.floor() as usize;
                    let reference = expected[j] + (expected[j + 1] - expected[j]) * (x - j as f64) as f32;
                    (a - reference).abs()
                })
                .fold(0.0_f32, f32::max);
            assert!(error < 0.005, "rate {rate}, seek {at}: decoded audio shifted or changed, error {error}");
        }
    }
}

#[test]
fn apple_priming_metadata_is_used_only_without_an_edit_list() {
    fn atom(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut v = ((data.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(data);
        v
    }
    let ff = assembly_testkit::require_ffmpeg!();
    for edit_list in [false, true] {
        let path = dir().join(format!("podcast-apple-{edit_list}.m4a"));
        assert!(
            std::process::Command::new(&ff)
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "aevalsrc=0.3*sin(2*PI*(300+800*t)*t):s=48000:d=2",
                    "-c:a",
                    "aac",
                    "-aac_pns",
                    "0",
                    "-b:a",
                    "192k",
                    "-use_editlist",
                    if edit_list { "1" } else { "0" },
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let mut bytes = std::fs::read(&path).unwrap();
        let base = assembly_codecs::Mp4Source::open("base.m4a", bytes.clone().into()).unwrap();
        let mut entry = atom(b"mean", &[&[0; 4][..], b"com.apple.iTunes"].concat());
        entry.extend(atom(b"name", &[&[0; 4][..], b"iTunSMPB"].concat()));
        entry.extend(atom(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0][..], b" 00000000 00000840 00000000 0000000000000000"].concat()));
        let metadata = atom(b"udta", &atom(b"meta", &[&[0; 4][..], &atom(b"ilst", &atom(b"----", &entry))].concat()));
        let mut pos = 0;
        while &bytes[pos + 4..pos + 8] != b"moov" {
            pos += u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        }
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        assert_eq!(pos + len, bytes.len(), "fixture moov follows media, so sample offsets stay unchanged");
        bytes[pos..pos + 4].copy_from_slice(&((len + metadata.len()) as u32).to_be_bytes());
        bytes.extend(metadata);
        let parsed = assembly_isobmff::open(bytes.clone()).unwrap();
        assert!(parsed.metadata.get("iTunSMPB").unwrap().contains("00000840"));
        let source = assembly_codecs::Mp4Source::open("apple.m4a", bytes.into()).unwrap();
        for at in [48000, 12000, 72000] {
            let expected = base.audio(at + if edit_list { 0 } else { 2112 }, 2048, 48000).unwrap();
            let actual = source.audio(at, 2048, 48000).unwrap();
            let error = actual.channels[0].iter().zip(&expected.channels[0]).map(|(a, b)| (a - b).abs()).fold(0.0_f32, f32::max);
            assert!(error < 0.001, "metadata/edit-list clock differs: {error}");
        }
    }
}

fn make_sequence(ff: &Path, ext: &str, codec_args: &[&str]) -> Option<std::path::PathBuf> {
    let d = dir().join(format!("seq_{ext}"));
    let first = d.join(format!("img_0001.{ext}"));
    if first.exists() && d.join(format!("img_0012.{ext}")).exists() {
        return Some(d);
    }
    let _ = std::fs::create_dir_all(&d);
    let pattern = d.join(format!("img_%04d.{ext}"));
    let mut args = vec!["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=25", "-frames:v", "12"];
    args.extend_from_slice(codec_args);
    args.extend_from_slice(&["-f", "image2"]);
    let st = std::process::Command::new(ff).args(&args).arg(&pattern).status().ok()?;
    st.success().then_some(d)
}

fn loader() -> FrameLoader {
    Arc::new(|p: &str| std::fs::read(p))
}

fn open_sequence(d: &Path, ext: &str) -> ImageSequenceSource {
    let first = d.join(format!("img_0001.{ext}")).to_string_lossy().to_string();
    let n = Numbered::parse(&first).unwrap();
    let names: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    ImageSequenceSource::new("img_0001", sequence_frames(&n, &names), FrameRate::FPS_25, loader()).unwrap()
}

fn rgba(f: &assembly_frame::VideoFrame) -> Vec<u8> {
    match &f.data {
        assembly_frame::PixelData::Rgba8(p) => p.to_vec(),
        _ => panic!("still frames are RGBA"),
    }
}

fn check(ff: &Path, ext: &str, codec_args: &[&str], tol: u8) {
    let Some(d) = make_sequence(ff, ext, codec_args) else {
        eprintln!("SKIPPED: ffmpeg cannot write {ext} stills");
        return;
    };
    let src = open_sequence(&d, ext);
    assert_eq!(src.info().kind, MediaKind::ImageSequence);
    assert_eq!(src.frame_count(), 12);
    assert_eq!(src.info().duration, FrameRate::FPS_25.tick_of(12));
    let pattern = d.join(format!("img_%04d.{ext}"));
    let raw = ffmpeg_out(ff, &["-f", "image2", "-start_number", "1", "-i", pattern.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
    let fsize = 96 * 64 * 4;
    assert_eq!(raw.len() / fsize, 12);
    let mut rng = Rng(5);
    let mut worst = 0u8;
    // in order, then random access
    let order: Vec<usize> = (0..12).chain((0..12).map(|_| rng.below(12) as usize)).collect();
    for i in order {
        let f = src.video_frame(FrameRequest::full(FrameRate::FPS_25.tick_of(i as i64))).unwrap();
        let ours = rgba(&f);
        let want = &raw[i * fsize..(i + 1) * fsize];
        let d = ours.iter().zip(want).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        worst = worst.max(d);
        assert!(d <= tol, "{ext}: frame {i} differs by {d}");
    }
    eprintln!("{ext} sequence: 12 frames, max diff {worst}");
}

#[test]
fn png_sequence_exact() {
    let ff = assembly_testkit::require_ffmpeg!();
    check(&ff, "png", &[], 0);
}

#[test]
fn tiff_and_bmp_sequences_exact() {
    let ff = assembly_testkit::require_ffmpeg!();
    check(&ff, "tif", &["-pix_fmt", "rgb24"], 0);
    check(&ff, "bmp", &[], 0);
}

#[test]
fn jpeg_sequence_close() {
    let ff = assembly_testkit::require_ffmpeg!();
    // different IDCT and chroma upsampling than ffmpeg's: a few levels
    check(&ff, "jpg", &["-q:v", "2", "-pix_fmt", "yuvj444p"], 12);
}

#[test]
fn webp_sequence_lossless() {
    let ff = assembly_testkit::require_ffmpeg!();
    check(&ff, "webp", &["-c:v", "libwebp", "-lossless", "1"], 0);
}

#[test]
fn missing_frames_hold_the_previous_frame() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(d) = make_sequence(&ff, "png", &[]) else { return };
    // a copy without frames 5 and 6
    let gap = dir().join("seq_png_gap");
    let _ = std::fs::create_dir_all(&gap);
    for n in (1..=12).filter(|n| *n != 5 && *n != 6) {
        let name = format!("img_{n:04}.png");
        std::fs::copy(d.join(&name), gap.join(&name)).unwrap();
    }
    let _ = std::fs::remove_file(gap.join("img_0005.png"));
    let _ = std::fs::remove_file(gap.join("img_0006.png"));
    let src = open_sequence(&gap, "png");
    assert_eq!(src.missing_frames(), vec![4, 5]);
    let at = |i: i64| rgba(&src.video_frame(FrameRequest::full(FrameRate::FPS_25.tick_of(i))).unwrap());
    assert_eq!(at(4), at(3));
    assert_eq!(at(5), at(3));
    assert_ne!(at(6), at(3));
}

#[test]
fn broadcast_wav_time_reference() {
    let ff = assembly_testkit::require_ffmpeg!();
    // 01:00:00:00 at 23.976: 86 400 frames × 2002 samples
    let tr = (86_400u64 * 2002).to_string();
    let meta = format!("time_reference={tr}");
    let Some(f) = fixture(
        &ff,
        "bwf_1h.wav",
        &["-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000", "-t", "0.5", "-c:a", "pcm_s24le", "-write_bext", "1", "-metadata", &meta],
    ) else {
        panic!("could not write BWF")
    };
    let src = assembly_codecs::open_bytes("bwf_1h.wav", bytes(&f)).unwrap();
    assert_eq!(src.info().container, "Broadcast WAV");
    assert_eq!(src.info().start_timecode, Some(86_400));
    // ffprobe agrees on the time reference
    if let Some(fp) = assembly_testkit::ffprobe() {
        let o = std::process::Command::new(fp).args(["-v", "error", "-show_entries", "format_tags=time_reference", "-of", "csv=p=0"]).arg(&f).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), tr);
    }
    // samples are exact
    let want = ffmpeg_audio_f32(&ff, &f, &[]);
    let got = src.audio(0, want.len(), 48_000).unwrap();
    assert_eq!(got.channels[0], want);
}
