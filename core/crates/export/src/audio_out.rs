//! The export audio path: the sequence mix at the output sample rate, folded to the output
//! channel count, with Export ▸ Effects ▸ Loudness Normalization (a BS.1770-4 measuring pass over
//! the export range, then a linear gain) and the output ceiling: a look-ahead true-peak limiter on
//! the final mix (`audio.true_peak_ceiling_dbtp`, default -1 dBTP; lower when the loudness standard
//! asks for it, and with headroom for the AAC encoder's overshoot).
//!
//! The limiter's look-ahead delays its output; [`AudioOut`] mixes that many samples ahead (silence
//! past the end of the range) and drops the first ones, so the exported audio stays aligned with
//! the picture and exactly as long as the range.

use std::sync::{Arc, Mutex};

use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::{FrameRequest, MediaInfo, MediaSource, SharedSource};

use assembly_audio_dsp::AudioEffect;
use assembly_audio_dsp::effects::Limiter;
use assembly_project::{ItemId, ItemKind, MediaRef, Project, Sequence};
use assembly_render::{AudioDspContext, SourceProvider};
use assembly_time::TimeRange;

use crate::{ExportError, ExportSettings, Result};

// Playback intentionally tolerates decode errors. Export records the failures of only the
// audio reads the mixer actually requests, including reads made on Rayon workers.
#[derive(Default)]
struct ReadStatus {
    error: Option<ExportError>,
    pending: bool,
}

struct CheckedSources<'a> {
    sources: &'a dyn SourceProvider,
    project: &'a Project,
    dsp: &'a AudioDspContext,
    status: Arc<Mutex<ReadStatus>>,
}

impl SourceProvider for CheckedSources<'_> {
    fn audio_dsp_context(&self) -> Option<&AudioDspContext> {
        Some(self.dsp)
    }

    fn source(&self, item: ItemId) -> Option<SharedSource> {
        // Opening can defer before the mixer receives a silent placeholder or no source.
        // Capture only this resolution's flag, including calls made on Rayon workers.
        let previous_pending = assembly_media::pending::take();
        let source = self.sources.source(item);
        let pending = assembly_media::pending::take();
        if previous_pending || pending {
            assembly_media::pending::mark();
        }
        if pending {
            self.status.lock().unwrap_or_else(|e| e.into_inner()).pending = true;
        }
        let source = source?;
        let context = self.project.item(item).map_or_else(
            || format!("item {item:?}"),
            |entry| {
                let path = match &entry.kind {
                    ItemKind::Media(clip) => match &clip.media {
                        MediaRef::File { path } => path.as_str(),
                        MediaRef::Generator(_) => "generated media",
                    },
                    _ => "non-file media",
                };
                format!("{} (item {item:?}, {path})", entry.name)
            },
        );
        Some(Arc::new(CheckedSource { source, context, status: self.status.clone() }))
    }
}

struct CheckedSource {
    source: SharedSource,
    context: String,
    status: Arc<Mutex<ReadStatus>>,
}

impl MediaSource for CheckedSource {
    fn info(&self) -> &MediaInfo {
        self.source.info()
    }

    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        self.source.video_frame(req)
    }

    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        // Isolate this read's pending flag from earlier reads on the same worker. The API's
        // deferred-read signal is thread-local and untyped; it takes priority for this read.
        let previous_pending = assembly_media::pending::take();
        let result = self.source.audio(start, frames, sample_rate);
        let pending = assembly_media::pending::take();
        if previous_pending || pending {
            assembly_media::pending::mark();
        }
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        status.pending |= pending;
        if !pending
            && let Err(error) = &result
            && status.error.is_none()
        {
            status.error = Some(ExportError::AudioDecode(format!("{} at sample {start}, {frames} frames, {sample_rate} Hz: {error}", self.context,)));
        }
        result
    }
}

