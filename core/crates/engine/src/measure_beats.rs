//! Music beats from plain DSP (no models): tempo, beat times, bar starts (downbeats), strong onsets
//! and section changes, for cutting a montage on the beat ([`crate::measure`] wraps it as `media.beats`).
//!
//! 1. Onset strength: a 1024-point STFT (hop 256 at 22.05 kHz, ~11.6 ms), magnitudes pooled into 24
//!    log-spaced bands, log-compressed; the spectral flux (rises only) minus its local mean.
//! 2. Tempo: autocorrelation of the onset strength in 8 s windows, summed, weighted towards 120 BPM
//!    (log-normal, one octave wide), the best lag refined to a fraction of a frame.
//! 3. Beats: dynamic programming over the onset strength (Ellis 2007): each beat is an onset,
//!    spaced about one period from the one before.
//! 4. Bars: 4/4 assumed; the beat phase whose beats carry the most low-band (kick / bass) onsets.
//! 5. Sections: per bar, the band levels; a change where the 4 bars after differ most from the 4 before.
//! 6. Hits: the biggest jumps in loudness at an onset (a crash, a drop, a hit after a pause), and the
//!    loudest stretch: facts for "land it on the big moment", without a loudness script.

use assembly_audio_dsp::fft::Fft;

/// Analysis sample rate, STFT size and hop.
pub const SR: u32 = 22_050;
const N: usize = 1024;
const HOP: usize = 256;
const BANDS: usize = 24;
/// Bands below this (Hz) are the "low" (kick / bass) onsets used for bar starts.
const LOW_HZ: f32 = 180.0;
/// Tempo search range (BPM) and the prior's centre.
const MIN_BPM: f64 = 50.0;
const MAX_BPM: f64 = 220.0;
const PRIOR_BPM: f64 = 120.0;
/// Lag of the onset strength behind the sound (seconds), taken off every time. Measured on known-tempo
/// tracks (RESULTS.md, measure-20261202): 3-5 ms with centred frames, so none.
const ONSET_LAG: f64 = 0.0;

/// Frames per second of the onset strength.
pub fn frame_rate() -> f64 {
    f64::from(SR) / HOP as f64
}

/// The onset strength of mono samples at [`SR`]: (all bands, low bands), one value per hop.
pub struct Onsets {
    pub all: Vec<f32>,
    pub low: Vec<f32>,
    /// Log band levels per frame (for sections).
    pub bands: Vec<[f32; BANDS]>,
    /// RMS level (dBFS) per frame.
    pub db: Vec<f32>,
}

fn band_edges() -> [usize; BANDS + 1] {
    let (lo, hi) = (40.0f64, 10_000.0f64);
    let mut e = [0usize; BANDS + 1];
    for (i, x) in e.iter_mut().enumerate() {
        let f = lo * (hi / lo).powf(i as f64 / BANDS as f64);
        *x = ((f * N as f64 / f64::from(SR)).round() as usize).clamp(1, N / 2);
    }
    // every band at least one bin wide
    for i in 1..e.len() {
        if e[i] <= e[i - 1] {
            e[i] = (e[i - 1] + 1).min(N / 2);
        }
    }
    e
}

/// Streams samples in and keeps the onset strength (frames centred on `k * HOP`).
pub struct OnsetMaker {
    fft: Fft,
    window: Vec<f32>,
    edges: [usize; BANDS + 1],
    low_bands: usize,
    buf: Vec<f32>,
    prev: Option<[f32; BANDS]>,
    out: Onsets,
}

impl Default for OnsetMaker {
    fn default() -> Self {
        Self::new()
    }
}

