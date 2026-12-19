//! Variable-frame-rate recordings through editing and export, measured numerically on the
//! fixtures of [`assembly_testkit::vfr`] (every frame burns in its own time in ms; a beep and a
//! flash start every 5 s of recording time). The sequence is exported (ProRes + PCM, so the
//! picture and sound come back exactly) and read back with ffmpeg:
//! - every exported frame is the source frame its timeline time maps to (no drift, no slips at
//!   cuts), and every beep lands where its source time maps to (±1 ms);
//! - after razor cuts and ripple deletes (the timeline closes the gaps, sound and picture together);
//! - chapter files of one recording (as action cameras split long takes) placed end to end play
//!   as one continuous recording: no gap, no repeated or missing frame, no beep moved;
//! - a separately recorded audio file (a call recorder's audio-only file, a second recorder)
//!   lines up with its video after Synchronize by audio.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use assembly_engine::Session;
use assembly_project::TrackKind;
use assembly_testkit::vfr::{self, H, H264_AAC, Recording, W};
use assembly_time::Tick;
use serde_json::json;

const FPS: f64 = 30.0;

fn dir() -> PathBuf {
    assembly_testkit::fixtures_dir("engine/vfr")
}

fn make(ff: &Path, name: &str, r: &Recording) -> PathBuf {
    let out = dir().join(name);
    assembly_testkit::fixtures::generate(&out, |tmp| {
        Command::new(ff).args(["-y", "-v", "error"]).args(r.args()).arg(tmp).stdin(Stdio::null()).status().is_ok_and(|s| s.success())
    })
    .expect("fixture")
}

fn ffmpeg(ff: &Path, args: &[&str]) -> Vec<u8> {
    let o = Command::new(ff).args(["-v", "error"]).args(args).stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    o.stdout
}

/// (burned-in ms, flash) of every frame of `file`, and its audio as mono f32 at 48 kHz.
fn read_back(ff: &Path, file: &Path) -> (Vec<(i64, bool)>, Vec<f32>) {
    let f = file.to_str().unwrap();
    let frames = ffmpeg(ff, &["-i", f, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"]);
    let frames = frames.chunks_exact(W * H).map(vfr::read_luma).collect();
    let audio = ffmpeg(ff, &["-i", f, "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"]);
    (frames, audio.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
}

/// Presentation times (ms) and burned-in times of every frame of a source file.
fn source_frames(ff: &Path, file: &Path) -> Vec<(f64, i64)> {
    let at = vfr::ffprobe_frame_ms(&assembly_testkit::oracle::ffprobe().expect("ffprobe"), file);
    let raw = ffmpeg(ff, &["-i", file.to_str().unwrap(), "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"]);
    let ms: Vec<i64> = raw.chunks_exact(W * H).map(|f| vfr::read_luma(f).0).collect();
    assert_eq!(at.len(), ms.len());
    at.into_iter().zip(ms).collect()
}

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "VFR", "width": W, "height": H, "fps": FPS, "video": 2, "audio": 2})).unwrap();
    s
}

fn import(s: &mut Session, p: &Path) -> u64 {
    let before: Vec<u64> = s.project.items.keys().map(|k| k.0).collect();
    s.execute("file.import", json!({"paths": [p.to_string_lossy()]})).unwrap();
    s.project.items.values().filter(|i| i.as_media().is_some() && !before.contains(&i.id.0)).map(|i| i.id.0).next().expect("imported")
}

fn export(s: &mut Session, name: &str) -> PathBuf {
    let path = dir().join(name);
    let _ = std::fs::remove_file(path.with_extension("mov"));
    let r = s.execute("export.quick", json!({"preset": "Apple ProRes 422 LT", "path": path.to_string_lossy(), "range": "entire", "wait": true})).unwrap();
    PathBuf::from(r["path"].as_str().unwrap())
}

