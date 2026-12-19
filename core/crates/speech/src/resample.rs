//! Band-limited resampling to the model's 16 kHz (windowed sinc, Blackman window).
//!
//! The media pool's own rate conversion is linear interpolation (fine for playback, but it
//! aliases: 48 kHz speech read at 16 kHz came out 26 dB away from a proper conversion, and the
//! model then dropped capitals and punctuation for whole stretches). So transcription reads the
//! audio at its native rate and converts it here.

/// Zero crossings of the sinc on each side (quality vs speed; 16 keeps aliasing below -60 dB).
const ZEROS: usize = 16;
/// Kernel table resolution per zero crossing.
const RES: usize = 256;

fn blackman(x: f64) -> f64 {
    // x in [-1, 1]
    let t = std::f64::consts::PI * (x + 1.0);
    0.42 - 0.5 * t.cos() + 0.08 * (2.0 * t).cos()
}

/// `input` at `from` Hz to `to` Hz. Output sample `j` sits at input position `j * from / to`.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || from == 0 || to == 0 || input.is_empty() {
        return input.to_vec();
    }
    let ratio = f64::from(from) / f64::from(to);
    // cutoff (in input-sample units) a little under the lower Nyquist
    let fc = 0.97 * (1.0 / ratio).min(1.0);
    // half width in input samples
    let half = ZEROS as f64 / fc;
    // kernel h(d) = fc * sinc(fc * d) * window(d / half), tabulated over d in [0, half]
    let n_tab = ZEROS * RES + 2;
    let table: Vec<f32> = (0..n_tab)
        .map(|i| {
            let d = i as f64 / RES as f64 / fc; // input samples
            if d >= half {
                return 0.0;
            }
            let x = std::f64::consts::PI * fc * d;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
            (fc * sinc * blackman(d / half)) as f32
        })
        .collect();
    let kernel = |d: f64| -> f32 {
        let p = d.abs() * fc * RES as f64;
        let i = p as usize;
        let f = (p - i as f64) as f32;
        let a = table.get(i).copied().unwrap_or(0.0);
        let b = table.get(i + 1).copied().unwrap_or(0.0);
        a + (b - a) * f
    };
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    let hw = half.ceil() as i64;
    let n = input.len() as i64;
    (0..out_len)
        .map(|j| {
            let t = j as f64 * ratio;
            let c = t.floor() as i64;
            let (lo, hi) = ((c - hw + 1).max(0), (c + hw).min(n - 1));
            let mut acc = 0.0f32;
            for k in lo..=hi {
                acc += input.get(k as usize).copied().unwrap_or(0.0) * kernel(t - k as f64);
            }
            acc
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: u32, secs: f64) -> Vec<f32> {
        (0..(secs * f64::from(rate)) as usize).map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin() as f32 * 0.5).collect()
    }

    fn rms(v: &[f32]) -> f64 {
        (v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / v.len().max(1) as f64).sqrt()
    }

    #[test]
    fn speech_band_passes_and_matches_a_direct_tone() {
        for from in [48_000, 44_100, 32_000, 22_050, 8_000] {
            let out = resample(&tone(1000.0, from, 1.0), from, 16_000);
            assert_eq!(out.len(), 16_000, "{from}");
            let want = tone(1000.0, 16_000, 1.0);
            // middle half (edges lack context)
            let err: Vec<f32> = out[4000..12000].iter().zip(&want[4000..12000]).map(|(a, b)| a - b).collect();
            let db = 20.0 * (rms(&err) / rms(&want[4000..12000])).log10();
            assert!(db < -40.0, "{from} Hz: {db:.1} dB off");
        }
    }

    #[test]
    fn content_above_8k_does_not_fold_back() {
        // 11 kHz at 48 kHz would alias to 5 kHz with linear interpolation
        let out = resample(&tone(11_000.0, 48_000, 1.0), 48_000, 16_000);
        let db = 20.0 * (rms(&out[2000..14000]) / 0.354).log10();
        assert!(db < -50.0, "aliasing at {db:.1} dB");
    }

    #[test]
    fn same_rate_and_empty_are_untouched() {
        assert_eq!(resample(&[0.1, 0.2], 16_000, 16_000), vec![0.1, 0.2]);
        assert!(resample(&[], 48_000, 16_000).is_empty());
        assert_eq!(resample(&[0.5; 10], 0, 16_000).len(), 10);
    }
}