/// The export's output limiter: look-ahead, true peak (4x oversampled detection), 80 ms release, holding
/// the mix at `ceiling_dbtp`. Below the ceiling its gain is exactly 1: quiet audio passes unchanged
/// (delayed by its latency, which [`AudioOut`] compensates).
pub fn ceiling_limiter(sample_rate: u32, channels: usize, ceiling_dbtp: f64) -> Limiter {
    let mut l = Limiter::new(sample_rate as f32, channels);
    l.set_param("ceiling", ceiling_dbtp.clamp(-24.0, 0.0) as f32);
    l.set_param("true_peak", 1.0);
    l.set_param("release", 80.0);
    l.reset();
    l
}

/// What loudness normalization measured and did.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct LoudnessReport {
    pub measured_lufs: f64,
    pub gain_db: f64,
}

pub(crate) struct AudioOut {
    project: Arc<Project>,
    dsp: AudioDspContext,
    start: i64,
    replay_needed: bool,
    /// The sequence with the output sample rate.
    seq: Sequence,
    pub sr: u32,
    pub channels: usize,
    gain: f32,
    limiter: Option<Limiter>,
    latency: i64,
    /// Next sample to mix (runs `latency` ahead of `out`).
    next_in: i64,
    /// Next sample handed out.
    pub out: i64,
    /// End of the range (samples); input past it is silence.
    end: i64,
    pub loudness: Option<LoudnessReport>,
}

impl AudioOut {
    pub fn new(project: Arc<Project>, seq: ItemId, settings: &ExportSettings, range: TimeRange) -> Result<Self> {
        let q = project.sequence(seq).ok_or(ExportError::NoSequence)?;
        let r = settings.resolve(q.settings.width, q.settings.height, q.settings.frame_rate, q.settings.sample_rate);
        let mut seq = q.clone();
        seq.settings.sample_rate = r.sample_rate;
        let sr = r.sample_rate;
        let start = range.start.to_units_floor(sr as i64);
        let end = range.end().to_units_floor(sr as i64);
        let limiter = settings.limiter_ceiling_dbtp().map(|c| ceiling_limiter(sr, r.channels as usize, c));
        let latency = limiter.as_ref().map(|l| l.latency() as i64).unwrap_or(0);
        Ok(AudioOut {
            project,
            seq,
            sr,
            channels: r.channels as usize,
            gain: 1.0,
            limiter,
            latency,
            next_in: start,
            out: start,
            end,
            loudness: None,
            dsp: AudioDspContext::default(),
            start,
            replay_needed: false,
        })
    }

    /// A deferred step has consumed processors without committing its audio. Keep the limiter,
    /// output cursors and loudness result; only private render state needs reconstruction.
    pub fn discard_pending(&mut self) {
        self.dsp.clear();
        self.replay_needed = true;
    }

    /// Recreate the exact completed calls, dropping PCM instead of touching output state.
    /// `untils` lazily supplies the export's fixed interleave boundaries, not its step batches.
    pub fn replay(&mut self, sources: &dyn SourceProvider, untils: impl Iterator<Item = i64>, cancel: &dyn Fn() -> bool) -> Result<()> {
        if !self.replay_needed {
            return Ok(());
        }
        // An earlier replay may itself have deferred or been cancelled partway through.
        self.dsp.clear();
        if self.loudness.is_some() {
            let mut pos = self.start;
            while pos < self.end {
                if cancel() {
                    return Err(ExportError::Cancelled);
                }
                let n = (self.end - pos).min(self.sr as i64) as usize;
                let _ = self.mix(pos, n, sources)?;
                pos += n as i64;
            }
        }
        let (mut next_in, mut out) = (self.start, self.start);
        for until in untils.take_while(|&until| until <= self.out) {
            let until = until.min(self.end);
            if until <= out {
                continue;
            }
            if cancel() {
                return Err(ExportError::Cancelled);
            }
            let want_in = until + self.latency;
            let _ = self.mix(next_in, (want_in - next_in).max(0) as usize, sources)?;
            next_in = want_in;
            out = until;
        }
        self.replay_needed = false;
        Ok(())
    }

