//! `media.beats`, `media.motion`, `media.quality` (measure.rs) on synthetic media with known answers,
//! and `analysis.run type=beats|motion|quality` adding markers.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::{AudioStreamInfo, FrameRequest, MediaInfo, MediaKind, MediaSource, VideoStreamInfo};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};

use super::measure::{audio_quality, beats_of, motion_samples, motion_spans, quality_samples, quality_spans};
use super::measure_beats as mb;
use crate::Session;

const W: u32 = 320;
const H: u32 = 180;

type Pic = dyn Fn(f64) -> Vec<u8> + Send + Sync;
type Snd = dyn Fn(f64) -> f32 + Send + Sync;

/// A made-up source: a picture per time (RGBA `W`x`H`) and / or a sound per time.
struct Synth {
    info: MediaInfo,
    pic: Option<Box<Pic>>,
    snd: Option<Box<Snd>>,
}

impl Synth {
    fn new(seconds: f64, pic: Option<Box<Pic>>, snd: Option<Box<Snd>>) -> Self {
        let video = pic.as_ref().map(|_| VideoStreamInfo {
            width: W,
            height: H,
            frame_rate: FrameRate::FPS_24,
            par: (1, 1),
            codec: "synthetic".into(),
            pixel_format: "rgba".into(),
            color: Default::default(),
            has_alpha: false,
            bitrate: None,
            hdr: None,
        });
        let audio = snd.as_ref().map(|_| AudioStreamInfo { sample_rate: 48_000, channels: 1, codec: "pcm".into(), bits_per_sample: Some(32) });
        let info = MediaInfo {
            name: "synth".into(),
            kind: MediaKind::Movie,
            duration: Tick::from_seconds_f64(seconds),
            video,
            audio,
            container: "synthetic".into(),
            start_timecode: None,
            file_size: None,
        };
        Synth { info, pic, snd }
    }
}

impl MediaSource for Synth {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        let f = self.pic.as_ref().map(|p| p(req.time.seconds())).unwrap_or_else(|| vec![0; (W * H * 4) as usize]);
        Ok(Arc::new(VideoFrame::rgba8(W, H, f)))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        let end = (self.info.duration.seconds() * f64::from(sample_rate)) as i64;
        let n = (end - start).clamp(0, frames as i64) as usize;
        let s = self.snd.as_ref();
        let ch = (0..n).map(|i| s.map_or(0.0, |f| f((start + i as i64) as f64 / f64::from(sample_rate)))).collect();
        Ok(AudioBuffer { sample_rate, channels: vec![ch] })
    }
}

/// Deterministic noise in [-1, 1].
fn noise(i: u64) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    (x % 20_001) as f32 / 10_000.0 - 1.0
}

