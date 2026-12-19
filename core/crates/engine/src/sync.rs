//! Synchronising clips: Clip ▸ Synchronize (timeline clips), Merge Clips and Create
//! Multi-Camera Source Sequence (project items).
//!
//! Every method reduces a clip to an **anchor**: the media time of the clip that lines up with
//! one common instant (common time = media time − anchor).
//!
//! | method | anchor |
//! |---|---|
//! | `in` | the In point (project items: the source In mark, else the start; timeline clips: their source In) |
//! | `out` | the Out point (exclusive end) |
//! | `timecode` | −(start timecode), optionally ignoring hours |
//! | `marker` | the first clip marker (or the first one named `marker`) |
//! | `audio` | from the waveform cross-correlation against the reference clip ([`assembly_audio_dsp::sync`]) |
//!
//! `offset` (frames) shifts every clip but the reference by that much (a known delay to correct).

use assembly_audio_dsp::sync::{SyncOptions, SyncResult, find_offset, mixdown};
use assembly_project::{ItemId, ItemKind, Project, TrackItem};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::{Value, json};

use crate::{EngineError, Result, Session};

/// Sample rate audio is analysed at.
pub const ANALYSIS_RATE: u32 = 48_000;
/// Longest stretch of a clip analysed at once for audio sync (bounds memory: two such stretches at
/// [`ANALYSIS_RATE`] are in memory at a time). Longer recordings are searched block by block.
pub const MAX_ANALYSIS: Tick = Tick(30 * 60 * TICKS_PER_SECOND);
/// Most blocks searched per recording (about 24 h of audio).
const MAX_BLOCKS: usize = 58;

#[derive(Clone, Debug, PartialEq)]
pub enum Method {
    In,
    Out,
    Timecode { ignore_hours: bool },
    Marker { name: Option<String> },
    Audio,
}

impl Method {
    pub fn from_params(p: &Value) -> std::result::Result<Method, String> {
        let m = p.get("method").and_then(Value::as_str).unwrap_or("in").to_ascii_lowercase();
        Ok(match m.as_str() {
            "in" | "inpoint" | "inpoints" | "start" | "clipstart" => Method::In,
            "out" | "outpoint" | "outpoints" | "end" | "clipend" => Method::Out,
            "timecode" | "tc" => Method::Timecode { ignore_hours: p.get("ignoreHours").and_then(Value::as_bool).unwrap_or(false) },
            "marker" | "clipmarker" | "markers" => Method::Marker { name: p.get("marker").and_then(Value::as_str).map(str::to_string) },
            "audio" | "sound" | "waveform" => Method::Audio,
            o => return Err(format!("unknown sync method `{o}` (in, out, timecode, marker, audio)")),
        })
    }
    pub fn name(&self) -> &'static str {
        match self {
            Method::In => "in",
            Method::Out => "out",
            Method::Timecode { .. } => "timecode",
            Method::Marker { .. } => "marker",
            Method::Audio => "audio",
        }
    }
}

/// What syncing needs to know about one clip.
#[derive(Clone, Debug)]
pub struct SyncClip {
    pub item: ItemId,
    pub name: String,
    /// Media range the clip uses.
    pub range: TimeRange,
    /// In / Out points (media time, exclusive Out).
    pub in_point: Tick,
    pub out_point: Tick,
    /// Start timecode in ticks (0 when the media has none).
    pub timecode: Tick,
    /// Clip markers: (media time, name).
    pub markers: Vec<(Tick, String)>,
    /// Audio sync: the channel analysed (0-based; None = all channels mixed). Track Channel.
    pub channel: Option<usize>,
}

/// The media item behind an item (subclips resolve to their parent) and its subclip range.
fn media_of(p: &Project, item: ItemId) -> Option<(ItemId, &assembly_project::MediaClip, Option<TimeRange>)> {
    let it = p.item(item)?;
    match &it.kind {
        ItemKind::Media(m) => Some((item, m, None)),
        ItemKind::Subclip { parent, range, .. } => media_of(p, *parent).map(|(i, m, _)| (i, m, Some(*range))),
        _ => None,
    }
}

fn start_timecode(m: &assembly_project::MediaClip) -> Tick {
    let rate = m.frame_rate();
    m.info.start_timecode.map(|f| rate.tick_of(f)).unwrap_or(Tick::ZERO)
}

