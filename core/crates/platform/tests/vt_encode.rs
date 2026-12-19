//! VideoToolbox export encoding (macOS): H.264, HEVC and ProRes 422 streams from the hardware encoder
//! decode with Assembly Pro Engine's own decoders to the export's own Y'CbCr of every frame (PSNR), one
//! sample per frame in order, a keyframe first; the factory declines what this path does not take
//! (Hardware encoding off, MXF, HDR, interlaced, two-pass, ProRes 4444), so those exports keep the
//! software encoders and their exact files. Skips when the Mac has no hardware H.264 encoder.
#![cfg(target_os = "macos")]

use assembly_export::{ColorSignal, EncoderFrame, ExportSettings, FieldOrder, Format, H264Pass, HevcProfile};
use assembly_frame::PixelData;
use assembly_time::FrameRate;

const W: u32 = 320;
const H: u32 = 192;
const FRAMES: u64 = 30;

/// A moving gradient with a sharp edge: frame `i` as straight sRGB RGBA8.
fn picture(i: u64) -> Vec<u8> {
    let mut px = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let r = ((x + i as u32 * 4) % 256) as u8;
            let g = (y * 255 / H) as u8;
            let b = if (x + y + i as u32 * 3) % 64 < 32 { 220 } else { 30 };
            px.extend_from_slice(&[r, g, b, 255]);
        }
    }
    px
}

fn psnr(a: &[u16], b: &[u16], max: f64) -> f64 {
    let mse = a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2)).sum::<f64>() / a.len().max(1) as f64;
    if mse == 0.0 { 99.0 } else { 10.0 * (max * max / mse).log10() }
}

/// Encode the test pictures with the factory's encoder; None when it declines.
fn encode(s: &ExportSettings) -> Option<(assembly_isobmff::SampleEntry, Vec<assembly_export::EncodedPacket>)> {
    let mut enc = match assembly_platform::vt_encode::factory(s.format, W, H, FrameRate::FPS_24, s)? {
        Ok(e) => e,
        Err(e) => panic!("factory error: {e}"),
    };
    let mut packets = Vec::new();
    for i in 0..FRAMES {
        let rgba = picture(i);
        packets.extend(enc.encode(&EncoderFrame { width: W, height: H, rgba: &rgba, hdr: None, yuv: None, index: i }).unwrap());
    }
    packets.extend(enc.flush().unwrap());
    Some((enc.sample_entry(), packets))
}

/// Luma of every decoded picture, scaled to 10 bits.
fn decode_luma(entry: &assembly_isobmff::SampleEntry, packets: &[assembly_export::EncodedPacket]) -> Vec<Vec<u16>> {
    let mut dec = assembly_codecs::software_video_decoder(entry).unwrap();
    let mut frames = Vec::new();
    for (i, p) in packets.iter().enumerate() {
        frames.extend(dec.decode(&p.data, i as i64).unwrap());
    }
    frames.extend(dec.flush());
    frames.sort_by_key(|f| f.pts);
    frames
        .into_iter()
        .map(|f| match &f.frame.data {
            PixelData::Yuv8 { planes, .. } => planes[0].iter().map(|v| u16::from(*v) << 2).collect(),
            PixelData::Yuv16 { planes, bits, .. } => planes[0].iter().map(|v| v << (10 - bits)).collect(),
            other => panic!("unexpected picture {other:?}"),
        })
        .collect()
}

/// The export's own luma of picture `i` (what the software encoders encode), 10 bits.
fn reference_luma(i: u64) -> Vec<u16> {
    let rgba = picture(i);
    let (mut y, mut cb, mut cr) = (vec![0u16; (W * H) as usize], vec![0u16; (W * H / 2) as usize], vec![0u16; (W * H / 2) as usize]);
    assembly_export::rgba_to_yuv422_10(&rgba, W as usize, H as usize, &mut y, &mut cb, &mut cr);
    y
}

fn check(format: Format, min_db: f64) {
    check_settings(&ExportSettings { format, bitrate_kbps: 8000, ..Default::default() }, min_db);
}

