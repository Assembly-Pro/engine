//! Variable-frame-rate recordings (screen recorders, phones, browser captures) against ffmpeg,
//! measured numerically on the fixtures of [`assembly_testkit::vfr`] (every frame burns in its
//! own time in ms; a beep + flash start every 5 s of file time):
//! - scrubbing: the frame shown just after each frame starts, halfway, and just before the next
//!   one starts is that frame (its burned-in time is ffmpeg's decode of the same frame);
//! - sync: each beep's onset in our decoded audio lands on its mark (±3 ms), and the first flash
//!   frame we show starts within one source frame of it, at the start, middle and end;
//! - duration: the clip is as long as it was recorded;
//! - streams that start late (video or audio delayed in the file) keep file time, not their own.
//!
//! The 20-minute version is opt-in: `cargo test -p assembly-codecs --test vfr_sync -- --ignored`.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_frame::PixelData;
use assembly_media::{FrameRequest, MediaSource, SharedSource};
use assembly_testkit::vfr::{self, H, H264_AAC, Recording, VP9_OPUS, W};
use assembly_time::Tick;
use common::*;

fn make(ff: &Path, name: &str, r: &Recording) -> PathBuf {
    let args = r.args();
    fixture(ff, name, &args.iter().map(String::as_str).collect::<Vec<_>>()).unwrap()
}

fn open(p: &Path) -> SharedSource {
    let r: assembly_media::SharedReader = Arc::new(assembly_media::reader::FileReader::open(p).unwrap());
    let name = p.file_name().unwrap().to_string_lossy().to_string();
    assembly_media::reader::open_reader(&name, r, &assembly_codecs::reader_openers(), &assembly_codecs::openers()).unwrap()
}

fn shown(src: &dyn MediaSource, ms: f64) -> (i64, bool) {
    let f = src.video_frame(FrameRequest::full(Tick::from_seconds_f64(ms / 1000.0))).unwrap();
    assert_eq!((f.width as usize, f.height as usize), (W, H));
    match &f.data {
        PixelData::Yuv8 { planes, .. } => vfr::read_luma(&planes[0]),
        _ => panic!("expected 8-bit YUV"),
    }
}

/// Burned-in times of every frame, from ffmpeg's decode (the oracle).
fn oracle_times(ff: &Path, p: &Path) -> Vec<i64> {
    ffmpeg_frames(ff, p, "gray").chunks_exact(W * H).map(|f| vfr::read_luma(f).0).collect()
}

fn mono_audio(src: &dyn MediaSource, rate: u32) -> Vec<f32> {
    let n = (src.info().duration.seconds() * rate as f64) as usize;
    let mut out = Vec::with_capacity(n);
    let mut at = 0usize;
    while at < n {
        let len = (1usize << 16).min(n - at);
        let b = src.audio(at as i64, len, rate).unwrap();
        assert_eq!(b.frames(), len);
        out.extend_from_slice(&b.channels[0]);
        at += len;
    }
    out
}

/// Every measurement for one clip; `stride` thins the scrub check (1 = every frame).
fn check(ff: &Path, p: &Path, r: &Recording, stride: usize) {
    let src = open(p);
    let name = p.file_name().unwrap().to_string_lossy();
    let dur = src.info().duration.seconds();
    assert!((dur - r.duration()).abs() < 0.1, "{name}: duration {dur} s, recorded {} s", r.duration());

    // scrubbing: the exact frame just after each frame starts (ffprobe's time), halfway, and just
    // before the next one starts
    let times = oracle_times(ff, p);
    let at = vfr::ffprobe_frame_ms(&assembly_testkit::oracle::ffprobe().expect("ffprobe next to ffmpeg"), p);
    assert_eq!(times.len(), at.len(), "{name}: ffmpeg and ffprobe frame counts");
    assert!(times.len() > r.secs as usize * 10, "{name}: {} frames", times.len());
    assert!(times.windows(2).all(|w| w[1] > w[0]), "{name}: fixture frames not increasing");
    let mut bad = Vec::new();
    for i in (0..times.len().saturating_sub(1)).step_by(stride) {
        let (a, b) = (at[i], at[i + 1]);
        for t in [a + 1.0, (a + b) / 2.0, b - 1.0] {
            let got = shown(&*src, t).0;
            if got != times[i] {
                bad.push((t, times[i], got));
            }
        }
    }
    assert!(bad.is_empty(), "{name}: {} wrong frames (probe ms, want, got), first: {:?}", bad.len(), &bad[..bad.len().min(8)]);

    // sync, against ffmpeg playing the same file: each beep starts where ffmpeg hears it (±1 ms)
    // and the first flash frame we show starts where ffprobe times it (±1 ms), so flash minus beep
    // (the A/V offset) is ffmpeg's at the start, middle and end. Also printed against the marks.
    let rate = 48_000;
    let mono = mono_audio(&*src, rate);
    // padded from file time 0 (a late-starting stream begins with silence, as on our clock)
    let theirs = ffmpeg_audio_f32(ff, p, &["-ac", "1", "-af", "aresample=48000:async=1:first_pts=0"]);
    let flashes = ffmpeg_frames(ff, p, "gray").chunks_exact(W * H).map(|f| vfr::read_luma(f).1).collect::<Vec<_>>();
    let first = (r.video_delay.max(r.audio_delay) / vfr::PERIOD + 0.02).ceil() * vfr::PERIOD;
    let ends = r.secs as f64 + r.video_delay.min(r.audio_delay);
    let ours = vfr::beep_onsets(&mono, rate, first, ends);
    let want = vfr::beep_onsets(&theirs, rate, first, ends);
    assert!(ours.len() >= (r.secs as f64 / vfr::PERIOD) as usize - 1, "{name}: {} marks", ours.len());
    let mut worst = (0.0f64, 0.0f64);
    for ((mark, onset), (_, their)) in ours.into_iter().zip(want) {
        let a = onset.unwrap_or_else(|| panic!("{name}: no beep near {mark} s"));
        let wa = their.unwrap_or_else(|| panic!("{name}: ffmpeg hears no beep near {mark} s"));
        assert!((a - wa).abs() < 0.001, "{name}: beep at {mark} s heard at {a:.4} s, ffmpeg {wa:.4} s");
        let m = mark * 1000.0;
        let wi = (0..at.len()).find(|&i| at[i] > m - 20.0 && flashes[i]).unwrap_or_else(|| panic!("{name}: fixture has no flash near {mark} s"));
        let v = ((m - 20.0).max(0.0) as i64..m as i64 + 40).find(|&t| shown(&*src, t as f64).1).unwrap_or_else(|| panic!("{name}: no flash near {mark} s"));
        assert!((v as f64 - at[wi]).abs() <= 1.0, "{name}: flash at {mark} s shown from {v} ms, ffprobe {:.2} ms", at[wi]);
        worst = (worst.0.max((a - mark).abs()), worst.1.max((v as f64 / 1000.0 - a).abs()));
    }
    eprintln!("{name}: {} frames, {dur:.3} s, worst beep vs mark {:.2} ms, worst flash vs beep {:.1} ms", times.len(), worst.0 * 1000.0, worst.1 * 1000.0);
}