/// A project item as a sync clip (the whole media, or a subclip's range; In/Out marks).
pub fn project_clip(p: &Project, item: ItemId) -> Option<SyncClip> {
    let it = p.item(item)?;
    let (_, m, sub) = media_of(p, item)?;
    let range = sub.unwrap_or(TimeRange::new(Tick::ZERO, m.duration()));
    let rate = m.frame_rate();
    let in_point = m.mark_in.filter(|_| sub.is_none()).unwrap_or(range.start);
    let out_point = m.mark_out.filter(|_| sub.is_none()).map(|o| o + rate.frame_duration()).unwrap_or(range.end());
    Some(SyncClip {
        item,
        name: it.name.clone(),
        range,
        in_point,
        out_point,
        timecode: start_timecode(m),
        markers: m.markers.iter().map(|k| (k.start, k.name.clone())).collect(),
        channel: None,
    })
}

/// A timeline clip as a sync clip (its source range; markers of the clip and of its media).
pub fn timeline_clip(p: &Project, ti: &TrackItem) -> SyncClip {
    let media = media_of(p, ti.item);
    let range = TimeRange::from_bounds(ti.source_in, ti.source_out());
    let mut markers: Vec<(Tick, String)> = ti.markers.iter().map(|k| (k.start, k.name.clone())).collect();
    if let Some((_, m, _)) = media {
        markers.extend(m.markers.iter().map(|k| (k.start, k.name.clone())));
    }
    SyncClip {
        item: ti.item,
        name: ti.name.clone(),
        range,
        in_point: range.start,
        out_point: range.end(),
        timecode: media.map(|(_, m, _)| start_timecode(m)).unwrap_or(Tick::ZERO),
        markers,
        channel: None,
    }
}

/// Mono audio of a clip's media range at [`ANALYSIS_RATE`] (None: no audio): the first
/// [`MAX_ANALYSIS`].
pub fn clip_audio(s: &Session, c: &SyncClip) -> Option<Vec<f32>> {
    clip_audio_at(s, c, Tick::ZERO, MAX_ANALYSIS)
}

/// Up to `block` of a clip's audio from `from` into its range (None: no audio there).
fn clip_audio_at(s: &Session, c: &SyncClip, from: Tick, block: Tick) -> Option<Vec<f32>> {
    let src = s.source(c.item)?;
    if !src.info().has_audio() || from >= c.range.duration {
        return None;
    }
    let sr = ANALYSIS_RATE as i64;
    let start = (c.range.start + from).to_units_floor(sr);
    let len = (c.range.duration - from).min(block).to_units_floor(sr).max(0) as usize;
    let buf = src.audio(start, len, ANALYSIS_RATE).ok()?;
    // Track Channel: that channel alone (clips without it fall back to the mix)
    if let Some(ch) = c.channel.and_then(|k| buf.channels.get(k)) {
        return Some(ch.clone());
    }
    let chans: Vec<&[f32]> = buf.channels.iter().map(|c| c.as_slice()).collect();
    Some(mixdown(&chans))
}

/// The `channel` parameter (Track Channel, 1-based) as a 0-based channel; absent or 0 = mix.
pub fn channel_p(p: &Value) -> Option<usize> {
    p.get("channel").and_then(Value::as_u64).and_then(|c| usize::try_from(c).ok()).and_then(|c| c.checked_sub(1))
}

/// The audio offset of `b` against `a` (`b[n]` lines up with `a[n + lag]`, samples at
/// [`ANALYSIS_RATE`] from the starts of their ranges); `a_head` / `b_head` are their first `block`
/// ([`MAX_ANALYSIS`]). The heads are matched first; when that finds no reliable match (recordings
/// that started far apart, as in long podcast takes), each later block of either recording
/// (overlapping by a sixth) is matched against the other's head, and the most confident match
/// wins. Memory stays at two blocks.
fn audio_offset(s: &Session, (a, a_head): (&SyncClip, &[f32]), (b, b_head): (&SyncClip, &[f32]), block: Tick) -> Option<SyncResult> {
    let opts = SyncOptions::default();
    let first = find_offset(a_head, b_head, ANALYSIS_RATE, &opts);
    if first.is_some_and(|r| r.reliable()) || (a.range.duration <= block && b.range.duration <= block) {
        return first;
    }
    let sr = ANALYSIS_RATE as i64;
    let step = Tick(block.0 - block.0 / 6).max(Tick(1));
    let mut best = first;
    for b_is_long in [false, true] {
        let long = if b_is_long { b } else { a };
        for k in 1..=MAX_BLOCKS {
            let from = Tick(step.0.saturating_mul(k as i64));
            let Some(part) = clip_audio_at(s, long, from, block) else { break };
            let shift = from.to_units_floor(sr);
            // a block of `a` at `from`: b[n] ≈ a[from + n + L]; of `b`: b[from + n] ≈ a[n + L]
            let r = if b_is_long { find_offset(a_head, &part, ANALYSIS_RATE, &opts) } else { find_offset(&part, b_head, ANALYSIS_RATE, &opts) };
            let Some(mut r) = r else { continue };
            let d = if b_is_long { -shift } else { shift };
            r.lag += d;
            r.lag_fine += d as f64;
            if best.is_none_or(|x| r.confidence > x.confidence) {
                best = Some(r);
            }
        }
    }
    best
}

