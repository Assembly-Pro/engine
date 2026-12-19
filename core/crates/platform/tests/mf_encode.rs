//! Media Foundation export encoding (Windows): H.264, HEVC Main and HEVC Main 10 streams from the
//! hardware encoder MFT decode with Assembly Pro Engine's own decoders to the export's own luma of every
//! frame (PSNR), one sample per frame in order, a keyframe first; a failure on the first frame
//! continues in software, a later one stops the export and turns hardware encoding off for the
//! process; the factory declines what this path does not take; full exports through
//! `assembly_export::export` are complete files. Skips (prints `SKIPPED`) when the PC has no
//! hardware encoder for a format.
//!
//! Written 2026-11-21 without a Windows machine: compiled for `x86_64-pc-windows-msvc`, never run.
//! See `docs/perf-lanes/windows.md`.
#![cfg(windows)]

use assembly_export::{ColorSignal, EncodedPacket, EncoderFrame, ExportSettings, FieldOrder, Format, H264Pass, HevcProfile, VideoEncoder};
use assembly_frame::PixelData;
use assembly_platform::mf_encode::{MfEncoder, factory, with_software_fallback};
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

fn settings(format: Format) -> ExportSettings {
    ExportSettings { format, bitrate_kbps: 8000, ..Default::default() }
}

/// The hardware encoder for `s`, or `None` (skip) when this PC has none.
fn hardware(s: &ExportSettings) -> Option<MfEncoder> {
    match MfEncoder::new(s.format, W, H, FrameRate::FPS_24, s) {
        Ok(e) => {
            eprintln!("{}: {}", s.format.label(), e.mft_name());
            Some(e)
        }
        Err(why) => {
            eprintln!("SKIPPED: no Media Foundation hardware encoder for {} ({why})", s.format.label());
            None
        }
    }
}

fn encode_all(enc: &mut dyn VideoEncoder) -> Vec<EncodedPacket> {
    let mut packets = Vec::new();
    for i in 0..FRAMES {
        let rgba = picture(i);
        packets.extend(enc.encode(&EncoderFrame { width: W, height: H, rgba: &rgba, hdr: None, yuv: None, index: i }).unwrap());
    }
    packets.extend(enc.flush().unwrap());
    packets
}

/// Luma of every decoded picture, scaled to 10 bits.
fn decode_luma(entry: &assembly_isobmff::SampleEntry, packets: &[EncodedPacket]) -> Vec<Vec<u16>> {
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
    let (mut y, mut cb, mut cr) = (Vec::new(), Vec::new(), Vec::new());
    assembly_export::rgba_to_yuv420_10(&picture(i), W as usize, H as usize, &mut y, &mut cb, &mut cr);
    y
}

fn check(s: &ExportSettings, min_db: f64) {
    let label = s.format.label();
    let Some(mut enc) = hardware(s) else { return };
    let packets = encode_all(&mut enc);
    let entry = enc.sample_entry();
    assert_eq!(packets.len() as u64, FRAMES, "{label}: one sample per frame");
    assert!(packets[0].key, "{label}: starts with a keyframe");
    assert!(packets.iter().all(|p| p.composition_offset == 0 && p.duration == 1), "{label}: in presentation order");
    let luma = decode_luma(&entry, &packets);
    assert_eq!(luma.len() as u64, FRAMES, "{label}: every frame decodes");
    for (i, y) in luma.iter().enumerate() {
        let db = psnr(y, &reference_luma(i as u64), 1023.0);
        assert!(db > min_db, "{label} frame {i}: {db:.1} dB");
    }
}

#[test]
fn hardware_h264_decodes_to_the_export_pictures() {
    check(&settings(Format::H264), 38.0);
}

#[test]
fn hardware_hevc_decodes_to_the_export_pictures() {
    check(&settings(Format::Hevc), 38.0);
    check(&ExportSettings { hevc_profile: HevcProfile::Main10, ..settings(Format::Hevc) }, 38.0);
}

#[test]
fn declined_exports_keep_the_software_encoders() {
    let base = settings(Format::H264);
    let declined = [
        ExportSettings { hardware_encoding: false, ..base.clone() },
        ExportSettings { format: Format::MxfOp1a, ..base.clone() },
        ExportSettings { signal: ColorSignal { primaries: 9, transfer: 16, matrix: 9 }, ..base.clone() },
        ExportSettings { field_order: FieldOrder::UpperFirst, ..base.clone() },
        ExportSettings { h264_pass: H264Pass::First, ..base.clone() },
        ExportSettings { h264_level: Some(41), ..base.clone() },
        ExportSettings { format: Format::ProRes, ..base.clone() },
        ExportSettings { format: Format::DnxHr, ..base.clone() },
        ExportSettings { format: Format::Hevc, hardware_encoding: false, ..base.clone() },
    ];
    for s in &declined {
        let video = if s.format.is_mxf() { Format::H264 } else { s.format };
        assert!(factory(video, W, H, FrameRate::FPS_24, s).is_none(), "{s:?} must use the software encoder");
    }
}

