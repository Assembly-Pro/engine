//! VideoToolbox decoding against our software decoders (macOS): every picture of H.264 High,
//! HEVC Main, HEVC Main 10 and AV1 Main 8 / 10-bit fixtures must be identical (bit-exact planes, colour,
//! pixel aspect, pts and presentation order), also after `reset` + reseek and a mid-stream
//! `flush`; a forced mid-stream failure must continue in software with the software decoder's
//! exact output; damaged samples and parameter sets must give errors or fall back, never crash or
//! hang. Skips without ffmpeg (fixture generator) or without a hardware decoder.
#![cfg(target_os = "macos")]

mod common;

use std::time::Duration;

use assembly_codecs::VideoDecoder;
use assembly_codecs::hw::NalStreamInfo;
use assembly_platform::HybridDecoder;
use assembly_platform::videotoolbox::VtDecoder;
use common::*;

/// The hardware decoder for a stream, or `None` (skip) when this machine has none for it.
fn hardware(s: &Stream) -> Option<Box<dyn VideoDecoder>> {
    match assembly_platform::videotoolbox_factory(&s.entry) {
        Some(Ok(d)) => {
            assert!(d.name().starts_with("VideoToolbox"), "{}", d.name());
            Some(d)
        }
        Some(Err(e)) => panic!("factory error: {e}"),
        None => {
            eprintln!("SKIPPED: no VideoToolbox hardware decoder for {}", s.entry.codec.name());
            None
        }
    }
}

fn software(s: &Stream) -> Box<dyn VideoDecoder> {
    assembly_codecs::software_video_decoder(&s.entry).unwrap()
}

#[test]
fn bit_exact_with_the_software_decoders() {
    let ff = assembly_testkit::require_ffmpeg!();
    for (name, _) in FIXTURES {
        let Some(path) = named(&ff, name) else { continue };
        let s = read_stream(&path);
        let Some(mut hw) = hardware(&s) else { continue };
        let mut sw = software(&s);
        let a = decode_all(hw.as_mut(), &s.samples);
        let b = decode_all(sw.as_mut(), &s.samples);
        assert!(a.len() >= 60, "{name}: {} pictures", a.len());
        assert_same(name, &a, &b);
        assert!(hw.name().starts_with("VideoToolbox"), "{name}: stayed in hardware ({})", hw.name());

        // reset + reseek to each later sync sample, decode a stretch, flush mid-stream
        let syncs: Vec<usize> = (1..s.samples.len()).filter(|&i| s.sync[i]).collect();
        assert!(!syncs.is_empty(), "{name}: more than one GOP");
        for &k in syncs.iter().rev() {
            let end = (k + 17).min(s.samples.len());
            for d in [&mut hw, &mut sw] {
                d.reset();
            }
            let a = decode_all(hw.as_mut(), &s.samples[k..end]);
            let b = decode_all(sw.as_mut(), &s.samples[k..end]);
            assert!(!a.is_empty(), "{name}: pictures after seeking to {k}");
            assert_same(&format!("{name} from sample {k}"), &a, &b);
        }
        // back to the start after seeking around: the whole stream again
        hw.reset();
        sw.reset();
        assert_same(&format!("{name} after resets"), &decode_all(hw.as_mut(), &s.samples), &decode_all(sw.as_mut(), &s.samples));
        // random-access / disposable answers match the software decoder's
        for (smp, _) in &s.samples {
            assert_eq!(hw.is_random_access(smp), sw.is_random_access(smp), "{name}");
            assert_eq!(hw.is_disposable(smp), sw.is_disposable(smp), "{name}");
        }
    }
}