/// The outcome for one clip: its anchor, and for audio the correlation figures.
#[derive(Clone, Debug)]
pub struct Anchor {
    pub anchor: Tick,
    pub audio: Option<SyncResult>,
    /// Audio sync by loudness envelope (the waveform match was unclear): the envelopes'
    /// correlation at the lag used (0..1; 0.5 or more is a clear match).
    pub envelope: Option<f32>,
}

/// Envelope window for [`envelope_lag`]: 10 ms.
const ENV_WIN: usize = (ANALYSIS_RATE / 100) as usize;

/// The lag (samples, as [`find_offset`]: `b[n]` lines up with `a[n + lag]`) within 3 s of `near`
/// at which the 10 ms loudness envelopes of `a` and `b` correlate best, with that correlation.
/// None when nothing correlates (under 0.2).
fn envelope_lag(a: &[f32], b: &[f32], near: i64) -> Option<(i64, f32)> {
    let env = |x: &[f32]| -> Vec<f32> {
        let mut e: Vec<f32> = x.chunks_exact(ENV_WIN).map(|w| (w.iter().map(|v| v * v).sum::<f32>() / ENV_WIN as f32 + 1e-9).log10()).collect();
        let m = e.iter().sum::<f32>() / e.len().max(1) as f32;
        e.iter_mut().for_each(|v| *v -= m);
        e
    };
    let (ea, eb) = (env(a), env(b));
    let w = ENV_WIN as i64;
    let center = near.div_euclid(w);
    let mut best: Option<(i64, f32)> = None;
    for k in center - 300..=center + 300 {
        // b[j] against a[j + k]
        let (j0, j1) = ((-k).max(0), (eb.len() as i64).min(ea.len() as i64 - k));
        if j1 - j0 < 100 {
            continue;
        }
        let (mut sab, mut saa, mut sbb) = (0.0f64, 0.0f64, 0.0f64);
        for j in j0..j1 {
            let (x, y) = (eb[j as usize] as f64, ea[(j + k) as usize] as f64);
            sab += x * y;
            saa += y * y;
            sbb += x * x;
        }
        let c = (sab / (saa * sbb).sqrt().max(1e-12)) as f32;
        if best.is_none_or(|b| c > b.1) {
            best = Some((k, c));
        }
    }
    best.filter(|b| b.1 >= 0.2).map(|(k, c)| (k * w, c))
}