    /// The loudness pass: measure the integrated loudness of the whole range and set the gain
    /// that brings it to the target. `cancel` is polled between chunks.
    pub fn measure(&mut self, settings: &ExportSettings, sources: &dyn SourceProvider, cancel: &dyn Fn() -> bool) -> Result<()> {
        let ln = &settings.effects.loudness;
        if !ln.enabled {
            return Ok(());
        }
        let mut meter = assembly_audio_dsp::LoudnessMeter::new(self.sr as f64, self.channels);
        let mut pos = self.out;
        while pos < self.end {
            if cancel() {
                return Err(ExportError::Cancelled);
            }
            let n = (self.end - pos).min(self.sr as i64) as usize;
            let buf = self.mix(pos, n, sources)?;
            let refs: Vec<&[f32]> = buf.iter().map(Vec::as_slice).collect();
            meter.process(&refs);
            pos += n as i64;
        }
        let measured = meter.integrated();
        let gain_db = ln.gain_db(measured);
        self.gain = 10f64.powf(gain_db / 20.0) as f32;
        self.loudness = Some(LoudnessReport { measured_lufs: measured, gain_db });
        Ok(())
    }

    /// Mix `n` samples from `pos`, folded to the output channels (silence past the range end).
    /// Stereo output of a 5.1 Mix is the ITU-R BS.775 downmix; 5.1 output of a stereo Mix places it
    /// on L and R; 5.1 is in L, R, C, LFE, Ls, Rs order.
    fn mix(&self, pos: i64, n: usize, sources: &dyn SourceProvider) -> Result<Vec<Vec<f32>>> {
        let status = Arc::new(Mutex::new(ReadStatus::default()));
        let checked = CheckedSources { sources, project: &self.project, dsp: &self.dsp, status: status.clone() };
        let real = (self.end - pos).clamp(0, n as i64) as usize;
        let out_ch = if self.channels == 6 { 6 } else { 2 };
        let mut st = if real > 0 {
            let layout = assembly_audio_dsp::channels::Layout::from_channels(out_ch);
            assembly_render::audio::mix_sequence_layout(&self.project, &self.seq, pos, real, &checked, layout, assembly_audio_dsp::channels::Mixdown::FrontRear)
                .channels
        } else {
            vec![Vec::new(); out_ch]
        };
        let mut status = status.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = status.error.take() {
            return Err(error);
        }
        if status.pending {
            assembly_media::pending::mark();
            return Err(ExportError::MediaPending);
        }
        st.resize(out_ch, Vec::new());
        for c in st.iter_mut() {
            c.resize(n, 0.0);
        }
        Ok(if self.channels == 1 { vec![st[0].iter().zip(&st[1]).map(|(l, r)| 0.5 * (l + r)).collect()] } else { st })
    }

    /// Output samples up to `until` (exclusive), planar; None when there is nothing new.
    pub fn pull(&mut self, until: i64, sources: &dyn SourceProvider) -> Result<Option<Vec<Vec<f32>>>> {
        Ok(self.pull_batch(&[until], sources)?.pop().flatten())
    }

    /// Decode every interleave group before advancing the limiter or sample cursors. This
    /// preserves the original mix boundaries and lets a deferred batch be retried intact.
    pub fn pull_batch(&mut self, untils: &[i64], sources: &dyn SourceProvider) -> Result<Vec<Option<Vec<Vec<f32>>>>> {
        let mut prepared = Vec::with_capacity(untils.len());
        let (mut next_in, mut out) = (self.next_in, self.out);
        for &until in untils {
            let until = until.min(self.end);
            if until <= out {
                prepared.push(None);
                continue;
            }
            let want_in = until + self.latency;
            let n_in = (want_in - next_in).max(0) as usize;
            prepared.push(Some((until, self.mix(next_in, n_in, sources)?)));
            next_in = want_in;
            out = until;
        }
        Ok(prepared.into_iter().map(|chunk| chunk.map(|(until, buf)| self.finish_pull(until, buf))).collect())
    }