#[test]
fn mid_stream_failure_continues_in_software() {
    let ff = assembly_testkit::require_ffmpeg!();
    for (name, _) in FIXTURES {
        let Some(path) = named(&ff, name) else { continue };
        let s = read_stream(&path);
        let info = NalStreamInfo::from_entry(&s.entry).unwrap().unwrap();
        let Ok(_) = VtDecoder::new(info.clone()) else {
            eprintln!("SKIPPED: no VideoToolbox hardware decoder for {name}");
            continue;
        };
        let reference = decode_all(software(&s).as_mut(), &s.samples);
        // fail at the first sample, inside the first GOP, at a sync sample and just after one
        let k = (1..s.samples.len()).find(|&i| s.sync[i]).unwrap();
        for fail_at in [0, 5, k, k + 1, k + 9] {
            let mut vt = VtDecoder::new(info.clone()).unwrap();
            vt.fail_after(fail_at as u64);
            let mut d = HybridDecoder::new(Box::new(vt), s.entry.clone(), info.clone());
            let before = assembly_codecs::hw::hw_stats().fallbacks;
            let out = decode_all(&mut d, &s.samples);
            assert!(!d.is_hardware(), "{name}: switched to software");
            assert!(assembly_codecs::hw::hw_stats().fallbacks > before, "{name}: fallback counted");
            assert_same(&format!("{name} failing at sample {fail_at}"), &out, &reference);
            // the instance stays in software across seeks
            d.reset();
            assert_same(&format!("{name} after the fallback and a reset"), &decode_all(&mut d, &s.samples), &reference);
        }
    }
}

#[test]
fn seeks_reuse_the_session() {
    let ff = assembly_testkit::require_ffmpeg!();
    // IDR GOPs (H.264, HEVC Main 10), CRA GOPs with RASL pictures (HEVC Main), AV1 key frames
    for name in ["h264_high.mp4", "hevc_main.mp4", "hevc_main10.mp4", "av1_main.mp4"] {
        let Some(path) = named(&ff, name) else { continue };
        let s = read_stream(&path);
        let info = NalStreamInfo::from_entry(&s.entry).unwrap().unwrap();
        let Ok(mut vt) = VtDecoder::new(info) else {
            eprintln!("SKIPPED: no VideoToolbox hardware decoder for {name}");
            continue;
        };
        let mut sw = software(&s);
        let syncs: Vec<usize> = (0..s.samples.len()).filter(|&i| s.sync[i]).collect();
        // backwards, forwards, and a seek in the middle of a run (pictures still in flight)
        let order: Vec<usize> = syncs.iter().rev().chain(syncs.iter()).copied().collect();
        for &k in &order {
            let end = (k + 13).min(s.samples.len());
            vt.reset();
            sw.reset();
            let mut a = Vec::new();
            for (smp, p) in &s.samples[k..end] {
                a.extend(vt.decode(smp, *p).unwrap());
            }
            a.extend(vt.flush());
            assert_same(&format!("{name} from sample {k}"), &a, &decode_all(sw.as_mut(), &s.samples[k..end]));
            // leave pictures in flight for the next reset to drain
            vt.reset();
            for (smp, p) in &s.samples[k..(k + 3).min(s.samples.len())] {
                vt.decode(smp, *p).unwrap();
            }
        }
        assert_eq!(vt.sessions_made(), 1, "{name}: one session across {} seeks", order.len() * 2);
    }
}

/// Run `f` on a thread; fail if it panics or takes longer than `limit`.
fn bounded(what: &str, limit: Duration, f: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let _ = tx.send(r.is_ok());
    });
    match rx.recv_timeout(limit) {
        Ok(true) => {}
        Ok(false) => panic!("{what}: panicked"),
        Err(_) => panic!("{what}: hung"),
    }
}