/// A drum loop at `bpm` starting at `offset` s: kick on beat 1 (loud) and 3, snare on 2 and 4,
/// hats on every eighth, plus a quiet bass drone.
fn drums(bpm: f64, offset: f64) -> Box<Snd> {
    Box::new(move |t: f64| {
        if t < offset {
            return 0.0;
        }
        let beat = 60.0 / bpm;
        let u = t - offset;
        let k = (u / beat).floor() as i64;
        let in_beat = u - k as f64 * beat;
        let bar_pos = k.rem_euclid(4);
        let mut v = 0.0f64;
        if bar_pos == 0 || bar_pos == 2 {
            let amp = if bar_pos == 0 { 0.9 } else { 0.5 };
            v += amp * (-in_beat * 25.0).exp() * (2.0 * std::f64::consts::PI * (55.0 + 60.0 * (-in_beat * 30.0).exp()) * in_beat).sin();
        } else {
            v += 0.35 * (-in_beat * 30.0).exp() * f64::from(noise((t * 48_000.0) as u64));
        }
        let eighth = u - (u / (beat / 2.0)).floor() * (beat / 2.0);
        v += 0.12 * (-eighth * 80.0).exp() * f64::from(noise((t * 48_000.0) as u64 + 7));
        v += 0.05 * (2.0 * std::f64::consts::PI * 82.4 * t).sin();
        v as f32
    })
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
fn beats_find_the_tempo_the_beats_and_the_bar_starts() {
    for (bpm, offset) in [(120.0, 0.25), (93.0, 0.5), (140.0, 0.1)] {
        let src = Synth::new(32.0, None, Some(drums(bpm, offset)));
        let r = beats_of(&src, 0.0, 32.0, &AtomicBool::new(false)).unwrap().expect("a beat");
        assert!((r.bpm - bpm).abs() < 1.0, "tempo {} for {bpm}", r.bpm);
        let period = 60.0 / bpm;
        let err: Vec<f64> = r
            .beats
            .iter()
            .map(|b| {
                let k = ((b - offset) / period).round();
                (b - (offset + k * period)).abs()
            })
            .collect();
        assert!(median(err.clone()) < 0.02, "{bpm}: median beat error {}", median(err));
        // the first bar start is a loud-kick beat (a whole number of bars after the offset)
        let bar = r.beats[r.first_bar];
        let k = ((bar - offset) / period).round() as i64;
        assert_eq!(k.rem_euclid(4), 0, "{bpm}: bar start at beat {k}");
    }
}

#[test]
fn no_beat_in_silence_and_a_short_span_never_fails() {
    let src = Synth::new(10.0, None, Some(Box::new(|_| 0.0)));
    let r = beats_of(&src, 0.0, 10.0, &AtomicBool::new(false)).unwrap();
    assert!(r.is_none_or(|b| b.confidence < 0.2), "silence");
    let r = beats_of(&src, 2.0, 2.1, &AtomicBool::new(false)).unwrap();
    assert!(r.is_none());
}

#[test]
fn hits_are_the_loudness_jumps_and_loudest_is_the_loud_part() {
    // drums over a held chord to 12 s, a 1 s pause, a crash at 13 s, then the same twice as loud to 24 s
    let (quiet, loud) = (drums(120.0, 0.0), drums(120.0, 13.0));
    let pad = |t: f64| (0.25 * [110.0, 138.6, 164.8].iter().map(|f| (2.0 * std::f64::consts::PI * f * t).sin()).sum::<f64>()) as f32;
    let snd: Box<Snd> = Box::new(move |t| match t {
        t if t < 12.0 => quiet(t) + pad(t),
        t if t < 13.0 => 0.0,
        t => 2.0 * (loud(t) + pad(t)) + 0.6 * (-(t - 13.0) * 4.0).exp() as f32 * noise((t * 48_000.0) as u64 + 3),
    });
    let src = Synth::new(24.0, None, Some(snd));
    let r = beats_of(&src, 0.0, 24.0, &AtomicBool::new(false)).unwrap().expect("a beat");
    let top = r.hits.iter().copied().fold((0.0, f64::MIN), |a, h| if h.1 > a.1 { h } else { a });
    assert!((top.0 - 13.0).abs() < 0.05 && top.1 >= 10.0, "the crash after the pause is the biggest hit: {:?}", r.hits);
    assert!(r.hits.iter().all(|h| h.0 < 0.7 || h.0 > 12.9), "no hit inside the even drums: {:?}", r.hits);
    let (a, b) = r.loudest.expect("loudest");
    assert!((a - 13.0).abs() < 0.05 && b > 23.0, "loudest {a}-{b}");
}

#[test]
fn cuts_every_n_beats_respect_the_minimum_shot() {
    let beats: Vec<f64> = (0..33).map(|k| 0.5 * k as f64).collect();
    let (c, step) = mb::cuts(&beats, 1, 2, 1.5);
    assert_eq!(step, 4, "two beats = 1 s is under 1.5 s: four");
    assert_eq!(c[..3], [0.5, 2.5, 4.5]);
    let (c, step) = mb::cuts(&beats, 0, 1, 0.0);
    assert_eq!((c.len(), step), (33, 1));
}

/// A textured still background; `square` = top-left of a bright moving square (or None); `pan` = shift in px.
fn picture(t: f64, square: Option<(f64, f64)>, pan: f64) -> Vec<u8> {
    let mut f = vec![0u8; (W * H * 4) as usize];
    let ox = pan.round() as i64;
    for y in 0..H as i64 {
        for x in 0..W as i64 {
            let (u, v) = (x - ox, y);
            let base = 90.0 + 40.0 * ((u as f64 * 0.21).sin() * (v as f64 * 0.17).cos()) + 25.0 * f64::from(noise((u.rem_euclid(4096) * 977 + v) as u64));
            let mut val = base;
            if let Some((sx, sy)) = square
                && (x as f64) >= sx
                && (x as f64) < sx + 30.0
                && (y as f64) >= sy
                && (y as f64) < sy + 30.0
            {
                val = 240.0;
            }
            let i = ((y as u32 * W + x as u32) * 4) as usize;
            let g = val.clamp(0.0, 255.0) as u8;
            f[i..i + 4].copy_from_slice(&[g, g, g, 255]);
        }
    }
    let _ = t;
    f
}

#[test]
fn motion_finds_action_where_it_is_a_camera_move_and_stillness() {
    // 0-2 still, 2-4 a square moving in the top-left quarter, 4-6 still, 6-8 the camera pans, 8-10 still
    let pic: Box<Pic> = Box::new(|t: f64| {
        if (2.0..4.0).contains(&t) {
            picture(t, Some((10.0 + 30.0 * ((t - 2.0) * 3.0).sin().abs(), 10.0 + 20.0 * (t - 2.0))), 0.0)
        } else if (6.0..8.0).contains(&t) {
            picture(t, None, (t - 6.0) * 40.0)
        } else {
            picture(t, None, if t >= 8.0 { 80.0 } else { 0.0 })
        }
    });
    let src = Synth::new(10.0, Some(pic), None);
    let ms = motion_samples(&src, 0.0, 10.0, 5.0, &AtomicBool::new(false)).unwrap();
    let spans = motion_spans(&ms, 5.0);
    let of = |k: &str| spans.iter().filter(|s| s.2 == k).map(|s| (s.0, s.1, s.4)).collect::<Vec<_>>();
    let action = of("action");
    assert_eq!(action.len(), 1, "{spans:?}");
    assert!((action[0].0 - 2.0).abs() <= 0.4 && (action[0].1 - 4.0).abs() <= 0.4, "{action:?}");
    let bx = action[0].2.expect("a box: the action is in one part of the frame");
    assert!(bx[0] < 0.2 && bx[1] < 0.2 && bx[0] + bx[2] < 0.5 && bx[1] + bx[3] < 0.75, "{bx:?}");
    let cam = of("camera");
    assert_eq!(cam.len(), 1, "{spans:?}");
    assert!((cam[0].0 - 6.0).abs() <= 0.4 && (cam[0].1 - 8.0).abs() <= 0.4, "{cam:?}");
    let still: f64 = of("still").iter().map(|s| s.1 - s.0).sum();
    assert!(still >= 4.5, "still {still}: {spans:?}");
}

/// A 3x3 box blur applied `n` times (soft focus).
fn blurred(f: Vec<u8>, n: usize) -> Vec<u8> {
    let mut g: Vec<f32> = f.chunks(4).map(|p| f32::from(p[0])).collect();
    let (w, h) = (W as usize, H as usize);
    for _ in 0..n {
        let src = g.clone();
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let mut s = 0.0;
                for dy in 0..3 {
                    for dx in 0..3 {
                        s += src[(y + dy - 1) * w + x + dx - 1];
                    }
                }
                g[y * w + x] = s / 9.0;
            }
        }
    }
    g.iter().flat_map(|v| [*v as u8, *v as u8, *v as u8, 255]).collect()
}