    fn finish_pull(&mut self, until: i64, mut buf: Vec<Vec<f32>>) -> Vec<Vec<f32>> {
        let want_in = until + self.latency;
        let n_in = (want_in - self.next_in).max(0) as usize;
        // the first call also fills the limiter's look-ahead
        let drop = (self.latency - (self.next_in - self.out)).clamp(0, n_in as i64) as usize;
        self.next_in = want_in;
        if self.gain != 1.0 {
            buf.iter_mut().for_each(|c| c.iter_mut().for_each(|s| *s *= self.gain));
        }
        if let Some(l) = self.limiter.as_mut() {
            let mut refs: Vec<&mut [f32]> = buf.iter_mut().map(Vec::as_mut_slice).collect();
            l.process(&mut refs);
        }
        let n_out = (until - self.out) as usize;
        for c in buf.iter_mut() {
            c.drain(..drop.min(c.len()));
            c.resize(n_out, 0.0);
        }
        self.out = until;
        buf
    }

    /// Everything still to come (to the end of the range).
    pub fn rest(&mut self, sources: &dyn SourceProvider) -> Result<Option<Vec<Vec<f32>>>> {
        self.pull(self.end, sources)
    }
}

/// Interleave planar samples.
pub(crate) fn interleave(planar: &[Vec<f32>]) -> Vec<f32> {
    let n = planar.first().map_or(0, Vec::len);
    let mut out = Vec::with_capacity(n * planar.len());
    for i in 0..n {
        for c in planar {
            out.push(c[i]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{Label, MediaClip, ParamValue, SequenceSettings, TrackKind, find_effect};
    use assembly_render::SourceMap;
    use assembly_time::{FrameRate, Tick};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// True peak (dBTP) of `secs` of hot transient program (a loud near-Nyquist pair, noise bursts, impulses, the level
    /// jumping every 50 ms) after the output limiter at `ceiling`.
    /// How much broadband noise the hits carry (real mixes: much less than full-band white noise).
    const NOISE: f32 = 0.3;
    fn limited_true_peak(ceiling: f64, secs: usize) -> f64 {
        let sr = 48_000u32;
        let mut lim = ceiling_limiter(sr, 2, ceiling);
        let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
        };
        let n = sr as usize * secs;
        let block = 4800;
        let mut t = 0usize;
        while t < n + lim.latency() {
            let mut l = vec![0.0f32; block];
            let mut r = vec![0.0f32; block];
            for k in 0..block {
                let i = t + k;
                if i >= n {
                    continue;
                }
                let ts = i as f32 / sr as f32;
                // drum-like hits: decaying noise + a pitched body every 0.25 s at levels up to 4x full scale, over a
                // bright bed; the decays are what make the gain release mid-peak
                let ph = (i % (sr as usize / 4)) as f32 / sr as f32;
                let hit = 4.0 * (((i / 12000) * 7919) % 100) as f32 / 100.0;
                let env = (-ph * 40.0).exp();
                let body = (std::f32::consts::TAU * 180.0 * ph).sin();
                let bed = 0.3 * (std::f32::consts::TAU * 9_000.0 * ts).sin() + 0.05 * rnd();
                let v = hit * env * (NOISE * rnd() + 0.8 * body) + bed;
                l[k] = v;
                r[k] = 0.8 * v;
            }
            lim.process(&mut [&mut l, &mut r]);
            let skip = lim.latency().saturating_sub(t).min(block);
            out_l.extend_from_slice(&l[skip..]);
            out_r.extend_from_slice(&r[skip..]);
            t += block;
        }
        ref_true_peak(&out_l).max(ref_true_peak(&out_r))
    }

    /// A reference true-peak reading (dBTP) as ffmpeg / SciPy give it (4x, Kaiser-windowed sinc, beta 5, 10 input
    /// samples a side); our 16-tap BS.1770 meter agrees with the limiter's own detector, so it cannot see what the
    /// limiter misses. (`qc.physics` reads exports the same way.)
    fn ref_true_peak(x: &[f32]) -> f64 {
        const UP: usize = 4;
        const TAPS: isize = 10;
        let i0 = |v: f64| {
            let (mut sum, mut term, mut k) = (1.0f64, 1.0f64, 1.0f64);
            while term > 1e-12 * sum && k < 50.0 {
                term *= (v / (2.0 * k)).powi(2);
                sum += term;
                k += 1.0;
            }
            sum
        };
        let phases: Vec<Vec<f64>> = (1..UP)
            .map(|ph| {
                let f = ph as f64 / UP as f64;
                (-TAPS + 1..=TAPS)
                    .map(|k| {
                        let d = k as f64 - f;
                        let r = (d / TAPS as f64).clamp(-1.0, 1.0);
                        (std::f64::consts::PI * d).sin() / (std::f64::consts::PI * d) * i0(5.0 * (1.0 - r * r).sqrt()) / i0(5.0)
                    })
                    .collect()
            })
            .collect();
        let n = x.len() as isize;
        let mut peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
        for i in TAPS..n - TAPS {
            if x[i as usize].abs() < 0.5 && x[(i + 1) as usize].abs() < 0.5 {
                continue;
            }
            for h in &phases {
                let acc: f64 = (-TAPS + 1..=TAPS).zip(h).map(|(k, c)| f64::from(x[(i + k) as usize]) * c).sum();
                peak = peak.max(acc.abs());
            }
        }
        20.0 * peak.max(1e-12).log10()
    }

    /// The output ceiling on hot, transient program material: a long WAV of a loud mix measured -0.78 dBTP with the
    /// limiter at the -1 dBTP ceiling itself (lane D, 12-03): its gain ramps and final clip put inter-sample peaks back
    /// over. Run under the ceiling by the margin, the delivered PCM true peak stays at or under it.
    #[test]
    fn pcm_ceiling_holds_true_peak_on_hot_transient_material() {
        let s = ExportSettings { format: crate::Format::Wav, ..Default::default() };
        let target = s.true_peak_ceiling_dbtp().unwrap();
        let at_target = limited_true_peak(target, 20);
        let tp = limited_true_peak(s.limiter_ceiling_dbtp().unwrap(), 20);
        assert!(at_target > target + 0.05, "the material overshoots a limiter set at the ceiling itself: {at_target:.2}");
        assert!(tp <= target, "true peak {tp:.2} dBTP over the {target} dBTP ceiling");
    }

    struct Deferred {
        inner: SharedSource,
        armed: AtomicBool,
        pending_from: i64,
        reads: AtomicUsize,
    }

    impl MediaSource for Deferred {
        fn info(&self) -> &MediaInfo {
            self.inner.info()
        }
        fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
            self.inner.video_frame(req)
        }
        fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            if self.armed.load(Ordering::Relaxed) && start >= self.pending_from {
                assembly_media::pending::mark();
                return Err(assembly_media::MediaError::Io("replay bytes pending".into()));
            }
            self.inner.audio(start, frames, sample_rate)
        }
    }

    fn fixture(loudness: bool, nested: bool) -> (Arc<Project>, ItemId, ItemId, ExportSettings, SourceMap) {
        let pcm: Vec<f32> = (0..384_000)
            .flat_map(|i| {
                let value = ((i % 173) as f32 - 86.0) / 256.0;
                [value, -value]
            })
            .collect();
        let source = assembly_media::open_bytes("dsp.wav", crate::write_wav(&pcm, 2, 48_000, 16).into(), &[]).unwrap();
        let mut project = Project::new("DSP replay");
        let item = project.add_item(
            "dsp.wav",
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::File { path: "dsp.wav".into() },
                info: source.info().clone(),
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
        let seq_settings = SequenceSettings { width: 16, height: 16, frame_rate: FrameRate::FPS_24, ..Default::default() };
        let seq = project.new_sequence("source", seq_settings.clone(), 0, 1, None);
        let mut clip =
            project.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(8.0)), FrameRate::FPS_24).unwrap();
        let mut effect = find_effect("delay").unwrap().instance();
        for (key, value) in [("delay", 1.8), ("feedback", 95.0), ("mix", 100.0)] {
            effect.param_mut(key).unwrap().value = ParamValue::Float(value);
        }
        clip.effects.push(effect.clone());
        let sequence = project.sequence_mut(seq).unwrap();
        sequence.audio_tracks[0].items.push(clip);
        sequence.audio_tracks[0].effects.push(effect);
        let seq = if nested {
            let outer = project.new_sequence("outer", seq_settings, 0, 1, None);
            let clip =
                project.make_track_item(seq, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(8.0)), FrameRate::FPS_24).unwrap();
            project.sequence_mut(outer).unwrap().audio_tracks[0].items.push(clip);
            outer
        } else {
            seq
        };
        let mut settings = ExportSettings::default();
        settings.effects.loudness.enabled = loudness;
        let mut sources = SourceMap::default();
        sources.0.insert(item, source);
        (Arc::new(project), seq, item, settings, sources)
    }

    fn range() -> TimeRange {
        TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(8.0))
    }

    fn boundaries() -> impl Iterator<Item = i64> {
        (1..=12).map(|group| group * 32_000)
    }

    fn commit_prefix(audio: &mut AudioOut, settings: &ExportSettings, sources: &dyn SourceProvider) {
        audio.measure(settings, sources, &|| false).unwrap();
        for until in boundaries().take(6) {
            audio.pull(until, sources).unwrap();
        }
    }

    #[test]
    fn cancellation_during_replay_keeps_committed_limiter_and_cursors() {
        let (project, seq, _, settings, sources) = fixture(true, false);
        let mut healthy = AudioOut::new(project.clone(), seq, &settings, range()).unwrap();
        let mut retry = AudioOut::new(project, seq, &settings, range()).unwrap();
        commit_prefix(&mut healthy, &settings, &sources);
        commit_prefix(&mut retry, &settings, &sources);
        let expected = healthy.pull(256_000, &sources).unwrap();
        let state = (retry.out, retry.next_in, retry.gain, retry.loudness);
        retry.discard_pending();
        let checks = AtomicUsize::new(0);
        assert!(matches!(retry.replay(&sources, boundaries(), &|| checks.fetch_add(1, Ordering::Relaxed) >= 1), Err(ExportError::Cancelled)));
        assert!(retry.replay_needed);
        assert_eq!((retry.out, retry.next_in, retry.gain, retry.loudness), state);
        retry.replay(&sources, boundaries(), &|| false).unwrap();
        assert_eq!(retry.pull(256_000, &sources).unwrap(), expected);
    }

    fn pending_replay(loudness: bool) {
        let (project, seq, item, settings, mut sources) = fixture(loudness, true);
        let mut healthy = AudioOut::new(project.clone(), seq, &settings, range()).unwrap();
        let mut retry = AudioOut::new(project, seq, &settings, range()).unwrap();
        commit_prefix(&mut healthy, &settings, &sources);
        commit_prefix(&mut retry, &settings, &sources);
        let expected = healthy.pull(256_000, &sources).unwrap();
        let deferred = Arc::new(Deferred { inner: sources.0[&item].clone(), armed: AtomicBool::new(true), pending_from: 48_000, reads: AtomicUsize::new(0) });
        sources.0.insert(item, deferred.clone());
        let state = (retry.out, retry.next_in, retry.gain, retry.loudness);
        retry.discard_pending();
        for _ in 0..2 {
            assert!(matches!(retry.replay(&sources, boundaries(), &|| false), Err(ExportError::MediaPending)));
            assert!(retry.replay_needed);
            assert_eq!((retry.out, retry.next_in, retry.gain, retry.loudness), state);
            let _ = assembly_media::pending::take();
        }
        deferred.armed.store(false, Ordering::Relaxed);
        retry.replay(&sources, boundaries(), &|| false).unwrap();
        assert_eq!(retry.pull(256_000, &sources).unwrap(), expected);
    }

    #[test]
    fn nested_pending_during_completed_loudness_replay_is_repeatable() {
        pending_replay(true);
    }

    #[test]
    fn nested_pending_during_committed_history_replay_without_loudness_is_repeatable() {
        pending_replay(false);
    }

    #[test]
    fn replay_skips_video_boundaries_with_no_committed_audio() {
        let (project, seq, item, settings, mut sources) = fixture(false, false);
        let deferred = Arc::new(Deferred { inner: sources.0[&item].clone(), armed: AtomicBool::new(false), pending_from: 0, reads: AtomicUsize::new(0) });
        sources.0.insert(item, deferred.clone());
        let mut audio = AudioOut::new(project, seq, &settings, range()).unwrap();
        audio.discard_pending();
        audio.replay(&sources, boundaries(), &|| false).unwrap();
        assert_eq!(deferred.reads.load(Ordering::Relaxed), 0);
        assert_eq!(audio.out, 0);
        assert_eq!(audio.next_in, 0);
    }

    #[test]
    fn replay_preserves_fractional_rate_boundaries_from_nonzero_origin() {
        let (project, seq, _, settings, sources) = fixture(true, false);
        let rate = FrameRate::FPS_29_97;
        let start_frame = 7;
        let range = TimeRange::from_bounds(rate.tick_of(start_frame), Tick::from_seconds_f64(8.0));
        let untils = || (1..=12).map(|group| rate.tick_of(start_frame + group * 16).to_units_floor(48_000));
        let mut healthy = AudioOut::new(project.clone(), seq, &settings, range).unwrap();
        let mut retry = AudioOut::new(project, seq, &settings, range).unwrap();
        for audio in [&mut healthy, &mut retry] {
            audio.measure(&settings, &sources, &|| false).unwrap();
            for until in untils().take(8) {
                audio.pull(until, &sources).unwrap();
            }
        }
        let next = untils().nth(9).unwrap();
        let expected = healthy.pull(next, &sources).unwrap();
        retry.discard_pending();
        retry.replay(&sources, untils(), &|| false).unwrap();
        assert_eq!(retry.pull(next, &sources).unwrap(), expected);
    }

    #[test]
    fn exports_do_not_consume_each_others_or_playbacks_processors() {
        let (project, seq, item, settings, sources) = fixture(false, false);
        let mut healthy = AudioOut::new(project.clone(), seq, &settings, range()).unwrap();
        let mut first = AudioOut::new(project.clone(), seq, &settings, range()).unwrap();
        let mut second = AudioOut::new(project.clone(), seq, &settings, range()).unwrap();
        commit_prefix(&mut healthy, &settings, &sources);
        commit_prefix(&mut first, &settings, &sources);
        let expected = healthy.pull(256_000, &sources).unwrap();
        let mut silent = SourceMap::default();
        silent.0.insert(item, assembly_media::open_bytes("silent.wav", crate::write_wav(&vec![0.0; 768_000], 2, 48_000, 16).into(), &[]).unwrap());
        commit_prefix(&mut second, &settings, &silent);
        assembly_render::audio::mix_sequence(&project, project.sequence(seq).unwrap(), 0, 192_000, &silent);
        second.discard_pending();
        second.replay(&silent, boundaries(), &|| false).unwrap();
        assert_eq!(first.pull(256_000, &sources).unwrap(), expected);
    }
}