/// A failure on the first frame: the whole export is Assembly Pro Engine's encoder (same stream as Hardware
/// encoding off), and the factory still takes the next export. (A failure after frames were taken
/// is `tests/mf_encode_stop.rs`: it sets process-wide state.)
#[test]
fn a_first_frame_failure_continues_in_software() {
    for format in [Format::H264, Format::Hevc] {
        let s = settings(format);
        let Some(mut hw) = hardware(&s) else { continue };
        hw.fail_after(0);
        let mut enc = with_software_fallback(hw, format, W, H, FrameRate::FPS_24, &s);
        let packets = encode_all(enc.as_mut());
        let mut sw = assembly_export::software_encoder(format, W, H, FrameRate::FPS_24, &s).unwrap();
        let reference = encode_all(sw.as_mut());
        assert_eq!(packets.len(), reference.len(), "{}", format.label());
        assert!(packets.iter().zip(&reference).all(|(a, b)| a.data == b.data), "{}: the software encoder's exact stream", format.label());
        assert_eq!(enc.sample_entry(), sw.sample_entry(), "{}", format.label());
        assert!(factory(format, W, H, FrameRate::FPS_24, &s).is_some(), "{}: the factory still takes the next export", format.label());
    }
}

/// A 2 s 320x180 counting leader with a tone, exported through `assembly_export::export`.
fn export_leader(s: &ExportSettings) -> assembly_export::Report {
    use assembly_media::generators::GeneratorSource;
    use assembly_media::{Generator, MediaSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
    use assembly_time::{Tick, TimeRange};
    let r = FrameRate::FPS_24;
    let mut p = Project::new("mf");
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
    assembly_export::export(&std::sync::Arc::new(p), seq, s, &map, &assembly_export::Progress::default()).unwrap()
}

/// Full exports (H.264 + AAC, HEVC Main / Main 10 + AAC) through the registered factory: every
/// frame muxed, readable by our decoders and by ffprobe (oracle, when installed), `hvc1` for HEVC,
/// BT.709 tags like the software file. The files are deleted afterwards.
#[test]
fn hardware_exports_are_complete_files() {
    assembly_platform::register();
    let dir = std::env::temp_dir().join(format!("fc-mf-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (format, profile, codec) in
        [(Format::H264, HevcProfile::Main, "h264"), (Format::Hevc, HevcProfile::Main, "hevc"), (Format::Hevc, HevcProfile::Main10, "hevc")]
    {
        let name = format!("hw-{}-{profile:?}.mp4", format.id());
        let path = dir.join(&name);
        let s = ExportSettings { format, hevc_profile: profile, path: path.to_string_lossy().into_owned(), ..Default::default() };
        if MfEncoder::new(format, 320, 180, FrameRate::FPS_24, &s).is_err() {
            eprintln!("SKIPPED: no Media Foundation hardware encoder for {} {profile:?}", format.label());
            continue;
        }
        assert_eq!(export_leader(&s).frames, 48);
        let bytes = std::fs::read(&path).unwrap();
        let file = assembly_isobmff::open(bytes.as_slice()).unwrap();
        let vt = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
        assert_eq!(file.tracks[vt].samples.len(), 48, "{name}: every frame muxed");
        let entry = file.tracks[vt].entries[0].clone();
        if format == Format::Hevc {
            assert_eq!(&entry.format.0, b"hvc1", "{name}");
        }
        let mut dec = assembly_codecs::software_video_decoder(&entry).unwrap();
        let mut n = 0;
        for i in 0..48 {
            n += dec.decode(&file.read_sample(bytes.as_slice(), vt, i).unwrap(), i as i64).unwrap().len();
        }
        n += dec.flush().len();
        assert_eq!(n, 48, "{name}: every picture decodes");
        let sw_path = dir.join(format!("sw-{name}"));
        export_leader(&ExportSettings { hardware_encoding: false, path: sw_path.to_string_lossy().into_owned(), ..s.clone() });
        assert_ne!(std::fs::read(&sw_path).unwrap(), bytes, "{name}: the hardware file is not the software one");
        if let Some(ffprobe) = assembly_testkit::ffprobe() {
            let probe = |p: &std::path::Path, entries: &str| {
                let out = std::process::Command::new(&ffprobe)
                    .args(["-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries", entries, "-of", "csv=p=0"])
                    .arg(p)
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            };
            assert_eq!(probe(&path, "stream=codec_name,nb_read_frames"), format!("{codec},48"), "{name}");
            let tags = "stream=color_range,color_space,color_transfer,color_primaries";
            assert_eq!(probe(&path, tags), probe(&sw_path, tags), "{name}: same colour tags as the software file");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