/// Compute the anchors of `clips` (index `reference` is the reference for audio and `offset`).
/// `offset` (ticks) moves every other clip later by that much.
pub fn anchors(s: &Session, clips: &[SyncClip], reference: usize, method: &Method, offset: Tick) -> Result<Vec<Anchor>> {
    if clips.is_empty() {
        return Err(EngineError::Other("nothing to synchronize".into()));
    }
    let hour = Tick(3600 * TICKS_PER_SECOND);
    let mut out: Vec<Anchor> = Vec::with_capacity(clips.len());
    let ref_audio = if *method == Method::Audio {
        Some(clip_audio(s, &clips[reference]).ok_or_else(|| EngineError::Other(format!("{} has no audio to synchronize by", clips[reference].name)))?)
    } else {
        None
    };
    for (i, c) in clips.iter().enumerate() {
        let a = match method {
            Method::In => Anchor { anchor: c.in_point, audio: None, envelope: None },
            Method::Out => Anchor { anchor: c.out_point, audio: None, envelope: None },
            Method::Timecode { ignore_hours } => {
                let tc = if *ignore_hours { Tick(c.timecode.0.rem_euclid(hour.0)) } else { c.timecode };
                Anchor { anchor: Tick::ZERO - tc, audio: None, envelope: None }
            }
            Method::Marker { name } => {
                let m =
                    c.markers.iter().filter(|(_, n)| name.as_deref().is_none_or(|w| n.eq_ignore_ascii_case(w))).map(|(t, _)| *t).min().ok_or_else(|| {
                        EngineError::Other(format!("{} has no clip marker{}", c.name, name.as_ref().map(|n| format!(" named “{n}”")).unwrap_or_default()))
                    })?;
                Anchor { anchor: m, audio: None, envelope: None }
            }
            Method::Audio => {
                if i == reference {
                    Anchor { anchor: c.range.start, audio: None, envelope: None }
                } else {
                    let a = ref_audio.as_deref().unwrap_or_default();
                    let b = clip_audio(s, c).ok_or_else(|| EngineError::Other(format!("{} has no audio to synchronize by", c.name)))?;
                    let mut r = audio_offset(s, (&clips[reference], a), (c, &b), MAX_ANALYSIS)
                        .ok_or_else(|| EngineError::Other(format!("{} and {} have no common audio", clips[reference].name, c.name)))?;
                    // no clear waveform match (differently processed microphones, a mix): line the
                    // loudness envelopes up near it instead
                    let mut envelope = None;
                    if !r.reliable()
                        && let Some((lag, corr)) = envelope_lag(a, &b, r.lag)
                    {
                        r.lag = lag;
                        r.lag_fine = lag as f64;
                        envelope = Some(corr);
                    }
                    // b[n] (media r0_i + n) lines up with a[n + L] (media r0_ref + n + L); with the
                    // reference anchored at r0_ref, equal common times give anchor_i = r0_i − L
                    let lag = Tick::from_units(r.lag, ANALYSIS_RATE as i64);
                    Anchor { anchor: c.range.start - lag, audio: Some(r), envelope }
                }
            }
        };
        out.push(a);
    }
    if offset != Tick::ZERO {
        for (i, a) in out.iter_mut().enumerate() {
            if i != reference {
                // later on the common timeline = smaller anchor
                a.anchor -= offset;
            }
        }
    }
    Ok(out)
}

/// Where each clip's range starts on a common timeline that begins at 0 (the earliest clip), at
/// the given frame rate (snapped to frames when `snap`).
pub fn placements(clips: &[SyncClip], anchors: &[Anchor], rate: FrameRate, snap: bool) -> Vec<Tick> {
    let raw: Vec<Tick> = clips.iter().zip(anchors).map(|(c, a)| c.range.start - a.anchor).collect();
    let min = raw.iter().copied().min().unwrap_or(Tick::ZERO);
    raw.into_iter().map(|t| if snap { rate.snap_nearest(t - min) } else { t - min }).collect()
}