fn check_settings(s: &ExportSettings, min_db: f64) {
    let format = s.format;
    let Some((entry, packets)) = encode(s) else {
        eprintln!("SKIPPED: VideoToolbox declined {}", format.label());
        return;
    };
    assert_eq!(packets.len() as u64, FRAMES, "{}: one sample per frame", format.label());
    assert!(packets[0].key, "{}: starts with a keyframe", format.label());
    assert!(packets.iter().all(|p| p.composition_offset == 0 && p.duration == 1), "{}: in presentation order", format.label());
    let luma = decode_luma(&entry, &packets);
    assert_eq!(luma.len() as u64, FRAMES, "{}: every frame decodes", format.label());
    for (i, y) in luma.iter().enumerate() {
        let db = psnr(y, &reference_luma(i as u64), 1023.0);
        assert!(db > min_db, "{} frame {i}: {db:.1} dB", format.label());
    }
}

#[test]
fn hardware_h264_decodes_to_the_export_pictures() {
    check(Format::H264, 38.0);
}

#[test]
fn hardware_hevc_decodes_to_the_export_pictures() {
    check(Format::Hevc, 38.0);
    check_settings(&ExportSettings { format: Format::Hevc, hevc_profile: HevcProfile::Main10, bitrate_kbps: 8000, ..Default::default() }, 38.0);
}

#[test]
fn hardware_prores_decodes_to_the_export_pictures() {
    check(Format::ProRes, 48.0);
}

#[test]
fn declined_exports_keep_the_software_encoders() {
    let base = ExportSettings { format: Format::H264, ..Default::default() };
    let declined = [
        ExportSettings { hardware_encoding: false, ..base.clone() },
        ExportSettings { format: Format::MxfOp1a, ..base.clone() },
        ExportSettings { signal: ColorSignal { primaries: 9, transfer: 16, matrix: 9 }, ..base.clone() },
        ExportSettings { field_order: FieldOrder::UpperFirst, ..base.clone() },
        ExportSettings { h264_pass: H264Pass::First, ..base.clone() },
        ExportSettings { h264_level: Some(41), ..base.clone() },
        ExportSettings { format: Format::ProRes, prores_profile: "4444".into(), ..base.clone() },
        ExportSettings { format: Format::DnxHr, ..base.clone() },
        ExportSettings { format: Format::Hevc, hardware_encoding: false, ..base.clone() },
    ];
    for s in &declined {
        let video = if s.format.is_mxf() { Format::H264 } else { s.format };
        assert!(assembly_platform::vt_encode::factory(video, W, H, FrameRate::FPS_24, s).is_none(), "{s:?} must use the software encoder");
    }
}

/// A 2 s 320×180 counting leader with a tone, exported through `assembly_export::export`.
fn export_leader(s: &ExportSettings) -> assembly_export::Report {
    export_leader_on(s, None)
}

/// [`export_leader`], composited on `gpu` when given (a stepped export).
fn export_leader_on(s: &ExportSettings, gpu: Option<(wgpu::Device, wgpu::Queue)>) -> assembly_export::Report {
    use assembly_media::generators::GeneratorSource;
    use assembly_media::{Generator, MediaSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
    use assembly_time::{Tick, TimeRange};
    let r = FrameRate::FPS_24;
    let mut p = Project::new("vt");
    let mut map = assembly_render::SourceMap::default();
    let mut add = |p: &mut Project, g: GeneratorSource| {
        let info = g.info().clone();
        let clip = MediaClip {
            media: MediaRef::Generator(g.generator.clone()),
            info: info.clone(),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        };
        let id = p.add_item(&info.name, Label::Iris, ItemKind::Media(clip), None);
        map.0.insert(id, std::sync::Arc::new(g));
        id
    };
    let len = Tick(2 * assembly_time::TICKS_PER_SECOND);
    let v = add(&mut p, GeneratorSource::new(Generator::CountingLeader, 320, 180, r, len));
    let a = add(&mut p, GeneratorSource::new(Generator::Tone { hz: 440.0, db: -12.0 }, 320, 180, r, len));
    let seq = p.new_sequence("s", SequenceSettings { width: 320, height: 180, frame_rate: r, ..Default::default() }, 1, 1, None);
    let vi = p.make_track_item(v, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(48)), r).unwrap();
    let ai = p.make_track_item(a, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(48)), r).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(vi);
    p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(ai);
    let Some(gpu) = gpu else {
        return assembly_export::export(&std::sync::Arc::new(p), seq, s, &map, &assembly_export::Progress::default()).unwrap();
    };
    let progress = assembly_export::Progress::default();
    let mut ex = assembly_export::Exporter::new(std::sync::Arc::new(p), seq, s, &progress).unwrap();
    ex.set_gpu_device(Some(gpu));
    assert!(ex.uses_gpu());
    loop {
        if let assembly_export::Step::Done(r) = ex.step(&map, &progress).unwrap() {
            return r;
        }
    }
}