impl OnsetMaker {
    pub fn new() -> Self {
        let window = (0..N).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N as f64).cos()) as f32).collect();
        let edges = band_edges();
        let low_hz_bin = (f64::from(LOW_HZ) * N as f64 / f64::from(SR)) as usize;
        let low_bands = edges.iter().skip(1).take_while(|e| **e <= low_hz_bin.max(2)).count().max(1);
        // centre the first frame on sample 0
        Self {
            fft: Fft::new(N),
            window,
            edges,
            low_bands,
            buf: vec![0.0; N / 2],
            prev: None,
            out: Onsets { all: vec![], low: vec![], bands: vec![], db: vec![] },
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.buf.extend_from_slice(samples);
        let (mut re, mut im) = (vec![0f32; N], vec![0f32; N]);
        let mut used = 0;
        while self.buf.len() >= used + N {
            let frame = &self.buf[used..used + N];
            let mut sq = 0f32;
            for i in 0..N {
                re[i] = frame[i] * self.window[i];
                im[i] = 0.0;
                sq += frame[i] * frame[i];
            }
            self.fft.forward(&mut re, &mut im);
            let mut bands = [0f32; BANDS];
            for (b, v) in bands.iter_mut().enumerate() {
                let (a, z) = (self.edges[b], self.edges[b + 1].max(self.edges[b] + 1));
                let mut m = 0f32;
                for k in a..z.min(N / 2) {
                    m += (re[k] * re[k] + im[k] * im[k]).sqrt();
                }
                *v = (1.0 + 100.0 * m / (z - a) as f32).ln();
            }
            let (mut all, mut low) = (0f32, 0f32);
            if let Some(p) = &self.prev {
                for b in 0..BANDS {
                    let d = (bands[b] - p[b]).max(0.0);
                    all += d;
                    if b < self.low_bands {
                        low += d;
                    }
                }
            }
            self.prev = Some(bands);
            self.out.all.push(all);
            self.out.low.push(low);
            self.out.bands.push(bands);
            self.out.db.push(10.0 * (sq / N as f32 + 1e-12).log10());
            used += HOP;
        }
        self.buf.drain(..used);
    }

    /// The onset strengths with their local mean (~0.5 s) taken out, rises kept.
    pub fn finish(mut self) -> Onsets {
        self.out.all = detrend(&self.out.all, 21);
        self.out.low = detrend(&self.out.low, 21);
        self.out
    }
}

fn detrend(x: &[f32], half: usize) -> Vec<f32> {
    let n = x.len();
    let mut pre = vec![0f64; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + f64::from(x[i]);
    }
    (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(n));
            let mean = (pre[b] - pre[a]) / (b - a).max(1) as f64;
            (f64::from(x[i]) - mean).max(0.0) as f32
        })
        .collect()
}

/// Tempo: (period in frames, BPM, confidence 0-1). None: too short or no pulse.
pub fn tempo(env: &[f32]) -> Option<(f64, f64, f64)> {
    let fr = frame_rate();
    let (min_lag, max_lag) = ((60.0 * fr / MAX_BPM).floor() as usize, (60.0 * fr / MIN_BPM).ceil() as usize);
    if env.len() < max_lag * 2 + 2 {
        return None;
    }
    let win = ((8.0 * fr) as usize).max(max_lag * 2 + 2).min(env.len());
    let mut ac = vec![0f64; max_lag + 2];
    let mut start = 0;
    loop {
        let w = &env[start..(start + win).min(env.len())];
        if w.len() < max_lag + 2 {
            break;
        }
        let e0: f64 = w.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>().max(1e-12);
        for (lag, a) in ac.iter_mut().enumerate().take(max_lag + 2) {
            let s: f64 = w.iter().zip(w.iter().skip(lag)).map(|(x, y)| f64::from(*x) * f64::from(*y)).sum();
            *a += s / e0;
        }
        start += win / 2;
        if start + max_lag + 2 > env.len() {
            break;
        }
    }
    let weight = |lag: f64| {
        let bpm = 60.0 * fr / lag;
        let z = (bpm / PRIOR_BPM).log2();
        (-0.5 * z * z).exp()
    };
    let mut best = (0usize, f64::MIN);
    for lag in min_lag.max(1)..=max_lag {
        let v = ac[lag] * weight(lag as f64);
        if v > best.1 {
            best = (lag, v);
        }
    }
    let lag = best.0;
    if lag == 0 || best.1 <= 0.0 {
        return None;
    }
    // parabolic refinement
    let (y0, y1, y2) = (ac[lag - 1], ac[lag], ac[lag + 1]);
    let den = y0 - 2.0 * y1 + y2;
    let off = if den.abs() > 1e-12 { (0.5 * (y0 - y2) / den).clamp(-0.5, 0.5) } else { 0.0 };
    let period = lag as f64 + off;
    // confidence: the peak against the average of the searched lags
    let mean = ac[min_lag.max(1)..=max_lag].iter().sum::<f64>() / (max_lag - min_lag.max(1) + 1) as f64;
    let conf = if ac[lag] > 0.0 { ((ac[lag] - mean) / ac[lag]).clamp(0.0, 1.0) } else { 0.0 };
    Some((period, 60.0 * fr / period, conf))
}

