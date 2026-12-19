//! Sample rates through nested sequences: a nested sequence's audio plays at the right speed and
//! pitch whatever its own sample rate, because it mixes at the rate of the sequence that shows it.
//! (A 44.1 kHz nest inside a 48 kHz sequence used to play 8.8 % fast and a semitone and a half sharp,
//! drifting ahead of its picture: a podcast short, 2026-12-03.)

use std::sync::Arc;

use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::{AudioStreamInfo, FrameRequest, MediaError, MediaInfo, MediaKind, MediaSource};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

use crate::SourceMap;
use crate::audio::mix_sequence;

/// Source length (s): a long timeline, so any rate slip shows as drift at the end.
const LEN: i64 = 1200;
/// The tone plays from 1 s to `LEN - 1` s of the source (silence around it marks where it starts and ends).
const HZ: i64 = 440;

/// The tone at source sample `k` of a source read at `rate`: exact phase (no float time), gated.
fn tone(k: i64, rate: i64) -> f32 {
    if k < rate || k >= (LEN - 1) * rate {
        return 0.0;
    }
    let phase = (k * HZ).rem_euclid(rate) as f64 / rate as f64;
    0.25 * (std::f64::consts::TAU * phase).sin() as f32
}

/// A stereo source recorded at `media_rate` that decodes to the tone at any requested rate.
struct ToneSource {
    info: MediaInfo,
}

impl MediaSource for ToneSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, _: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        Err(MediaError::Unsupported("audio only".into()))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        let ch: Vec<f32> = (0..frames as i64).map(|i| tone(start + i, sample_rate as i64)).collect();
        Ok(AudioBuffer { sample_rate, channels: vec![ch.clone(), ch] })
    }
}

fn secs(s: i64) -> Tick {
    Tick(s * TICKS_PER_SECOND)
}

/// The sequence to mix, and when (s) its timeline reaches source time 0.
struct Case {
    p: Project,
    map: SourceMap,
    top: ItemId,
    rate: i64,
    offset: i64,
}

/// A `seq_rate` sequence playing the tone (recorded at `media_rate`). Flat: the clip sits at 2 s.
/// Nested (`Some(inner_rate)`): the clip sits at 2 s of an `inner_rate` sequence, and that sequence
/// sits at 3 s of the top one, starting 1 s into it; source time 0 is then at 4 s.
fn case(media_rate: u32, seq_rate: u32, nested: Option<u32>) -> Case {
    let mut p = Project::new("rate");
    let mut map = SourceMap::default();
    let info = MediaInfo {
        name: "voice".into(),
        kind: MediaKind::AudioOnly,
        duration: secs(LEN),
        video: None,
        audio: Some(AudioStreamInfo { sample_rate: media_rate, channels: 2, codec: "test".into(), bits_per_sample: Some(16) }),
        container: "test".into(),
        start_timecode: None,
        file_size: None,
    };
    let clip = MediaClip {
        media: MediaRef::File { path: "/voice.wav".into() },
        info: info.clone(),
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    let media = p.add_item("voice", Label::Iris, ItemKind::Media(clip), None);
    map.0.insert(media, Arc::new(ToneSource { info }));
    let r = FrameRate::FPS_24;
    let settings = |sample_rate| SequenceSettings { sample_rate, ..SequenceSettings::default() };
    let first = p.new_sequence("first", settings(nested.unwrap_or(seq_rate)), 0, 1, None);
    let ti = p.make_track_item(media, TrackKind::Audio, secs(2), TimeRange::new(Tick::ZERO, secs(LEN)), r).unwrap();
    p.sequence_mut(first).unwrap().audio_tracks[0].items.push(ti);
    if nested.is_none() {
        return Case { p, map, top: first, rate: seq_rate as i64, offset: 2 };
    }
    let top = p.new_sequence("top", settings(seq_rate), 0, 1, None);
    let ti = p.make_track_item(first, TrackKind::Audio, secs(3), TimeRange::new(secs(1), secs(LEN + 1)), r).unwrap();
    p.sequence_mut(top).unwrap().audio_tracks[0].items.push(ti);
    Case { p, map, top, rate: seq_rate as i64, offset: 4 }
}

impl Case {
    /// Mix one second of the top sequence from `t` s and return the worst sample error against the
    /// tone where it should be (left channel), plus how many samples carried sound.
    fn check(&self, t: i64) -> (f32, usize) {
        let (start, n) = (t * self.rate, self.rate as usize);
        let b = mix_sequence(&self.p, self.p.sequence(self.top).unwrap(), start, n, &self.map);
        assert_eq!(b.sample_rate as i64, self.rate, "mixed at the sequence rate");
        let mut worst = 0f32;
        let mut loud = 0;
        for (i, got) in b.channels[0].iter().enumerate() {
            let want = tone(start + i as i64 - self.offset * self.rate, self.rate);
            worst = worst.max((got - want).abs());
            loud += usize::from(got.abs() > 1e-3);
        }
        (worst, loud)
    }
}

/// Every placement: the tone comes out sample-exact at the start, the middle and across its end
/// 20 minutes in (no pitch change, no drift), for 44.1 and 48 kHz sources in 44.1 and 48 kHz
/// sequences, flat and nested at the other rate or the same one.
#[test]
fn nested_and_flat_audio_keep_speed_pitch_and_sync_at_any_rate() {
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
        let c = case(media, seq, nested);
        let label = format!("{media} Hz source in a {seq} Hz sequence, nested at {nested:?}");
        // onset (the tone starts 1 s into the source), the middle, and the end of the tone
        for t in [c.offset, c.offset + 1, c.offset + LEN / 2, c.offset + LEN - 2, c.offset + LEN - 1] {
            let (worst, loud) = c.check(t);
            assert!(worst < 1e-4, "{label}: at {t} s the mix is off the source by up to {worst}");
            let expect_loud = t > c.offset && t < c.offset + LEN - 1;
            assert_eq!(loud > 0, expect_loud, "{label}: sound at {t} s");
        }
    }
}