/// JSON report of one sync for agents.
pub fn report(clips: &[SyncClip], anchors: &[Anchor], starts: &[Tick], rate: FrameRate) -> Value {
    Value::Array(
        clips
            .iter()
            .zip(anchors)
            .zip(starts)
            .map(|((c, a), st)| {
                json!({
                    "item": c.item.0,
                    "name": c.name,
                    "start": st.0,
                    "startFrame": rate.frame_at(*st),
                    "anchor": a.anchor.0,
                    "audio": a.audio.map(|r| {
                        let mut v = json!({"lagSamples": r.lag, "lagFine": r.lag_fine, "confidence": r.confidence, "distinct": r.distinct, "reliable": r.reliable() || a.envelope.is_some_and(|c| c >= 0.5), "inverted": r.inverted});
                        if let Some(c) = a.envelope {
                            v["envelope"] = json!((c * 100.0).round() / 100.0);
                        }
                        v
                    }),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gated noise "event" audio: bursts of 50–300 ms with pauses (not periodic).
    fn event(secs: f64, seed: u64) -> Vec<f32> {
        let n = (secs * ANALYSIS_RATE as f64) as usize;
        let mut x = seed;
        let mut rnd = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((x >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
        };
        let mut out = vec![0.0f32; n];
        let mut i = 0;
        while i < n {
            let len = ((0.05 + 0.25 * rnd().abs()) * ANALYSIS_RATE as f32) as usize;
            let amp = 0.1 + 0.4 * rnd().abs();
            for v in out.iter_mut().skip(i).take(len) {
                *v = rnd() * amp;
            }
            i += len + ((0.05 + 0.2 * rnd().abs()) * ANALYSIS_RATE as f32) as usize;
        }
        out
    }

    /// Two recordings that started 14 s apart, with 4 s analysis blocks: the heads share no audio,
    /// the block search finds the offset to the sample, in either order.
    #[test]
    fn long_recordings_sync_beyond_the_first_block() {
        let dir = std::env::temp_dir().join(format!("fc-sync-blocks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ev = event(24.0, 7);
        let sr = ANALYSIS_RATE as usize;
        let (pa, pb) = (dir.join("a.wav"), dir.join("b.wav"));
        std::fs::write(&pa, crate::voiceover::write_wav_f32(&ev, ANALYSIS_RATE)).unwrap();
        std::fs::write(&pb, crate::voiceover::write_wav_f32(&ev[14 * sr..], ANALYSIS_RATE)).unwrap();
        let mut s = Session::default();
        let r = s.execute("file.import", json!({"paths": [pa.to_string_lossy(), pb.to_string_lossy()]})).unwrap();
        let ids: Vec<ItemId> = r["items"].as_array().unwrap().iter().map(|v| ItemId(v.as_u64().unwrap())).collect();
        let (a, b) = (project_clip(&s.project, ids[0]).unwrap(), project_clip(&s.project, ids[1]).unwrap());
        let block = Tick(4 * TICKS_PER_SECOND);
        let (ah, bh) = (clip_audio_at(&s, &a, Tick::ZERO, block).unwrap(), clip_audio_at(&s, &b, Tick::ZERO, block).unwrap());
        assert!(find_offset(&ah, &bh, ANALYSIS_RATE, &SyncOptions::default()).is_none_or(|r| !r.reliable()), "the heads do not match");
        let r = audio_offset(&s, (&a, &ah), (&b, &bh), block).unwrap();
        assert!(r.reliable(), "{r:?}");
        assert_eq!(r.lag, 14 * sr as i64);
        // the late recording as the reference: the lag is negative
        let r = audio_offset(&s, (&b, &bh), (&a, &ah), block).unwrap();
        assert!(r.reliable(), "{r:?}");
        assert_eq!(r.lag, -(14 * sr as i64));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second microphone that shares no waveform with the reference (inverted, distorted, 0.5 s
    /// late) still lines up by its loudness envelope, from a guess 0.3 s off.
    #[test]
    fn envelope_lag_lines_up_differently_processed_audio() {
        let sr = ANALYSIS_RATE as usize;
        let ev = event(20.0, 3);
        let b: Vec<f32> = ev[sr / 2..].iter().map(|v| -(v * 3.0).tanh() * 0.2).collect();
        let (lag, corr) = envelope_lag(&ev, &b, (sr as i64 * 8) / 10).unwrap();
        assert!((lag - sr as i64 / 2).abs() <= ENV_WIN as i64, "{lag}");
        assert!(corr > 0.5, "{corr}");
    }

    /// Track Channel: a stereo recorder whose channel 1 is unrelated noise and channel 2 the
    /// event syncs on channel 2; analysing channel 1 finds no reliable match.
    #[test]
    fn track_channel_picks_the_analysed_channel() {
        let dir = std::env::temp_dir().join(format!("fc-sync-channel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sr = ANALYSIS_RATE as usize;
        let ev = event(8.0, 1);
        let other = event(7.0, 99);
        let stereo: Vec<f32> = (0..7 * sr).flat_map(|n| [other[n], ev[n + sr]]).collect();
        let (pa, pb) = (dir.join("ref.wav"), dir.join("rec.wav"));
        std::fs::write(&pa, crate::voiceover::write_wav_f32(&ev, ANALYSIS_RATE)).unwrap();
        std::fs::write(&pb, crate::previews::write_wav_f32(&stereo, ANALYSIS_RATE)).unwrap();
        let mut s = Session::default();
        let r = s.execute("file.import", json!({"paths": [pa.to_string_lossy(), pb.to_string_lossy()]})).unwrap();
        let ids: Vec<ItemId> = r["items"].as_array().unwrap().iter().map(|v| ItemId(v.as_u64().unwrap())).collect();
        let a = project_clip(&s.project, ids[0]).unwrap();
        let mut b = project_clip(&s.project, ids[1]).unwrap();
        let ah = clip_audio(&s, &a).unwrap();
        b.channel = channel_p(&json!({"channel": 2}));
        let r = find_offset(&ah, &clip_audio(&s, &b).unwrap(), ANALYSIS_RATE, &SyncOptions::default()).unwrap();
        assert!(r.reliable(), "{r:?}");
        assert_eq!(r.lag, sr as i64);
        b.channel = channel_p(&json!({"channel": 1}));
        assert!(find_offset(&ah, &clip_audio(&s, &b).unwrap(), ANALYSIS_RATE, &SyncOptions::default()).is_none_or(|r| !r.reliable()));
        assert_eq!(channel_p(&json!({"channel": 0})), None, "0 = mix");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