/// Beat frames (dynamic programming, tightness 100), first to last.
pub fn track(env: &[f32], period: f64) -> Vec<usize> {
    let n = env.len();
    if n == 0 || period < 2.0 {
        return vec![];
    }
    let sd = {
        let m = env.iter().map(|v| f64::from(*v)).sum::<f64>() / n as f64;
        (env.iter().map(|v| (f64::from(*v) - m).powi(2)).sum::<f64>() / n as f64).sqrt().max(1e-9)
    };
    // local score: onset strength smoothed with a Gaussian ~period/32 wide
    let half = period.round() as i64;
    let kernel: Vec<f64> = (-half..=half).map(|t| (-0.5 * (t as f64 * 32.0 / period).powi(2)).exp()).collect();
    let local: Vec<f64> = (0..n as i64)
        .map(|i| kernel.iter().enumerate().map(|(k, w)| env.get((i + k as i64 - half) as usize).map_or(0.0, |v| f64::from(*v) / sd) * w).sum::<f64>())
        .collect();
    let (lo, hi) = ((period / 2.0).round() as usize, (period * 2.0).round() as usize);
    let mut cum = vec![0f64; n];
    let mut back = vec![usize::MAX; n];
    for i in 0..n {
        let mut best = (0.0f64, usize::MAX);
        let mut first = true;
        for d in lo.max(1)..=hi {
            let Some(j) = i.checked_sub(d) else { break };
            let pen = -100.0 * ((d as f64) / period).ln().powi(2);
            let v = cum[j] + pen;
            if first || v > best.0 {
                best = (v, j);
                first = false;
            }
        }
        cum[i] = local[i] + if best.1 == usize::MAX { 0.0 } else { best.0 };
        back[i] = best.1;
    }
    // the last beat: the best local maximum in the last period
    let from = n.saturating_sub(period.ceil() as usize + 1);
    let Some(mut i) = (from..n).max_by(|a, b| cum[*a].total_cmp(&cum[*b])) else { return vec![] };
    let mut beats = vec![i];
    while back[i] != usize::MAX {
        i = back[i];
        beats.push(i);
    }
    beats.reverse();
    // drop weak beats at either end (silence before / after the music)
    let strength = |b: usize| local.get(b).copied().unwrap_or(0.0);
    let med = {
        let mut v: Vec<f64> = beats.iter().map(|b| strength(*b)).collect();
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    let keep = |b: &usize| strength(*b) >= 0.25 * med;
    let first = beats.iter().position(keep).unwrap_or(beats.len());
    let last = beats.iter().rposition(keep).map_or(0, |x| x + 1);
    if first >= last {
        return vec![];
    }
    beats[first..last].to_vec()
}

/// The beat index (0-3) that starts each 4/4 bar, and how clearly (0-1).
pub fn bar_phase(on: &Onsets, beats: &[usize]) -> (usize, f64) {
    let at = |v: &[f32], b: usize| (b.saturating_sub(2)..=(b + 2)).filter_map(|i| v.get(i)).fold(0f32, |m, x| m.max(*x));
    let mut sums = [0f64; 4];
    for (k, b) in beats.iter().enumerate() {
        // low band (kick, bass) plus a little of everything: a downbeat is where the bar's weight sits
        sums[k % 4] += f64::from(at(&on.low, *b)) + 0.25 * f64::from(at(&on.all, *b));
    }
    let (best, top) = sums.iter().enumerate().fold((0usize, f64::MIN), |a, (i, v)| if *v > a.1 { (i, *v) } else { a });
    let rest = (sums.iter().sum::<f64>() - top) / 3.0;
    (best, if top > 0.0 { ((top - rest) / top).clamp(0.0, 1.0) } else { 0.0 })
}

/// Mean power of frames [a, b) in dB.
fn level(db: &[f32], a: usize, b: usize) -> f64 {
    let (a, b) = (a.min(db.len()), b.min(db.len()));
    if b <= a {
        return -120.0;
    }
    let p: f64 = db[a..b].iter().map(|x| 10f64.powf(f64::from(*x) / 10.0)).sum::<f64>() / (b - a) as f64;
    10.0 * (p + 1e-12).log10()
}

/// Hits: onsets where the sound jumps louder, (frame, jump dB), the `max` biggest jumps, by time. An onset
/// counts when it is the largest within ±0.25 s; its jump is the level over the 0.3 s after it against the
/// 1-0.1 s before it. A hit jumps 3 dB or more and 4 dB more than the track's typical onset (so a pulse at
/// an even level is no hit, a crash after a pause or the drop into a louder part is).
pub fn hits(on: &Onsets, max: usize) -> Vec<(usize, f64)> {
    let fr = frame_rate();
    let (r, pre, gap, post) = ((0.25 * fr) as usize, (1.0 * fr) as usize, (0.1 * fr) as usize, (0.3 * fr) as usize);
    let env = &on.all;
    let all: Vec<(usize, f64)> = (pre..env.len().saturating_sub(post))
        .filter(|&i| env[i] > 0.0 && (i - r..(i + r + 1).min(env.len())).all(|j| env[j] < env[i] || (j >= i && env[j] <= env[i])))
        .map(|i| (i, level(&on.db, i, i + post) - level(&on.db, i - pre, i - gap)))
        .collect();
    let mut jumps: Vec<f64> = all.iter().map(|h| h.1).collect();
    jumps.sort_by(f64::total_cmp);
    let floor = jumps.get(jumps.len() / 2).map_or(3.0, |m| (m + 4.0).max(3.0));
    let mut out: Vec<(usize, f64)> = all.into_iter().filter(|h| h.1 >= floor).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(max);
    out.sort_by_key(|h| h.0);
    out
}

/// The loudest stretch (frames): the loudest 4 s in 0.5 s blocks, grown while the blocks next to it stay
/// within 3 dB of it; its start moves onto a hit within one block. None: shorter than 4 s.
pub fn loudest(on: &Onsets, hits: &[(usize, f64)]) -> Option<(usize, usize)> {
    let n = (0.5 * frame_rate()).round() as usize;
    let lv: Vec<f64> = (0..on.db.len() / n).map(|k| level(&on.db, k * n, (k + 1) * n)).collect();
    let w = 8;
    if lv.len() < w {
        return None;
    }
    let pw: Vec<f64> = lv.iter().map(|x| 10f64.powf(x / 10.0)).collect();
    let (k, top) = (0..=lv.len() - w).map(|k| (k, pw[k..k + w].iter().sum::<f64>() / w as f64)).fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
    let floor = 10.0 * top.log10() - 3.0;
    let (mut a, mut b) = (k, k + w);
    while a > 0 && lv[a - 1] >= floor {
        a -= 1;
    }
    while b < lv.len() && lv[b] >= floor {
        b += 1;
    }
    let start = hits.iter().map(|h| h.0).filter(|f| f.abs_diff(a * n) <= n).min_by_key(|f| f.abs_diff(a * n)).unwrap_or(a * n);
    Some((start, b * n))
}

/// Section changes at bar starts: (bar index, level change in dB). `bars` = frame of each bar start.
pub fn sections(on: &Onsets, bars: &[usize]) -> Vec<(usize, f64)> {
    const W: usize = 4;
    if bars.len() < 2 * W + 1 {
        return vec![];
    }
    // per bar: mean band levels and mean loudness
    let feat: Vec<([f64; BANDS], f64)> = bars
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1].max(w[0] + 1));
            let mut f = [0f64; BANDS];
            let mut db = 0f64;
            let mut k = 0usize;
            for i in a..b.min(on.bands.len()) {
                for (x, y) in f.iter_mut().zip(on.bands[i].iter()) {
                    *x += f64::from(*y);
                }
                db += f64::from(on.db.get(i).copied().unwrap_or(-120.0));
                k += 1;
            }
            let k = k.max(1) as f64;
            f.iter_mut().for_each(|x| *x /= k);
            (f, db / k)
        })
        .collect();
    let mean = |r: std::ops::Range<usize>| {
        let mut f = [0f64; BANDS];
        let mut db = 0f64;
        let n = r.len().max(1) as f64;
        for (x, d) in &feat[r] {
            for (a, b) in f.iter_mut().zip(x) {
                *a += b / n;
            }
            db += d / n;
        }
        (f, db)
    };
    let mut nov = vec![0f64; feat.len()];
    let mut ddb = vec![0f64; feat.len()];
    for j in W..=feat.len().saturating_sub(W) {
        let (a, da) = mean(j - W..j);
        let (b, db) = mean(j..j + W);
        let dist = a.iter().zip(&b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt();
        nov[j] = dist;
        ddb[j] = db - da;
    }
    let vals: Vec<f64> = nov.iter().copied().filter(|v| *v > 0.0).collect();
    if vals.is_empty() {
        return vec![];
    }
    let m = vals.iter().sum::<f64>() / vals.len() as f64;
    let sd = (vals.iter().map(|v| (v - m).powi(2)).sum::<f64>() / vals.len() as f64).sqrt();
    let thr = m + 1.0 * sd;
    let mut out: Vec<(usize, f64)> = Vec::new();
    for j in W..=feat.len().saturating_sub(W) {
        let local_max = (j.saturating_sub(W)..(j + W + 1).min(nov.len())).all(|k| nov[k] <= nov[j]);
        if nov[j] > thr && local_max && out.last().is_none_or(|(p, _)| j >= p + 2 * W) {
            out.push((j, ddb[j]));
        }
    }
    out
}

/// Seconds of a frame (onset lag taken out).
pub fn seconds(frame: f64) -> f64 {
    (frame / frame_rate() - ONSET_LAG).max(0.0)
}

/// Cut points: every `every`-th beat from the first bar start, no shot shorter than `min_shot` s
/// (the step grows in whole multiples of `every` until shots are long enough). Returns (cuts, step).
pub fn cuts(beat_s: &[f64], first_bar: usize, every: usize, min_shot: f64) -> (Vec<f64>, usize) {
    let every = every.max(1);
    let period = if beat_s.len() >= 2 {
        (beat_s.last().copied().unwrap_or(0.0) - beat_s.first().copied().unwrap_or(0.0)) / (beat_s.len() - 1) as f64
    } else {
        return (beat_s.to_vec(), every);
    };
    let mut step = every;
    while (step as f64) * period + 1e-9 < min_shot && step < 4096 {
        step += every;
    }
    let mut out = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for t in beat_s.iter().skip(first_bar.min(beat_s.len())).step_by(step) {
        if *t - last + 1e-9 >= min_shot {
            out.push(*t);
            last = *t;
        }
    }
    (out, step)
}