#[test]
fn damaged_samples_and_parameter_sets_never_crash_or_hang() {
    let ff = assembly_testkit::require_ffmpeg!();
    for (name, _) in FIXTURES {
        let Some(path) = named(&ff, name) else { continue };
        let s = read_stream(&path);
        if hardware(&s).is_none() {
            continue;
        }
        // damaged samples (bit flips, truncation, corrupt length prefixes) through the hybrid
        for seed in 1..=6u64 {
            let samples = s.samples.clone();
            let entry = s.entry.clone();
            bounded(&format!("{name} seed {seed}"), Duration::from_secs(60), move || {
                let mut seed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                let mut d = assembly_platform::videotoolbox_factory(&entry).unwrap().unwrap();
                for (i, (smp, pts)) in samples.iter().enumerate().take(40) {
                    let mut m = smp.clone();
                    match xorshift(&mut seed) % 4 {
                        0 => {
                            for _ in 0..1 + xorshift(&mut seed) % 8 {
                                let at = (xorshift(&mut seed) as usize) % m.len().max(1);
                                if let Some(b) = m.get_mut(at) {
                                    *b ^= 1 << (xorshift(&mut seed) % 8);
                                }
                            }
                        }
                        1 => m.truncate((xorshift(&mut seed) as usize) % m.len().max(1)),
                        2 if m.len() > 4 => m[..4].copy_from_slice(&(xorshift(&mut seed) as u32).to_be_bytes()),
                        _ => {}
                    }
                    let _ = d.decode(&m, *pts);
                    if i % 13 == 12 {
                        d.reset();
                    }
                }
                let _ = d.flush();
            });
        }
        // damaged parameter sets: the factory declines or the decoder errors / falls back
        let rec = match &s.entry.codec {
            assembly_isobmff::CodecConfig::Avc(a) => a.to_bytes(),
            assembly_isobmff::CodecConfig::Hevc(c) => c.to_bytes(),
            _ => continue,
        };
        let hevc = matches!(s.entry.codec, assembly_isobmff::CodecConfig::Hevc(_));
        let mut seed = 0x1234_5678u64;
        for round in 0..24 {
            let mut r = rec.clone();
            if round % 3 == 2 {
                r.truncate(r.len() * (round + 1) / 30);
            } else {
                for _ in 0..1 + round % 4 {
                    let at = 6 + (xorshift(&mut seed) as usize) % r.len().saturating_sub(6).max(1);
                    if let Some(b) = r.get_mut(at) {
                        *b ^= 1 << (xorshift(&mut seed) % 8);
                    }
                }
            }
            let samples: Vec<_> = s.samples.iter().take(12).cloned().collect();
            bounded(&format!("{name} record round {round}"), Duration::from_secs(60), move || {
                let Some(info) = (if hevc { NalStreamInfo::from_hvcc(&r) } else { NalStreamInfo::from_avcc(&r) }).ok() else { return };
                let Ok(mut vt) = VtDecoder::new(info) else { return };
                for (smp, pts) in &samples {
                    if vt.decode(smp, *pts).is_err() {
                        break;
                    }
                }
                let _ = vt.flush();
            });
        }
    }
}

/// 4:2:2 (which our HEVC decoder does not decode): when VideoToolbox takes it, its pictures must
/// match ffmpeg's decode exactly; when it does not, the factory declines.
#[test]
fn hevc_422_10bit_matches_ffmpeg_when_the_hardware_takes_it() {
    let ff = assembly_testkit::require_ffmpeg!();
    let args = [
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=640x360:r=24:d=1,noise=alls=12:allf=t",
        "-c:v",
        "libx265",
        "-preset",
        "fast",
        "-tag:v",
        "hvc1",
        "-x265-params",
        "log-level=error:bframes=3:keyint=12:min-keyint=12:scenecut=0",
        "-pix_fmt",
        "yuv422p10le",
    ];
    let Some(path) = fixture(&ff, "hevc_422_10.mp4", &args) else { return };
    let s = read_stream(&path);
    let Some(mut hw) = hardware(&s) else { return };
    let out = decode_all(hw.as_mut(), &s.samples);
    let o =
        std::process::Command::new(&ff).args(["-v", "error", "-i", path.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "yuv422p10le", "-"]).output().unwrap();
    let (w, h) = (640usize, 360usize);
    let fsize = (w * h + 2 * (w / 2) * h) * 2;
    assert_eq!(out.len(), o.stdout.len() / fsize, "frame count");
    for (i, f) in out.iter().enumerate() {
        let raw: Vec<u16> = o.stdout[i * fsize..(i + 1) * fsize].as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        let assembly_frame::PixelData::Yuv16 { planes, chroma, bits, .. } = &f.frame.data else { panic!("16-bit planes") };
        assert_eq!((*chroma, *bits), (assembly_frame::Chroma::C422, 10));
        let (y, c) = (w * h, (w / 2) * h);
        assert!(planes[0][..] == raw[..y] && planes[1][..] == raw[y..y + c] && planes[2][..] == raw[y + c..], "frame {i} differs from ffmpeg");
    }
}

