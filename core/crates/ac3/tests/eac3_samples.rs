//! E-AC-3 from real (Dolby-encoded) streams, against ffmpeg's decode: the FFmpeg FATE suite's
//! E-AC-3 samples (https://fate-suite.ffmpeg.org/eac3/), which use what ffmpeg's own encoder never
//! writes: one-block frames, frame exponent strategies across most of Table E2.14 (23 of its 32
//! rows in `matrix2_commentary1_stereo_192_small`), spectral extension and the adaptive hybrid
//! transform. The streams are not committed (third-party content, test input only): put them in a
//! folder and set `ASSEMBLY_EAC3_SAMPLES` (the test skips otherwise).
//!
//! Criterion: zero-bit mantissas carry decoder-specific dither (A/52 §7.3.4), and these clips are
//! quiet, so the SNR against ffmpeg must be within 4 dB of the SNR between two of our own decodes
//! with different dither seeds (independent dither noises add 3 dB). Streams using spectral
//! extension / the adaptive hybrid transform must be refused with the clear error.

use std::path::Path;
use std::process::Command;

fn frames(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut p = 0;
    while let Ok(h) = assembly_ac3::parse_header(&data[p..]) {
        if h.frame_bytes == 0 || p + h.frame_bytes > data.len() {
            break;
        }
        out.push(&data[p..p + h.frame_bytes]);
        p += h.frame_bytes;
    }
    out
}

/// Our decode of the independent substream (channels × samples), or the error.
fn ours(data: &[u8], seed: Option<u32>) -> Result<Vec<Vec<f32>>, String> {
    let mut dec = assembly_ac3::Decoder::new();
    if let Some(s) = seed {
        dec.set_dither_seed(s);
    }
    let mut out: Vec<Vec<f32>> = Vec::new();
    for fr in frames(data) {
        let h = assembly_ac3::parse_header(fr).map_err(|e| e.to_string())?;
        if !h.independent() {
            continue;
        }
        let d = dec.decode(fr).map_err(|e| e.to_string())?;
        out.resize(d.channels.len(), Vec::new());
        for (o, c) in out.iter_mut().zip(d.channels) {
            o.extend(c);
        }
    }
    Ok(out)
}

/// Worst channel SNR (dB) of `a` against the reference `b`.
fn snr(a: &[Vec<f32>], b: &[Vec<f32>]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let n = x.len().min(y.len());
            let sig: f64 = y[..n].iter().map(|v| (*v as f64).powi(2)).sum();
            let err: f64 = x[..n].iter().zip(&y[..n]).map(|(p, q)| (*p as f64 - *q as f64).powi(2)).sum();
            10.0 * (sig.max(1e-30) / err.max(1e-30)).log10()
        })
        .fold(f64::INFINITY, f64::min)
}

fn ffmpeg_decode(ff: &Path, file: &Path, ch: usize) -> Vec<Vec<f32>> {
    let o = Command::new(ff).args(["-v", "error", "-i"]).arg(file).args(["-f", "f32le", "-"]).output().unwrap();
    let v: Vec<f32> = o.stdout.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    (0..ch).map(|c| v.iter().skip(c).step_by(ch).copied().collect()).collect()
}

#[test]
fn fate_streams_match_ffmpeg_or_are_refused_clearly() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(dir) = std::env::var_os("ASSEMBLY_EAC3_SAMPLES").or_else(|| std::env::var_os("FILMCRAFT_EAC3_SAMPLES")).map(std::path::PathBuf::from) else {
        eprintln!("SKIPPED: ASSEMBLY_EAC3_SAMPLES not set");
        return;
    };
    // (file, channels, refused with)
    let cases: &[(&str, usize, Option<&str>)] = &[
        ("matrix2_commentary1_stereo_192_small.eac3", 2, None),
        ("serenity_english_5.1_1536_small.eac3", 6, None),
        ("csi_miami_stereo_128_spx_small.eac3", 2, Some("adaptive hybrid transform")),
        ("csi_miami_5.1_256_spx_small.eac3", 6, Some("adaptive hybrid transform")),
    ];
    let mut ran = 0;
    for (name, ch, refused) in cases {
        let path = dir.join(name);
        let Ok(data) = std::fs::read(&path) else {
            eprintln!("SKIPPED: {name} not in {}", dir.display());
            continue;
        };
        ran += 1;
        match refused {
            Some(why) => {
                let e = ours(&data, None).expect_err(name);
                assert!(e.contains("unsupported") && e.contains(why), "{name}: {e}");
            }
            None => {
                let a = ours(&data, None).unwrap();
                assert_eq!(a.len(), *ch, "{name}");
                let b = ffmpeg_decode(&ff, &path, *ch);
                let (vs_ffmpeg, vs_seed) = (snr(&a, &b), snr(&ours(&data, Some(0xDEAD_BEEF)).unwrap(), &a));
                println!("{name}: worst channel SNR vs ffmpeg {vs_ffmpeg:.1} dB (two dither seeds: {vs_seed:.1} dB)");
                assert!(vs_ffmpeg >= vs_seed - 4.0, "{name}: {vs_ffmpeg:.1} dB vs ffmpeg, dither alone {vs_seed:.1} dB");
            }
        }
    }
    println!("{ran} FATE E-AC-3 streams checked");
}