/// Checks an export against `map` (timeline seconds -> recording-clock ms, None where nothing
/// plays): each frame shows the source frame `map` points into, each beep starts where the
/// recording's beep maps to.
fn check_export(name: &str, frames: &[(i64, bool)], audio: &[f32], src: &[(f64, i64)], map: impl Fn(f64) -> Option<f64>, beeps: &[f64]) {
    let mut bad = Vec::new();
    for (k, &(got, _)) in frames.iter().enumerate() {
        let Some(t) = map(k as f64 / FPS) else { continue };
        // skip frames whose time falls within 1 ms of a source frame change (rounding either way is fine)
        if src.iter().any(|(at, _)| (at - t).abs() < 1.0) {
            continue;
        }
        let want = src.iter().rev().find(|(at, _)| *at <= t).map_or(src[0].1, |f| f.1);
        if got != want {
            bad.push((k, want, got));
        }
    }
    assert!(bad.is_empty(), "{name}: {} of {} frames wrong (frame, want ms, got ms), first: {:?}", bad.len(), frames.len(), &bad[..bad.len().min(8)]);
    let found = vfr::beep_onsets(audio, 48_000, 0.0, audio.len() as f64 / 48_000.0 + vfr::PERIOD);
    let heard: Vec<f64> = found.iter().filter_map(|(_, a)| *a).collect();
    for &b in beeps {
        let a = heard.iter().copied().min_by(|x, y| (x - b).abs().total_cmp(&(y - b).abs())).unwrap_or(f64::NAN);
        assert!((a - b).abs() < 0.001, "{name}: beep expected at {b:.3} s on the timeline, heard at {a:.4} s (all: {heard:?})");
    }
    assert_eq!(heard.len(), beeps.len(), "{name}: beeps heard {heard:?}, expected {beeps:?}");
}

fn clip_at(s: &Session, kind: TrackKind, secs: f64) -> u64 {
    let q = s.active_sequence().unwrap();
    let tracks = if kind == TrackKind::Video { &q.video_tracks } else { &q.audio_tracks };
    let t = Tick::from_seconds_f64(secs);
    tracks[0].items.iter().find(|i| i.start <= t && t < i.end()).map(|i| i.id.0).expect("clip at time")
}

#[test]
fn vfr_recording_survives_cuts_ripple_deletes_and_export() {
    let ff = assembly_testkit::require_ffmpeg!();
    let r = Recording::new(40, H264_AAC);
    let file = make(&ff, "screen_40s.mkv", &r);
    let src = source_frames(&ff, &file);
    let mut s = session();
    let item = import(&mut s, &file);
    s.execute("timeline.place", json!({"item": item, "seconds": 0.0})).unwrap();
    // cut out [7.3, 12.1) and [21.2, 26.4) of the recording, closing the gaps
    for (a, b) in [(21.2, 26.4), (7.3, 12.1)] {
        for t in [a, b] {
            s.execute("sequence.addEditAllTracks", json!({"time": Tick::from_seconds_f64(t).0})).unwrap();
        }
        let clip = clip_at(&s, TrackKind::Video, (a + b) / 2.0);
        s.execute("timeline.select", json!({"clips": [clip]})).unwrap();
        s.execute("edit.rippleDelete", json!({})).unwrap();
    }
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 3);
    assert_eq!(q.audio_tracks[0].items.len(), 3);
    assert!((q.duration().seconds() - 30.0).abs() < 0.05, "ripple deletes closed the gaps: {}", q.duration().seconds());

    let out = export(&mut s, "cuts");
    let (frames, audio) = read_back(&ff, &out);
    assert!((frames.len() as f64 - 30.0 * FPS).abs() <= 1.0, "{} frames", frames.len());
    let map = |t: f64| {
        let s = if t < 7.3 {
            t
        } else if t < 21.2 - 4.8 {
            t + 4.8
        } else {
            t + 10.0
        };
        Some(s * 1000.0)
    };
    // recording beeps at 0, 5, 15, 20, 30, 35 s (10 and 25 were cut)
    check_export("cuts", &frames, &audio, &src, map, &[0.0, 5.0, 10.2, 15.2, 20.0, 25.0]);
}