/// MPEG-4 Part 2 Simple Profile (no decoder of ours; macOS decodes Simple Profile only, which is
/// what cameras and the EP11 download use): VideoToolbox's pictures must match ffmpeg's decode
/// closely (MPEG-4 Part 2 decoders are not bit-exact: IDCT tolerance, and Apple's decoder departs
/// further on synthetic full-saturation colour edges, so the source is softened), in presentation
/// order, also after a reset + reseek.
#[test]
fn mpeg4_part2_matches_ffmpeg() {
    let ff = assembly_testkit::require_ffmpeg!();
    let args =
        ["-f", "lavfi", "-i", "testsrc2=s=640x360:r=24:d=2,gblur=sigma=1.5", "-c:v", "mpeg4", "-q:v", "3", "-bf", "0", "-g", "12", "-pix_fmt", "yuv420p"];
    let Some(path) = fixture(&ff, "mpeg4_sp_soft.mp4", &args) else { return };
    let s = read_stream(&path);
    let Some(mut hw) = hardware(&s) else { return };
    assert!(assembly_codecs::software_video_decoder(&s.entry).is_err(), "no software MPEG-4 Part 2 decoder");
    let out = decode_all(hw.as_mut(), &s.samples);
    let o = std::process::Command::new(&ff).args(["-v", "error", "-i", path.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]).output().unwrap();
    let (w, h) = (640usize, 360usize);
    let (y, c) = (w * h, (w / 2) * (h / 2));
    let fsize = y + 2 * c;
    assert_eq!(out.len(), o.stdout.len() / fsize, "frame count");
    let pts: Vec<i64> = out.iter().map(|f| f.pts).collect();
    assert!(pts.windows(2).all(|p| p[0] < p[1]), "presentation order: {pts:?}");
    let psnr = |a: &[u8], b: &[u8]| {
        let mse = a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2)).sum::<f64>() / a.len().max(1) as f64;
        if mse == 0.0 { 99.0 } else { 10.0 * (255.0 * 255.0 / mse).log10() }
    };
    for (i, f) in out.iter().enumerate() {
        let raw = &o.stdout[i * fsize..(i + 1) * fsize];
        let assembly_frame::PixelData::Yuv8 { planes, chroma, .. } = &f.frame.data else { panic!("8-bit planes") };
        assert_eq!(*chroma, assembly_frame::Chroma::C420);
        for (k, (p, r)) in [(&planes[0], &raw[..y]), (&planes[1], &raw[y..y + c]), (&planes[2], &raw[y + c..])].into_iter().enumerate() {
            let db = psnr(p, r);
            let min = if k == 0 { 45.0 } else { 35.0 };
            assert!(db > min, "frame {i} plane {k}: {db:.1} dB against ffmpeg");
        }
    }
    // reset + reseek to the second sync sample: the same pictures again
    let k = (1..s.samples.len()).find(|&i| s.sync[i]).unwrap();
    hw.reset();
    let again = decode_all(hw.as_mut(), &s.samples[k..]);
    let tail: Vec<i64> = out.iter().map(|f| f.pts).filter(|&p| p >= s.samples[k].1).collect();
    assert_eq!(again.iter().map(|f| f.pts).collect::<Vec<_>>(), tail, "after a seek");
    // damaged samples (no software decoder to fall back to): errors, never a crash or a hang
    for seed in 1..=4u64 {
        let (samples, entry) = (s.samples.clone(), s.entry.clone());
        bounded(&format!("mpeg4 seed {seed}"), Duration::from_secs(60), move || {
            let mut seed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut d = assembly_platform::videotoolbox_factory(&entry).unwrap().unwrap();
            for (i, (smp, pts)) in samples.iter().enumerate() {
                let mut m = smp.clone();
                if xorshift(&mut seed).is_multiple_of(2) {
                    m.truncate((xorshift(&mut seed) as usize) % m.len().max(1));
                } else if let Some(b) = m.get_mut((xorshift(&mut seed) as usize) % smp.len().max(1)) {
                    *b ^= 0x41;
                }
                let _ = d.decode(&m, *pts);
                if i % 13 == 12 {
                    d.reset();
                }
            }
            let _ = d.flush();
        });
    }
}

/// VP9 whose sample entry understates the stream (Matroska often has no profile / bit depth: the
/// entry says profile 0, 8-bit): the hardware session follows the key frame and the pictures are
/// still the software decoder's, without falling back.
#[test]
fn vp9_entry_without_stream_parameters_follows_the_key_frame() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(path) = named(&ff, "vp9_profile2.mp4") else { return };
    let mut s = read_stream(&path);
    if let assembly_isobmff::CodecConfig::Vp9(c) = &mut s.entry.codec {
        (c.profile, c.bit_depth) = (0, 8);
    }
    let Some(mut hw) = hardware(&s) else { return };
    let a = decode_all(hw.as_mut(), &s.samples);
    assert_same("vp9 understated entry", &a, &decode_all(software(&s).as_mut(), &s.samples));
    assert!(hw.name().starts_with("VideoToolbox"), "stayed in hardware, no fallback ({})", hw.name());
}

