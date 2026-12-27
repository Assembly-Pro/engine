//! An export depends only on the project and the settings: the same file on every machine, however
//! many cores render it and however the work is cut into steps.

use super::*;
use crate::tests::{project, project_with};

fn tmp(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("fc-export-det-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name).to_string_lossy().to_string()
}

/// Export on a machine with `threads` cores: `export` renders one frame per core of the pool it
/// runs in.
fn export_with_cores(threads: usize, settings: &ExportSettings) -> Vec<u8> {
    let (p, seq, m) = project();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
    pool.install(|| export(&p, seq, settings, &m, &Progress::default())).unwrap();
    std::fs::read(&settings.path).unwrap()
}

/// Export a step at a time with `batch` frames per step (the web app uses 1).
fn export_stepped(batch: i64, settings: &ExportSettings) -> Vec<u8> {
    let (p, seq, m) = project();
    let prog = Progress::default();
    let mut ex = Exporter::new(p, seq, settings, &prog).unwrap();
    ex.set_batch(batch);
    while !matches!(ex.step(&m, &prog).unwrap(), Step::Done(_)) {}
    std::fs::read(&settings.path).unwrap()
}

/// Export a step at a time, with or without rendering the next batch during the encode. The
/// picture changes every frame (counting leader), so a batch rendered for the wrong frames shows.
fn export_pipelined(pipelined: bool, settings: &ExportSettings) -> Vec<u8> {
    let (p, seq, m) = project_with(assembly_media::Generator::CountingLeader);
    let prog = Progress::default();
    let mut ex = Exporter::new(p, seq, settings, &prog).unwrap();
    ex.set_batch(4);
    ex.set_pipelined(pipelined);
    let mut steps = 0;
    while !matches!(ex.step(&m, &prog).unwrap(), Step::Done(_)) {
        steps += 1;
        if pipelined && steps == 1 {
            assert_eq!(ex.ahead.as_ref().map(|(at, frames)| (*at, frames.len())), Some((4, 4)), "the second batch rendered during the first step");
        }
    }
    std::fs::read(&settings.path).unwrap()
}

#[test]
fn pipelined_export_gives_the_same_file() {
    for (format, ext) in [(Format::ProRes, "mov"), (Format::H264, "mp4"), (Format::Mjpeg, "mov"), (Format::DnxHr, "mov")] {
        let settings = |name: &str| ExportSettings { format, path: tmp(&format!("pipe-{name}.{ext}")), ..Default::default() };
        let one_by_one = export_pipelined(false, &settings(&format!("{}-off", format.id())));
        let overlapped = export_pipelined(true, &settings(&format!("{}-on", format.id())));
        assert!(one_by_one == overlapped, "{}: the pipelined export differs", format.label());
    }
    // two-pass VBR: both passes overlap
    let settings =
        |name: &str| ExportSettings { bitrate_mode: crate::BitrateMode::Vbr2Pass, path: tmp(&format!("pipe-2pass-{name}.mp4")), ..Default::default() };
    assert!(export_pipelined(false, &settings("off")) == export_pipelined(true, &settings("on")), "two-pass H.264 differs");
}

#[test]
fn same_file_whatever_the_core_count() {
    // 24 frames: one full interleave group and a partial one
    for (format, ext) in [(Format::ProRes, "mov"), (Format::H264, "mp4"), (Format::Mjpeg, "mov")] {
        let settings = |name: &str| ExportSettings { format, path: tmp(&format!("{name}.{ext}")), ..Default::default() };
        let reference = export_with_cores(2, &settings(&format!("{}-2", format.id())));
        for threads in [3, 5, 16] {
            let other = export_with_cores(threads, &settings(&format!("{}-{threads}", format.id())));
            assert!(reference == other, "{}: {threads} cores give a different file than 2 cores", format.label());
        }
        for batch in [1, 7] {
            let other = export_stepped(batch, &settings(&format!("{}-b{batch}", format.id())));
            assert!(reference == other, "{}: {batch} frame(s) per step give a different file", format.label());
        }
    }
}

/// Slice NAL units (types 1 and 5) in a length-prefixed (4-byte) H.264 sample.
fn slices_in(sample: &[u8]) -> usize {
    let (mut n, mut i) = (0, 0);
    while i + 4 <= sample.len() {
        let len = u32::from_be_bytes([sample[i], sample[i + 1], sample[i + 2], sample[i + 3]]) as usize;
        if let Some(&h) = sample.get(i + 4)
            && matches!(h & 0x1f, 1 | 5)
        {
            n += 1;
        }
        i += 4 + len;
    }
    n
}

#[test]
fn h264_slices_follow_the_frame_size_not_the_cores() {
    // 4096 lines = 256 macroblock rows: one slice per four rows on every machine, also on machines
    // with fewer than 64 cores (the encoder's default caps the slices at the core count)
    let path = tmp("tall.mp4");
    let s = ExportSettings { format: Format::H264, path: path.clone(), frame_size: Some((64, 4096)), include_audio: false, ..Default::default() };
    let (p, seq, m) = project();
    export(&p, seq, &s, &m, &Progress::default()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let file = assembly_isobmff::open(bytes.as_slice()).unwrap();
    let vt = file.track_of_kind(assembly_isobmff::TrackKind::Video).unwrap();
    assert_eq!(file.tracks[vt].samples.len(), 24);
    for i in 0..file.tracks[vt].samples.len() {
        let sample = file.read_sample(bytes.as_slice(), vt, i).unwrap();
        assert_eq!(slices_in(&sample), 64, "picture {i}");
    }
}

#[test]
fn parallel_intra_encoding_gives_the_same_packets() {
    // ProRes (422 HQ and 4444 with alpha) and Motion-JPEG code a batch of frames in parallel
    let pictures: Vec<Vec<u8>> =
        (0..6u32).map(|i| (0..64 * 32u32).flat_map(|p| [(p * 7 + i * 13) as u8, (p / 64 * 9) as u8, (i * 40) as u8, (p % 255) as u8]).collect()).collect();
    let frames: Vec<EncoderFrame> =
        pictures.iter().enumerate().map(|(i, rgba)| EncoderFrame { width: 64, height: 32, rgba, hdr: None, yuv: None, index: i as u64 }).collect();
    for s in [
        ExportSettings { format: Format::ProRes, ..Default::default() },
        ExportSettings { format: Format::ProRes, prores_profile: "4444".into(), include_alpha: true, ..Default::default() },
        ExportSettings { format: Format::Mjpeg, ..Default::default() },
    ] {
        let make = || video_factories().read().unwrap().iter().find_map(|f| f(s.format, 64, 32, assembly_time::FrameRate::FPS_24, &s)).unwrap().unwrap();
        let mut one = make();
        let one_by_one: Vec<Vec<u8>> = frames.iter().flat_map(|f| one.encode(f).unwrap()).map(|p| p.data).collect();
        let together: Vec<Vec<u8>> = make().encode_frames(&frames).unwrap().into_iter().flatten().map(|p| p.data).collect();
        assert!(one_by_one == together, "{}: parallel encoding changed the packets", s.format.label());
    }
}

/// Software exports are the files `v1/integrate` @ 7a188ef6 wrote before the fast exporter
/// (render/encode overlap, parallel intra encoding): FNV-1a 64 of each file, recorded with that
/// build. A change here is a change of every software export: record it on purpose.
/// Re-recorded 2026-11-21: the writer tag (QuickTime ©too, H.264 SEI) says Assembly Pro now.
/// Re-recorded 2026-11-28 for version 0.3.0: only the version in those writer tags changed (checked by
/// putting 0.2.1 back into the new files: each hashes to the old value).
/// Re-recorded 2026-12-27 for version 0.3.1, checked the same way.
#[test]
fn software_files_match_the_golden_files() {
    let golden = [
        (Format::ProRes, "mov", 0x53b3_3a12_15ba_8358u64),
        (Format::H264, "mp4", 0xee55_dcde_c943_4aaa),
        (Format::Mjpeg, "mov", 0xc0fe_d78c_efd3_7cb9),
        (Format::DnxHr, "mov", 0xfc0e_854d_dd87_5eb7),
    ];
    for (format, ext, want) in golden {
        let path = tmp(&format!("golden-{}.{ext}", format.id()));
        let (p, seq, m) = project_with(assembly_media::Generator::CountingLeader);
        export(&p, seq, &ExportSettings { format, path: path.clone(), gpu: GpuMode::Off, ..Default::default() }, &m, &Progress::default()).unwrap();
        let h = std::fs::read(&path).unwrap().iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
        assert_eq!(h, want, "{}: the software file changed ({h:#018x})", format.label());
    }
}