#[test]
fn quality_finds_soft_dark_black_frozen_and_shaky_spans() {
    // 0-3 fine (a little movement), 3-5 soft, 6-7 dark, 8-11 frozen, 12-13 black, 14-17 shaky, 17-19 fine
    let pic: Box<Pic> = Box::new(|t: f64| {
        let drift = (t * 4.0).round();
        let jitter = if (14.0..17.0).contains(&t) { if ((t * 5.0).round() as i64) % 2 == 0 { 14.0 } else { -14.0 } } else { 0.0 };
        let f = picture(t, Some((200.0 + drift, 100.0)), drift + jitter);
        if (3.0..5.0).contains(&t) {
            blurred(f, 4)
        } else if (6.0..7.0).contains(&t) {
            f.iter().enumerate().map(|(i, v)| if i % 4 == 3 { 255 } else { v / 8 }).collect()
        } else if (8.0..11.0).contains(&t) {
            picture(8.0, Some((232.0, 100.0)), 32.0)
        } else if (12.0..13.0).contains(&t) {
            [0u8, 0, 0, 255].repeat((W * H) as usize)
        } else {
            f
        }
    });
    let src = Synth::new(19.0, Some(pic), None);
    let qs = quality_samples(&src, 0.0, 19.0, 5.0, &AtomicBool::new(false)).unwrap();
    let spans = quality_spans(&qs, 5.0);
    let find = |k: &str, a: f64, b: f64| spans.iter().any(|s| s.2 == k && (s.0 - a).abs() <= 0.5 && (s.1 - b).abs() <= 0.5);
    assert!(find("soft", 3.0, 5.0), "soft: {spans:?}");
    assert!(find("dark", 6.0, 7.0), "dark: {spans:?}");
    assert!(find("frozen", 8.0, 11.0), "frozen: {spans:?}");
    assert!(find("black", 12.0, 13.0), "black: {spans:?}");
    assert!(spans.iter().any(|s| s.2 == "shaky" && s.0 >= 13.0 && s.1 <= 18.0), "shaky: {spans:?}");
    // the fine parts raise nothing
    assert!(!spans.iter().any(|s| s.0 < 2.8 || (s.0 > 17.6)), "false alarms: {spans:?}");
}