/// Interlaced H.264 (MBAFF, upper field first: AVCHD / 1080i camcorders), which our decoder does
/// not take: VideoToolbox (the OS's software decoder: Apple Silicon declines it in hardware)
/// decodes it, both fields woven into one frame per sample, in presentation order, also after a
/// reset + reseek. Not bit-exact with ffmpeg: luma is identical in most frames (worst ~55 dB) but
/// chroma departs on some (worst ~30 dB on this noisy synthetic source; measured 2026-11-18).
#[test]
fn interlaced_h264_matches_ffmpeg() {
    let ff = assembly_testkit::require_ffmpeg!();
    if !assembly_platform::videotoolbox::hardware_available(assembly_codecs::hw::NalCodec::H264) {
        eprintln!("SKIPPED: no hardware H.264 decoder");
        return;
    }
    let args = [
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=640x360:r=30000/1001:d=2,noise=alls=12:allf=t",
        "-c:v",
        "libx264",
        "-preset",
        "fast",
        "-flags",
        "+ilme+ildct",
        "-x264-params",
        "tff=1:bframes=2:keyint=15:min-keyint=15:scenecut=0",
        "-pix_fmt",
        "yuv420p",
    ];
    let Some(path) = fixture(&ff, "h264_mbaff_tff.mp4", &args) else { return };
    let s = read_stream(&path);
    let info = NalStreamInfo::from_entry(&s.entry).unwrap().unwrap();
    assert!(info.interlaced, "the fixture is field / MBAFF coded");
    let mut hw = match assembly_platform::videotoolbox_factory(&s.entry) {
        Some(Ok(d)) => d,
        other => panic!("VideoToolbox must take interlaced H.264: {:?} ({:?})", other.map(|r| r.map(|d| d.name().to_string())), VtDecoder::new(info).err()),
    };
    let out = decode_all(hw.as_mut(), &s.samples);
    let o = std::process::Command::new(&ff).args(["-v", "error", "-i", path.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]).output().unwrap();
    let (w, h) = (640usize, 360usize);
    let (y, c) = (w * h, (w / 2) * (h / 2));
    let fsize = y + 2 * c;
    assert_eq!(out.len(), o.stdout.len() / fsize, "frame count");
    let pts: Vec<i64> = out.iter().map(|f| f.pts).collect();
    assert!(pts.windows(2).all(|p| p[0] < p[1]), "presentation order: {pts:?}");
    for (i, f) in out.iter().enumerate() {
        let raw = &o.stdout[i * fsize..(i + 1) * fsize];
        let assembly_frame::PixelData::Yuv8 { planes, .. } = &f.frame.data else { panic!("8-bit planes") };
        assert_eq!((f.frame.width, f.frame.height), (640, 360));
        let psnr = |a: &[u8], b: &[u8]| {
            let mse = a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2)).sum::<f64>() / a.len().max(1) as f64;
            if mse == 0.0 { 99.0 } else { 10.0 * (255.0 * 255.0 / mse).log10() }
        };
        let (dy, du, dv) = (psnr(&planes[0], &raw[..y]), psnr(&planes[1], &raw[y..y + c]), psnr(&planes[2], &raw[y + c..]));
        assert!(dy > 50.0 && du > 28.0 && dv > 28.0, "frame {i}: Y {dy:.1} / U {du:.1} / V {dv:.1} dB against ffmpeg");
    }
    let k = (1..s.samples.len()).find(|&i| s.sync[i]).unwrap();
    hw.reset();
    let again = decode_all(hw.as_mut(), &s.samples[k..]);
    let tail: Vec<i64> = out.iter().map(|f| f.pts).filter(|&p| p >= s.samples[k].1).collect();
    assert_eq!(again.iter().map(|f| f.pts).collect::<Vec<_>>(), tail, "after a seek");
}