/// The luma planes (10 bits) of every picture of a file's video track, decoded by our own decoder.
fn decoded_luma(path: &std::path::Path) -> Vec<Vec<u16>> {
    let bytes = std::fs::read(path).unwrap();
    let file = assembly_isobmff::open(bytes.as_slice()).unwrap();
    let vt = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
    let mut dec = assembly_codecs::software_video_decoder(&file.tracks[vt].entries[0]).unwrap();
    let mut out = Vec::new();
    for i in 0..file.tracks[vt].samples.len() {
        out.extend(dec.decode(&file.read_sample(bytes.as_slice(), vt, i).unwrap(), i as i64).unwrap());
    }
    out.extend(dec.flush());
    out.sort_by_key(|d| d.pts);
    out.into_iter()
        .map(|d| match &d.frame.data {
            PixelData::Yuv8 { planes, .. } => planes[0].iter().map(|v| u16::from(*v) << 2).collect(),
            PixelData::Yuv16 { planes, bits, .. } => planes[0].iter().map(|v| v << (10 - bits)).collect(),
            other => panic!("Y'CbCr expected, got {other:?}"),
        })
        .collect()
}

/// A GPU export hands VideoToolbox Y'CbCr converted on the GPU (no CPU conversion: NV12 for
/// H.264 / HEVC, P210 for ProRes 422): the files decode to the CPU export's pictures within
/// coding noise.
#[test]
fn gpu_exports_feed_videotoolbox_yuv() {
    assembly_platform::register();
    let instance = wgpu::Instance::default();
    let Some(gpu) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        .ok()
        .and_then(|a| pollster::block_on(a.request_device(&wgpu::DeviceDescriptor::default())).ok())
    else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let dir = std::env::temp_dir().join(format!("fc-vt-gpu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for format in [Format::H264, Format::Hevc, Format::ProRes] {
        let path = |name: &str| dir.join(format!("{name}-{}.{}", format.id(), format.extension()));
        let s = |name: &str| ExportSettings { format, path: path(name).to_string_lossy().into_owned(), ..Default::default() };
        if assembly_platform::vt_encode::factory(format, 320, 180, FrameRate::FPS_24, &s("cpu")).is_none() {
            eprintln!("SKIPPED: VideoToolbox declined {}", format.label());
            continue;
        }
        assert_eq!(export_leader_on(&s("cpu"), None).renderer, "cpu");
        assert_eq!(export_leader_on(&s("gpu"), Some(gpu.clone())).renderer, "gpu");
        let (cpu, gpu_y) = (decoded_luma(&path("cpu")), decoded_luma(&path("gpu")));
        assert_eq!(cpu.len(), 48);
        assert_eq!(gpu_y.len(), 48);
        for (i, (a, b)) in cpu.iter().zip(&gpu_y).enumerate() {
            let p = psnr(a, b, 1023.0);
            assert!(p > 38.0, "{} frame {i}: GPU vs CPU export PSNR {p:.1} dB", format.label());
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hardware_exports_are_complete_files() {
    assembly_platform::register();
    let dir = std::env::temp_dir().join(format!("fc-vt-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (format, ext, codec) in [(Format::H264, "mp4", "h264"), (Format::Hevc, "mp4", "hevc"), (Format::ProRes, "mov", "prores")] {
        let path = dir.join(format!("hw-{codec}.{ext}"));
        let s = ExportSettings { format, path: path.to_string_lossy().into_owned(), ..Default::default() };
        if assembly_platform::vt_encode::factory(format, 320, 180, FrameRate::FPS_24, &s).is_none() {
            eprintln!("SKIPPED: VideoToolbox declined {}", format.label());
            continue;
        }
        assert_eq!(export_leader(&s).frames, 48);
        let bytes = std::fs::read(&path).unwrap();
        let file = assembly_isobmff::open(bytes.as_slice()).unwrap();
        let vt = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
        assert_eq!(file.tracks[vt].samples.len(), 48, "{}: every frame muxed", format.label());
        assert!(file.track_of_kind(assembly_isobmff::TrackKind::Audio).is_some(), "{}: audio track", format.label());
        // our decoders read every picture back
        let entry = file.tracks[vt].entries[0].clone();
        let mut dec = assembly_codecs::software_video_decoder(&entry).unwrap();
        let mut n = 0;
        for i in 0..48 {
            n += dec.decode(&file.read_sample(bytes.as_slice(), vt, i).unwrap(), i as i64).unwrap().len();
        }
        n += dec.flush().len();
        assert_eq!(n, 48, "{}: every picture decodes", format.label());
        // and so does ffprobe (oracle), when installed
        if let Some(ffprobe) = assembly_testkit::ffprobe() {
            let out = std::process::Command::new(ffprobe)
                .args(["-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries", "stream=codec_name,nb_read_frames", "-of", "csv=p=0"])
                .arg(&path)
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("{codec},48"), "{}", format.label());
        }
        // Hardware Encoding off: our encoder's exact file
        let sw = |name: &str| ExportSettings { format, hardware_encoding: false, path: dir.join(name).to_string_lossy().into_owned(), ..Default::default() };
        export_leader(&sw(&format!("sw-{codec}.{ext}")));
        assert_ne!(std::fs::read(dir.join(format!("sw-{codec}.{ext}"))).unwrap(), bytes, "{}: off uses the software encoder", format.label());
        // tagged BT.709 like the software file (at this SD size VideoToolbox guesses BT.601 untold)
        if let Some(ffprobe) = assembly_testkit::ffprobe() {
            let tags = |p: &std::path::Path| {
                let out = std::process::Command::new(&ffprobe)
                    .args([
                        "-v",
                        "error",
                        "-select_streams",
                        "v:0",
                        "-show_entries",
                        "stream=color_range,color_space,color_transfer,color_primaries",
                        "-of",
                        "csv=p=0",
                    ])
                    .arg(p)
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            };
            let (hw, sw) = (tags(&path), tags(&dir.join(format!("sw-{codec}.{ext}"))));
            assert_eq!(hw, sw, "{}: hardware and software files carry the same colour tags", format.label());
            assert_eq!(hw, "tv,bt709,bt709,bt709", "{}", format.label());
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// HEVC exports from the hardware encoder are `hvc1` MP4s (the tag QuickTime and Apple devices
/// play) with every frame and the right duration, Main and Main 10; ffprobe (oracle, when
/// installed) reads the same. The files are deleted afterwards.
#[test]
fn hardware_hevc_exports_are_hvc1() {
    assembly_platform::register();
    let dir = std::env::temp_dir().join(format!("fc-vt-hevc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (profile, name, pix) in [(HevcProfile::Main, "Main", "yuv420p"), (HevcProfile::Main10, "Main 10", "yuv420p10le")] {
        let path = dir.join(format!("{}.mp4", name.replace(' ', "")));
        let s = ExportSettings { format: Format::Hevc, hevc_profile: profile, path: path.to_string_lossy().into_owned(), ..Default::default() };
        if assembly_platform::vt_encode::factory(Format::Hevc, 320, 180, FrameRate::FPS_24, &s).is_none() {
            eprintln!("SKIPPED: VideoToolbox declined HEVC {name}");
            continue;
        }
        assert_eq!(export_leader(&s).frames, 48);
        let bytes = std::fs::read(&path).unwrap();
        let file = assembly_isobmff::open(bytes.as_slice()).unwrap();
        let vt = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
        let t = &file.tracks[vt];
        assert_eq!(&t.entries[0].format.0, b"hvc1", "{name}");
        assert!(matches!(t.entries[0].codec, assembly_isobmff::CodecConfig::Hevc(_)), "{name}: hvcC");
        assert_eq!(t.samples.len(), 48, "{name}: every frame muxed");
        assert_eq!(t.duration, 2 * u64::from(t.timescale), "{name}: 2 s");
        assert!(t.samples[0].is_sync, "{name}: starts with a keyframe");
        let mut dec = assembly_codecs::software_video_decoder(&t.entries[0]).unwrap();
        let mut n = 0;
        for i in 0..48 {
            n += dec.decode(&file.read_sample(bytes.as_slice(), vt, i).unwrap(), i as i64).unwrap().len();
        }
        n += dec.flush().len();
        assert_eq!(n, 48, "{name}: every picture decodes");
        if let Some(ffprobe) = assembly_testkit::ffprobe() {
            let out = std::process::Command::new(ffprobe)
                .args(["-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries"])
                .arg("stream=codec_name,codec_tag_string,profile,pix_fmt,nb_read_frames,duration")
                .args(["-of", "csv=p=0"])
                .arg(&path)
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("hevc,{name},hvc1,{pix},2.000000,48"), "{name}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Size, speed and quality of HEVC against H.264 on a 1080p moving test pattern, same target
/// bitrate (not a pass/fail test: `cargo test -p assembly-platform --test vt_encode -- --ignored
/// --nocapture`). Nothing is written to disk.
#[test]
#[ignore]
fn hevc_vs_h264_size_and_speed() {
    let (w, h, frames) = (1920u32, 1080u32, 120u64);
    let pic = |i: u64| {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x + i as u32 * 4) % 256) as u8;
                let g = (y * 255 / h) as u8;
                let b = if (x + y + i as u32 * 3) % 64 < 32 { 220 } else { 30 };
                px.extend_from_slice(&[r, g, b, 255]);
            }
        }
        px
    };
    let pictures: Vec<Vec<u8>> = (0..frames).map(pic).collect();
    let runs = [
        ("H.264 High, VideoToolbox", ExportSettings { format: Format::H264, ..Default::default() }, frames),
        ("HEVC Main, VideoToolbox", ExportSettings { format: Format::Hevc, ..Default::default() }, frames),
        ("HEVC Main 10, VideoToolbox", ExportSettings { format: Format::Hevc, hevc_profile: HevcProfile::Main10, ..Default::default() }, frames),
    ];
    for kbps in [4_000u32, 10_000] {
        for (label, s, n) in &runs {
            let s = ExportSettings { bitrate_kbps: kbps, max_bitrate_kbps: Some(kbps * 3 / 2), ..s.clone() };
            let mut enc = match assembly_platform::vt_encode::factory(s.format, w, h, FrameRate::FPS_24, &s) {
                Some(e) => e.unwrap(),
                None => {
                    eprintln!("{label}: declined");
                    continue;
                }
            };
            let t0 = std::time::Instant::now();
            let mut packets = Vec::new();
            for (i, rgba) in pictures.iter().take(*n as usize).enumerate() {
                packets.extend(enc.encode(&EncoderFrame { width: w, height: h, rgba, hdr: None, yuv: None, index: i as u64 }).unwrap());
            }
            packets.extend(enc.flush().unwrap());
            let secs = t0.elapsed().as_secs_f64();
            let entry = enc.sample_entry();
            let bytes: usize = packets.iter().map(|p| p.data.len()).sum();
            let mut dec = assembly_codecs::software_video_decoder(&entry).unwrap();
            let mut decoded = Vec::new();
            for (i, p) in packets.iter().enumerate() {
                decoded.extend(dec.decode(&p.data, i as i64).unwrap());
            }
            decoded.extend(dec.flush());
            decoded.sort_by_key(|f| f.pts);
            let mut db = 0.0;
            for (i, f) in decoded.iter().enumerate() {
                let y: Vec<u16> = match &f.frame.data {
                    PixelData::Yuv8 { planes, .. } => planes[0].iter().map(|v| u16::from(*v) << 2).collect(),
                    PixelData::Yuv16 { planes, bits, .. } => planes[0].iter().map(|v| v << (10 - bits)).collect(),
                    other => panic!("unexpected picture {other:?}"),
                };
                let (mut ry, mut cb, mut cr) = (vec![0u16; (w * h) as usize], vec![0u16; (w * h / 2) as usize], vec![0u16; (w * h / 2) as usize]);
                assembly_export::rgba_to_yuv422_10(&pictures[i], w as usize, h as usize, &mut ry, &mut cb, &mut cr);
                db += psnr(&y, &ry, 1023.0);
            }
            let secs_of_video = *n as f64 / 24.0;
            eprintln!(
                "{kbps:>6} kbps  {label:<28} {:>6.0} kB/s of video  {:>6.1} fps  PSNR-Y {:.2} dB  ({n} frames)",
                bytes as f64 / 1000.0 / secs_of_video,
                *n as f64 / secs,
                db / decoded.len().max(1) as f64
            );
        }
    }
}
