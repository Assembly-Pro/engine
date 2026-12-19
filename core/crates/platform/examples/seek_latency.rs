//! Seek latency of the VideoToolbox decoders on a real file (macOS): the time from a seek to the
//! wanted picture, decoding forward from the preceding sync sample as the GOP cache does.
//!
//! `cargo run -p assembly-platform --example seek_latency -- <file.mp4|mov> [seeks]`
//!
//! - H.264 / HEVC / AV1: `fresh` makes a new session per seek (the behaviour before sessions
//!   survived seeks), `reuse` resets one decoder; targets alternate between the two, random
//!   pictures and keyframes (a click on a cut point).
//! - ProRes 422: one random frame per seek, VideoToolbox (ProRes engine) against `assembly-prores`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::time::Instant;

    use assembly_codecs::VideoDecoder;
    use assembly_codecs::hw::NalStreamInfo;
    use assembly_platform::videotoolbox::VtDecoder;
    use assembly_platform::vt_prores::VtProResDecoder;

    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: seek_latency <file> [seeks]");
    let seeks: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(40);
    let bytes = std::fs::read(path).unwrap();
    let file = assembly_isobmff::open(bytes.clone()).unwrap();
    let t = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
    let track = &file.tracks[t];
    let entry = track.entries[0].clone();
    let n = track.samples.len();
    let samples: Vec<(Vec<u8>, i64)> = (0..n).map(|i| (file.read_sample(&bytes, t, i).unwrap(), track.samples[i].pts)).collect();
    let sync: Vec<bool> = track.samples.iter().map(|s| s.is_sync).collect();
    let key_before = |i: usize| (0..=i).rev().find(|&k| sync[k]).unwrap_or(0);
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = |m: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % m as u64) as usize
    };
    let pct = |v: &mut Vec<f64>, p: f64| {
        v.sort_by(|a, b| a.total_cmp(b));
        v[((v.len() - 1) as f64 * p).round() as usize]
    };
    let report = |what: &str, v: &mut Vec<f64>| {
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        println!("{what:<34} p50 {:7.2} ms  p95 {:7.2} ms  mean {:7.2} ms  (n={})", pct(v, 0.5), pct(v, 0.95), mean, v.len());
    };
    println!(
        "{path}: {} {}x{}, {n} samples, {} sync",
        entry.codec.name(),
        entry.video.as_ref().map_or(0, |v| v.width),
        entry.video.as_ref().map_or(0, |v| v.height),
        sync.iter().filter(|s| **s).count()
    );

    if matches!(entry.codec, assembly_isobmff::CodecConfig::ProRes { .. }) {
        let mut vt = VtProResDecoder::new(&entry).expect("VideoToolbox ProRes");
        let mut sw = assembly_codecs::software_video_decoder(&entry).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..seeks {
            let i = rnd(n);
            let (s, p) = &samples[i];
            let t0 = Instant::now();
            assert_eq!(vt.decode(s, *p).unwrap().len(), 1);
            a.push(t0.elapsed().as_secs_f64() * 1e3);
            let t0 = Instant::now();
            assert_eq!(sw.decode(s, *p).unwrap().len(), 1);
            b.push(t0.elapsed().as_secs_f64() * 1e3);
        }
        assert!(vt.is_hardware());
        report("ProRes seek, VideoToolbox", &mut a);
        report("ProRes seek, assembly-prores", &mut b);
        return;
    }

    let info = NalStreamInfo::from_entry(&entry).expect("avcC / hvcC / av1C").unwrap();
    // decode from the sync sample before `i` until its picture comes out
    // (a run starting at an HEVC CRA leaves out its RASL pictures: those seeks show the picture
    // before, as the GOP cache does, and are counted)
    let missing = std::cell::Cell::new([0usize; 2]);
    let seek = |d: &mut VtDecoder, i: usize, which: usize| {
        let want = samples[i].1;
        let mut out = Vec::new();
        for (s, p) in &samples[key_before(i)..] {
            out = d.decode(s, *p).unwrap();
            if out.iter().any(|f| f.pts == want) {
                return;
            }
            if out.iter().any(|f| f.pts > want) {
                break;
            }
        }
        out.extend(d.flush());
        if !out.iter().any(|f| f.pts == want) {
            let mut m = missing.get();
            m[which] += 1;
            missing.set(m);
        }
    };
    let mut reused = VtDecoder::new(info.clone()).expect("hardware decoder");
    let keys: Vec<usize> = (0..n).filter(|&i| sync[i]).collect();
    for (label, pick_key) in [("random picture", false), ("keyframe", true)] {
        let (mut fresh, mut reuse) = (Vec::new(), Vec::new());
        for k in 0..seeks {
            let i = if pick_key { keys[rnd(keys.len())] } else { rnd(n) };
            // alternate which goes first (machine load drifts)
            for which in if k % 2 == 0 { [0, 1] } else { [1, 0] } {
                let t0 = Instant::now();
                if which == 0 {
                    let mut d = VtDecoder::new(info.clone()).unwrap();
                    seek(&mut d, i, 0);
                    fresh.push(t0.elapsed().as_secs_f64() * 1e3);
                    // dropping a session (wait + invalidate) was part of the old seek, too
                    let t1 = Instant::now();
                    drop(d);
                    *fresh.last_mut().unwrap() += t1.elapsed().as_secs_f64() * 1e3;
                } else {
                    reused.reset();
                    seek(&mut reused, i, 1);
                    reuse.push(t0.elapsed().as_secs_f64() * 1e3);
                }
            }
        }
        report(&format!("{label}, fresh session"), &mut fresh);
        report(&format!("{label}, reused session"), &mut reuse);
    }
    println!(
        "sessions made by the reused decoder: {}; pictures not produced (RASL): fresh {} reused {}",
        reused.sessions_made(),
        missing.get()[0],
        missing.get()[1]
    );
}