#[test]
fn chapter_files_placed_end_to_end_play_as_one_recording() {
    let ff = assembly_testkit::require_ffmpeg!();
    // one 45 s recording split into three 15 s chapter files (the clock runs on across them)
    let mut src = Vec::new();
    let mut s = session();
    for k in 0..3 {
        let r = Recording { clock_start: 15.0 * k as f64, ..Recording::new(15, H264_AAC) };
        let file = make(&ff, &format!("chapter_{k}.mp4"), &r);
        src.extend(source_frames(&ff, &file).into_iter().map(|(at, ms)| (at + 15_000.0 * k as f64, ms)));
        let item = import(&mut s, &file);
        let end = s.active_sequence().unwrap().duration().seconds();
        s.execute("timeline.place", json!({"item": item, "seconds": end})).unwrap();
    }
    let q = s.active_sequence().unwrap();
    let starts: Vec<f64> = q.video_tracks[0].items.iter().map(|i| i.start.seconds()).collect();
    assert_eq!(starts.len(), 3);
    for (k, st) in starts.iter().enumerate() {
        assert!((st - 15.0 * k as f64).abs() < 1e-6, "chapter {k} starts at {st} s (gap or overlap)");
    }
    let out = export(&mut s, "chapters");
    let (frames, audio) = read_back(&ff, &out);
    assert!((frames.len() as f64 - 45.0 * FPS).abs() <= 1.0, "{} frames", frames.len());
    // around each join: no frame shown twice, none skipped beyond the source's own spacing
    check_export("chapters", &frames, &audio, &src, |t| Some(t * 1000.0), &(0..9).map(|k| 5.0 * k as f64).collect::<Vec<_>>());
}

#[test]
fn separate_audio_file_syncs_with_its_video_by_audio() {
    let ff = assembly_testkit::require_ffmpeg!();
    // the camera file (scratch sound) and an audio-only recording that started 1.37 s later
    let r = Recording::new(30, H264_AAC);
    let video = make(&ff, "camera_30s.mp4", &r);
    let src = source_frames(&ff, &video);
    let late = 1.37;
    let wav = dir().join("recorder_late.m4a");
    assembly_testkit::fixtures::generate(&wav, |tmp| {
        let v = video.to_str().unwrap();
        let o =
            Command::new(&ff).args(["-y", "-v", "error", "-ss", &format!("{late}"), "-i", v, "-map", "0:a", "-c:a", "aac", "-b:a", "128k"]).arg(tmp).status();
        o.is_ok_and(|s| s.success())
    })
    .expect("audio fixture");
    let mut s = session();
    let cam = import(&mut s, &video);
    let rec = import(&mut s, &wav);
    s.execute("timeline.place", json!({"item": cam, "seconds": 0.0})).unwrap();
    s.execute("timeline.place", json!({"item": rec, "seconds": 0.0, "audioTrack": "A2"})).unwrap();
    let q = s.active_sequence().unwrap();
    let clips: Vec<u64> = q.video_tracks[0].items.iter().chain(&q.audio_tracks[0].items).chain(&q.audio_tracks[1].items).map(|i| i.id.0).collect();
    assert_eq!(clips.len(), 3);
    s.execute("clip.synchronize", json!({"method": "audio", "clips": clips, "track": "V1"})).unwrap();
    // listen to the separate recording only
    s.execute("timeline.setTrack", json!({"track": "A1", "muted": true})).unwrap();
    let q = s.active_sequence().unwrap();
    let a2 = &q.audio_tracks[1].items[0];
    let at = a2.start.seconds() - (a2.source_in.seconds());
    assert!((at - late).abs() < 0.001, "separate audio placed at {at:.4} s, recorded {late} s later");
    let out = export(&mut s, "separate");
    let (frames, audio) = read_back(&ff, &out);
    // its beeps (recording 5, 10, … s) land on the camera's flashes
    check_export("separate", &frames, &audio, &src, |t| Some(t * 1000.0), &[5.0, 10.0, 15.0, 20.0, 25.0]);
}