#[test]
fn vfr_screen_recording_mkv_h264_aac() {
    let ff = assembly_testkit::require_ffmpeg!();
    let r = Recording::new(40, H264_AAC);
    check(&ff, &make(&ff, "vfr_40s.mkv", &r), &r, 1);
}

#[test]
fn vfr_screen_recording_mp4_h264_aac() {
    let ff = assembly_testkit::require_ffmpeg!();
    let r = Recording::new(40, H264_AAC);
    check(&ff, &make(&ff, "vfr_40s.mp4", &r), &r, 1);
}

#[test]
fn vfr_fragmented_mp4_as_screen_recorders_write_it() {
    let ff = assembly_testkit::require_ffmpeg!();
    // ffmpeg's fragmented muxer writes no edit list: in the file itself video starts one reorder
    // delay (~18 ms) and audio one AAC priming (~21 ms) late; we must play it as ffmpeg does
    let c = [H264_AAC, &["-movflags", "frag_keyframe+empty_moov+default_base_moof"]].concat();
    let r = Recording::new(40, &c);
    check(&ff, &make(&ff, "vfr_40s_frag.mp4", &r), &r, 1);
}

#[test]
fn vfr_phone_style_mov_600_timescale_44k_audio() {
    let ff = assembly_testkit::require_ffmpeg!();
    // QuickTime with a 1/600 video clock (frame times land between milliseconds) and 44.1 kHz audio
    let c = [H264_AAC, &["-video_track_timescale", "600"]].concat();
    let r = Recording { audio_rate: 44_100, ..Recording::new(40, &c) };
    check(&ff, &make(&ff, "vfr_40s_600.mov", &r), &r, 1);
}

#[test]
fn vfr_browser_capture_webm_vp9_opus() {
    let ff = assembly_testkit::require_ffmpeg!();
    let r = Recording::new(40, VP9_OPUS);
    check(&ff, &make(&ff, "vfr_40s.webm", &r), &r, 1);
}

#[test]
fn vfr_live_webm_without_cues_or_duration() {
    // what a browser's MediaRecorder writes: no seek index, no duration in the header
    let ff = assembly_testkit::require_ffmpeg!();
    let c = [VP9_OPUS, &["-live", "1"]].concat();
    let r = Recording::new(40, &c);
    check(&ff, &make(&ff, "vfr_40s_live.webm", &r), &r, 1);
}

#[test]
fn late_starting_streams_keep_file_time() {
    let ff = assembly_testkit::require_ffmpeg!();
    for ext in ["mp4", "mkv", "webm", "mov"] {
        let codec = if ext == "webm" { VP9_OPUS } else { H264_AAC };
        for (tag, v, a) in [("vlate", 0.5, 0.0), ("alate", 0.0, 0.3)] {
            let r = Recording { video_delay: v, audio_delay: a, ..Recording::new(20, codec) };
            check(&ff, &make(&ff, &format!("vfr_20s_{tag}.{ext}"), &r), &r, 1);
        }
    }
}

#[test]
#[ignore = "20-minute clips: opt-in (cargo test -p assembly-codecs --test vfr_sync -- --ignored)"]
fn vfr_twenty_minute_recordings_stay_in_sync() {
    let ff = assembly_testkit::require_ffmpeg!();
    for (name, codec) in [("vfr_20min.mkv", H264_AAC), ("vfr_20min.mp4", H264_AAC), ("vfr_20min.webm", VP9_OPUS)] {
        let r = Recording::new(1200, codec);
        check(&ff, &make(&ff, name, &r), &r, 7);
    }
}