/// AVCHD (interlaced H.264 + AC-3 in a BDAV `.mts`): with the OS decoders registered the transport
/// stream's picture decodes through VideoToolbox (an `avcC` from the in-band parameter sets) close
/// to ffmpeg's decode, reports its field order, and seeks to the right frame.
#[test]
fn avchd_interlaced_h264_plays_through_videotoolbox() {
    use assembly_media::{FrameRequest, MediaSource};
    let ff = assembly_testkit::require_ffmpeg!();
    assembly_platform::register();
    let args = [
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=640x360:r=30000/1001:d=1,noise=alls=12:allf=t",
        "-c:v",
        "libx264",
        "-flags",
        "+ilme+ildct",
        "-x264-params",
        "tff=1:bframes=2:keyint=15",
        "-pix_fmt",
        "yuv420p",
        "-f",
        "mpegts",
        "-mpegts_m2ts_mode",
        "1",
    ];
    let Some(path) = fixture(&ff, "avchd_mbaff.mts", &args) else { return };
    let src = assembly_codecs::MpegSource::open("avchd_mbaff.mts", std::fs::read(&path).unwrap().into()).unwrap();
    assert_eq!(src.video_unsupported(), None);
    let v = src.info().video.clone().unwrap();
    assert_eq!((v.width, v.height), (640, 360));
    assert_eq!(v.field_order(), Some(true), "{}", v.pixel_format);
    let o = std::process::Command::new(&ff).args(["-v", "error", "-i", path.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]).output().unwrap();
    let y = 640 * 360;
    let fsize = y * 3 / 2;
    let n = o.stdout.len() / fsize;
    assert!(n >= 25, "{n} frames");
    let rate = src.info().frame_rate();
    // scrambled order: every request is a seek
    for k in [17usize, 3, 25, 9, 0] {
        let f = src.video_frame(FrameRequest { time: rate.tick_of(k as i64), scale: 1.0 }).unwrap();
        let assembly_frame::PixelData::Yuv8 { planes, .. } = &f.data else { panic!("8-bit planes") };
        let best = (0..n)
            .min_by_key(|&j| planes[0].iter().zip(&o.stdout[j * fsize..j * fsize + y]).map(|(a, b)| (*a as i64 - *b as i64).unsigned_abs()).sum::<u64>())
            .unwrap();
        assert_eq!(best, k, "frame {k}");
    }
}

/// Xvid / DivX in AVI (MPEG-4 Part 2 whose stream headers sit in-band at the start of the first
/// frame): with the OS decoders registered the AVI reader hands it to VideoToolbox through an
/// `mp4v` entry built from those headers; frames match ffmpeg's decode closely, also when every
/// request is a seek.
#[test]
fn xvid_avi_plays_through_videotoolbox() {
    use assembly_media::{FrameRequest, MediaSource};
    let ff = assembly_testkit::require_ffmpeg!();
    assembly_platform::register();
    let args = ["-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=2,gblur=sigma=1.5", "-c:v", "mpeg4", "-vtag", "XVID", "-q:v", "3", "-g", "12", "-f", "avi"];
    let Some(path) = fixture(&ff, "xvid.avi", &args) else { return };
    let src = assembly_codecs::avi::AviSource::open("xvid.avi", std::fs::read(&path).unwrap().into()).unwrap();
    assert_eq!(src.video_unsupported(), None);
    assert_eq!(src.info().video.as_ref().map(|v| v.codec.as_str()), Some("MPEG-4 Part 2"));
    let o = std::process::Command::new(&ff).args(["-v", "error", "-i", path.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]).output().unwrap();
    let y = 640 * 360;
    let fsize = y * 3 / 2;
    let n = o.stdout.len() / fsize;
    let rate = src.info().frame_rate();
    for k in [30usize, 2, 17, 45, 0] {
        let f = src.video_frame(FrameRequest { time: rate.tick_of(k as i64), scale: 1.0 }).unwrap();
        let assembly_frame::PixelData::Yuv8 { planes, .. } = &f.data else { panic!("8-bit planes") };
        let err = |j: usize| planes[0].iter().zip(&o.stdout[j * fsize..j * fsize + y]).map(|(a, b)| (*a as i64 - *b as i64).unsigned_abs()).sum::<u64>();
        let best = (0..n).min_by_key(|&j| err(j)).unwrap();
        assert_eq!(best, k, "frame {k}");
        assert!(err(k) as f64 / (y as f64) < 1.5, "frame {k}: mean abs error {}", err(k) as f64 / y as f64);
    }
}
