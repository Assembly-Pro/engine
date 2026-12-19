//! Exported audio keeps the source's speed and pitch through nested sequences at another sample rate.
//! A podcast short (2026-12-03): a 44.1 kHz body sequence nested in a 48 kHz final one exported its
//! voices 8.8 % fast and a semitone and a half sharp, drifting 2.8 s ahead of the picture by the end.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use assembly_engine::{Services, Session};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

struct Files(Mutex<BTreeMap<String, Vec<u8>>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.lock().unwrap().get(path).cloned().ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
    fn file_size(&self, path: &str) -> std::io::Result<u64> {
        self.0.lock().unwrap().get(path).map(|d| d.len() as u64).ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        self.0.lock().unwrap().insert(path.into(), data.to_vec());
        Ok(())
    }
    fn export_in_memory(&self) -> bool {
        true
    }
}

/// Source length (s); the 440 Hz tone plays from 1 s to `LEN - 1` s of it.
const LEN: f64 = 180.0;
const HZ: f64 = 440.0;
const FPS: FrameRate = FrameRate::FPS_29_97;

fn secs(s: f64) -> Tick {
    Tick::from_seconds_f64(s)
}

/// A mono WAV at `rate`: silence, the tone, silence.
fn tone_wav(rate: u32) -> Vec<u8> {
    let n = (LEN * rate as f64) as usize;
    let s: Vec<f32> = (0..n)
        .map(|k| {
            let t = k as f64 / rate as f64;
            if (1.0..LEN - 1.0).contains(&t) { 0.25 * (std::f64::consts::TAU * HZ * t).sin() as f32 } else { 0.0 }
        })
        .collect();
    assembly_media::wav::write_wav16(&s, 1, rate)
}

/// Export the top sequence as WAV and return (output rate, left channel, sequence start of source time 0).
/// Flat: the clip sits at 2 s of a `seq_rate` sequence. Nested: it sits at 2 s of an `inner` sequence
/// shown at 3 s of the `seq_rate` one from 1 s in, so source time 0 is at 4 s.
fn export(media_rate: u32, seq_rate: u32, nested: Option<u32>) -> (u32, Vec<f32>, f64) {
    let wav = tone_wav(media_rate);
    let pool = Session::default();
    let info = pool.media.open_bytes("voice.wav", wav.clone().into()).unwrap().info().clone();
    let mut p = Project::new("Rates");
    let clip = MediaClip {
        media: MediaRef::File { path: "/media/voice.wav".into() },
        info,
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: Vec::new(),
        offline: false,
        proxy: None,
        identity: None,
    };
    let media = p.add_item("Voice", Label::Blue, ItemKind::Media(clip), None);
    let settings = |sample_rate| SequenceSettings { width: 64, height: 36, frame_rate: FPS, sample_rate, ..Default::default() };
    let first = p.new_sequence("Body", settings(nested.unwrap_or(seq_rate)), 0, 1, None);
    let ti = p.make_track_item(media, TrackKind::Audio, secs(2.0), TimeRange::new(Tick::ZERO, secs(LEN)), FPS).unwrap();
    p.sequence_mut(first).unwrap().audio_tracks[0].items.push(ti);
    let (top, zero): (ItemId, f64) = match nested {
        None => (first, 2.0),
        Some(_) => {
            let top = p.new_sequence("Final", settings(seq_rate), 0, 1, None);
            let ti = p.make_track_item(first, TrackKind::Audio, secs(3.0), TimeRange::new(secs(1.0), secs(LEN + 1.0)), FPS).unwrap();
            p.sequence_mut(top).unwrap().audio_tracks[0].items.push(ti);
            (top, 4.0)
        }
    };
    let files = Arc::new(Files(Mutex::new(BTreeMap::from([
        ("/media/voice.wav".into(), wav),
        ("/project.assembly".into(), assembly_format::encode(&p, false).unwrap()),
    ]))));
    let mut s = Session::new(files.clone());
    s.execute("file.open", json!({"path":"/project.assembly"})).unwrap();
    s.execute("file.exportMedia", json!({"format":"wav","path":"/out.wav","wait":true,"sequence":top.0})).unwrap();
    let bytes = files.0.lock().unwrap()["/out.wav"].clone();
    let out = s.media.open_bytes("out.wav", bytes.into()).unwrap();
    let rate = out.info().audio.as_ref().unwrap().sample_rate;
    let n = (out.info().duration.seconds() * rate as f64).round() as usize;
    let left = out.audio(0, n, rate).unwrap().channels[0].clone();
    (rate, left, zero)
}

/// For 44.1 and 48 kHz sources in 44.1 and 48 kHz sequences, flat and nested at either rate, the
/// 3-minute export: is as long as its sequence, starts and stops the tone within 1 ms of where the
/// edit puts it (drift at the end far under a frame), and keeps its pitch within 0.05 %.
#[test]
fn exported_audio_keeps_speed_pitch_and_sync_through_nested_rates() {
    let mut cases = vec![];
    for media in [44_100, 48_000] {
        for seq in [44_100, 48_000] {
            cases.push((media, seq, None));
            for inner in [44_100, 48_000] {
                cases.push((media, seq, Some(inner)));
            }
        }
    }
    for (media, seq, nested) in cases {
        let label = format!("{media} Hz source in a {seq} Hz sequence, nested at {nested:?}");
        let (rate, x, zero) = export(media, seq, nested);
        assert_eq!(rate, seq, "{label}: exported at the sequence rate");
        let sr = rate as f64;
        let seq_end = FPS.snap_nearest(secs(zero + LEN)).seconds();
        let frame = 1.0 / FPS.as_f64();
        assert!((x.len() as f64 / sr - seq_end).abs() <= frame, "{label}: {} s exported for a {seq_end} s sequence", x.len() as f64 / sr);
        let loud: Vec<usize> = x.iter().enumerate().filter(|(_, v)| v.abs() > 0.02).map(|(i, _)| i).collect();
        let (on, off) = (loud[0] as f64 / sr, (*loud.last().unwrap() + 1) as f64 / sr);
        assert!((on - (zero + 1.0)).abs() < 1e-3, "{label}: tone starts at {on} s, expected {}", zero + 1.0);
        assert!((off - (zero + LEN - 1.0)).abs() < 1e-3, "{label}: tone ends at {off} s, expected {} (drift)", zero + LEN - 1.0);
        // pitch: rising zero crossings across the middle of the tone
        let (a, b) = (((zero + 2.0) * sr) as usize, ((zero + LEN - 2.0) * sr) as usize);
        let ups: Vec<usize> = (a..b).filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0).collect();
        let hz = (ups.len() - 1) as f64 / ((ups[ups.len() - 1] - ups[0]) as f64 / sr);
        assert!((hz / HZ - 1.0).abs() < 5e-4, "{label}: {hz} Hz, expected {HZ}");
    }
}