#[test]
fn audio_quality_hears_the_noise_floor_and_mains_hum() {
    let hum = Synth::new(12.0, None, Some(Box::new(|t: f64| 0.02 * (2.0 * std::f64::consts::PI * 60.0 * t).sin() as f32 + 0.002 * noise((t * 8000.0) as u64))));
    let v = audio_quality(&hum, 0.0, 12.0, &AtomicBool::new(false)).unwrap();
    assert!(v["hum"].as_str().unwrap().starts_with("60 Hz"), "{v}");
    let clean = Synth::new(12.0, None, Some(Box::new(|t: f64| 0.01 * noise((t * 8000.0) as u64))));
    let v = audio_quality(&clean, 0.0, 12.0, &AtomicBool::new(false)).unwrap();
    assert!(v["hum"].is_null(), "{v}");
    let floor = v["noiseFloorDb"].as_f64().unwrap();
    assert!((-50.0..-40.0).contains(&floor), "{v}");
}

/// A WAV of the 120 BPM drum loop, imported and placed on a new sequence.
fn session_with_drums() -> (Session, std::path::PathBuf, u64) {
    let dir = crate::media_test_util::tmp_dir("measure");
    let path = dir.join("drums.wav");
    let f = drums(120.0, 0.25);
    let samples: Vec<f32> = (0..48_000 * 20).map(|i| f(i as f64 / 48_000.0)).collect();
    std::fs::write(&path, assembly_media::wav::write_wav16(&samples, 1, 48_000)).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap();
    let item = r["items"][0].as_u64().unwrap();
    s.execute("file.newSequence", json!({"name": "Montage"})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "A1", "seconds": 10})).unwrap();
    (s, path, item)
}

#[test]
fn media_beats_answers_short_from_a_path_an_item_or_the_sequence() {
    let (mut s, path, item) = session_with_drums();
    let r = s.execute("media.beats", json!({"path": path.to_string_lossy(), "every": 4, "minShot": 1.5, "limit": 4})).unwrap();
    assert_eq!(r["time"], "media seconds", "{r}");
    assert!((r["tempo"].as_f64().unwrap() - 120.0).abs() < 1.0, "{r}");
    assert_eq!(r["bars"].as_array().unwrap().len(), 4, "{r}");
    assert!(r["barsMore"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(r["cutEvery"], 4, "{r}");
    assert!(r.to_string().len() < 1200, "short: {}", r.to_string().len());
    // a window: only that span, in media seconds
    let r = s.execute("media.beats", json!({"item": item, "start": 5, "end": 15})).unwrap();
    assert!(r["firstBeat"].as_f64().unwrap() >= 5.0 && r["seconds"] == json!([5.0, 15.0]), "{r}");
    // the sequence: timeline seconds (the clip starts at 10 s)
    let r = s.execute("media.beats", json!({})).unwrap();
    assert_eq!(r["time"], "timeline seconds", "{r}");
    assert!(r["firstBeat"].as_f64().unwrap() >= 10.0, "{r}");
    assert!(s.execute("media.beats", json!({"path": "/no/such/file.wav"})).is_err());
    assert!(s.execute("media.motion", json!({"path": path.to_string_lossy()})).is_err(), "no picture in a WAV");
}

#[test]
fn analysis_run_beats_adds_bar_markers_in_one_undo_and_lists_them() {
    let (mut s, _, item) = session_with_drums();
    let r = s.execute("analysis.run", json!({"type": "beats", "wait": true})).unwrap();
    let added = r["added"].as_u64().unwrap();
    assert!(added >= 9, "20 s at 120 BPM is 10 bars: {r}");
    let media = s.project.item(assembly_project::ItemId(item)).and_then(|i| i.as_media()).unwrap();
    assert!(media.markers.iter().any(|m| m.name == "Bar 1" && m.comment.contains("120 BPM")), "{:?}", media.markers);
    let list = s.execute("analysis.list", json!({})).unwrap();
    let beats = list["groups"].as_array().unwrap().iter().find(|g| g["id"] == "beats").unwrap().clone();
    assert_eq!(beats["count"].as_u64().unwrap(), added, "{beats}");
    assert_eq!(beats["rows"][0]["providerName"], "Built in", "{beats}");
    // again: nothing new; one Undo takes them all away
    assert_eq!(s.execute("analysis.run", json!({"type": "beats", "wait": true})).unwrap()["added"], 0);
    s.execute("edit.undo", json!({})).unwrap();
    let media = s.project.item(assembly_project::ItemId(item)).and_then(|i| i.as_media()).unwrap();
    assert!(media.markers.is_empty());
    let tools = s.execute("analysis.tools", json!({})).unwrap();
    let t = tools["types"].as_array().unwrap().iter().find(|t| t["type"] == "quality").cloned().unwrap_or(Value::Null);
    assert_eq!(t["kind"], "free", "{tools}");
}
