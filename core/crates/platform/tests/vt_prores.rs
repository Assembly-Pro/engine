//! VideoToolbox ProRes 422 decoding against our software decoder (macOS with a ProRes engine):
//! every picture of Proxy / LT / 422 / HQ fixtures has the software decoder's size, format, colour
//! and pts, and its planes are within ±1 code (not bit-exact: Apple's inverse DCT rounds
//! differently; measured mean difference 0.01-0.02 codes, Proxy to HQ). The factory hands out the VideoToolbox decoder, which is intra-only; damaged
//! samples continue in software. Skips without ffmpeg (fixture generator) or without a ProRes
//! hardware decoder.
#![cfg(target_os = "macos")]

mod common;

use assembly_codecs::VideoDecoder;
use assembly_frame::PixelData;
use assembly_platform::vt_prores::VtProResDecoder;
use common::*;

/// (fixture, ffmpeg `prores_ks` profile: 0 Proxy, 1 LT, 2 422, 3 HQ).
const PROFILES: [(&str, &str); 4] = [("prores_proxy.mov", "0"), ("prores_lt.mov", "1"), ("prores_422.mov", "2"), ("prores_hq.mov", "3")];

fn prores_fixture(ff: &std::path::Path, name: &str, profile: &str) -> Option<std::path::PathBuf> {
    let args = ["-f", "lavfi", "-i", "testsrc2=s=640x360:r=24:d=1,noise=alls=12:allf=t", "-c:v", "prores_ks", "-profile:v", profile, "-pix_fmt", "yuv422p10le"];
    fixture(ff, name, &args)
}

/// Largest and mean absolute difference over the three planes of two 10-bit pictures.
fn diff(a: &PixelData, b: &PixelData) -> (u16, f64) {
    let (PixelData::Yuv16 { planes: p, chroma: c, bits: x, .. }, PixelData::Yuv16 { planes: q, chroma: d, bits: y, .. }) = (a, b) else {
        panic!("pixel formats differ");
    };
    assert_eq!((c, x), (d, y), "chroma / bits");
    let (mut max, mut sum, mut n) = (0u16, 0u64, 0u64);
    for i in 0..3 {
        assert_eq!(p[i].len(), q[i].len(), "plane {i} size");
        for (u, v) in p[i].iter().zip(q[i].iter()) {
            let d = u.abs_diff(*v);
            max = max.max(d);
            sum += u64::from(d);
            n += 1;
        }
    }
    (max, sum as f64 / n.max(1) as f64)
}

#[test]
fn prores_within_tolerance_of_the_software_decoder() {
    let ff = assembly_testkit::require_ffmpeg!();
    for (name, profile) in PROFILES {
        let Some(path) = prores_fixture(&ff, name, profile) else { continue };
        let s = read_stream(&path);
        let mut vt = match VtProResDecoder::new(&s.entry) {
            Ok(d) => d,
            Err(why) => {
                eprintln!("SKIPPED: {name}: {why}");
                continue;
            }
        };
        assert!(vt.intra_only());
        let mut sw = assembly_codecs::software_video_decoder(&s.entry).unwrap();
        let a = decode_all(&mut vt, &s.samples);
        let b = decode_all(sw.as_mut(), &s.samples);
        assert!(vt.is_hardware(), "{name}: stayed in hardware");
        assert_eq!(a.len(), s.samples.len(), "{name}: one picture per sample");
        assert_eq!(a.iter().map(|f| f.pts).collect::<Vec<_>>(), b.iter().map(|f| f.pts).collect::<Vec<_>>(), "{name}: pts");
        let (mut worst, mut mean) = (0u16, 0f64);
        for (x, y) in a.iter().zip(&b) {
            let (fx, fy) = (&x.frame, &y.frame);
            assert_eq!((fx.width, fx.height, fx.par, fx.color), (fy.width, fy.height, fy.par, fy.color), "{name}: pts {} geometry / colour", x.pts);
            let (m, avg) = diff(&fx.data, &fy.data);
            worst = worst.max(m);
            mean = mean.max(avg);
        }
        eprintln!("{name}: max diff {worst} (10-bit codes), worst mean diff per frame {mean:.4}");
        assert!(worst <= 1 && mean <= 0.05, "{name}: max diff {worst}, mean {mean:.4}");
        // a random seek is one frame decode, in any order
        for &i in &[17usize, 3, 22, 0] {
            let (smp, p) = &s.samples[i];
            let out = vt.decode(smp, *p).unwrap();
            assert_eq!(out.len(), 1, "{name}: sample {i}");
            assert_eq!(out[0].pts, *p);
        }
    }
}

#[test]
fn factory_takes_prores_and_damaged_samples_continue_in_software() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(path) = prores_fixture(&ff, "prores_422.mov", "2") else { return };
    let s = read_stream(&path);
    if VtProResDecoder::new(&s.entry).is_err() {
        eprintln!("SKIPPED: no ProRes hardware decoder");
        return;
    }
    let mut d = match assembly_platform::videotoolbox_factory(&s.entry) {
        Some(Ok(d)) => d,
        other => panic!("factory declined ProRes: {:?}", other.map(|r| r.err())),
    };
    assert_eq!(d.name(), "VideoToolbox ProRes");
    assert!(d.intra_only());
    // a truncated frame: an error or a picture, never a crash; the instance then decodes in software
    let (smp, p) = &s.samples[0];
    let _ = d.decode(&smp[..smp.len() / 2], *p);
    assert_eq!(d.name(), "Assembly Pro ProRes");
    let mut sw = assembly_codecs::software_video_decoder(&s.entry).unwrap();
    assert_same("after the fallback", &decode_all(d.as_mut(), &s.samples), &decode_all(sw.as_mut(), &s.samples));
}
