//! Exports read ProRes sources exactly: VideoToolbox ProRes pictures are within a code of
//! `assembly-prores` (not bit-exact), so inside an export (`assembly_media::cancel::exact_decoding`)
//! the factory declines ProRes and pictures it decoded earlier (playback) are not served from the
//! cache. An export of a ProRes source is byte-identical with Hardware decoding Auto and Off, also
//! after the same source played with VideoToolbox. Its own test binary: the switch is
//! process-wide. Skips without ffmpeg (fixture generator) or without a ProRes hardware decoder.
#![cfg(target_os = "macos")]

mod common;

use std::sync::Arc;

use assembly_export::{ExportSettings, Format};
use assembly_media::FrameRequest;
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{Tick, TimeRange};
use common::*;

/// Export the clip of `path` (opened as a fresh source unless `src` is given) as software ProRes
/// 422 HQ and return the file's bytes.
fn export(path: &std::path::Path, src: Option<assembly_media::SharedSource>, out: &std::path::Path) -> Vec<u8> {
    let src = src.unwrap_or_else(|| assembly_codecs::open_bytes("prores_422.mov", std::fs::read(path).unwrap().into()).unwrap());
    let info = src.info().clone();
    let r = info.frame_rate();
    let mut p = Project::new("prores-export");
    let clip = MediaClip {
        media: MediaRef::File { path: path.to_string_lossy().into_owned() },
        info: info.clone(),
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    let id = p.add_item("prores", Label::Iris, ItemKind::Media(clip), None);
    let mut map = assembly_render::SourceMap::default();
    map.0.insert(id, src);
    let seq = p.new_sequence("s", SequenceSettings { width: 640, height: 360, frame_rate: r, ..Default::default() }, 1, 0, None);
    let it = p.make_track_item(id, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(it);
    let s = ExportSettings { format: Format::ProRes, hardware_encoding: false, path: out.to_string_lossy().into_owned(), ..Default::default() };
    assert_eq!(assembly_export::export(&Arc::new(p), seq, &s, &map, &assembly_export::Progress::default()).unwrap().frames, 24);
    std::fs::read(out).unwrap()
}

#[test]
fn prores_source_exports_are_identical_with_hardware_decoding_on_and_off() {
    let ff = assembly_testkit::require_ffmpeg!();
    let args = ["-f", "lavfi", "-i", "testsrc2=s=640x360:r=24:d=1,noise=alls=12:allf=t", "-c:v", "prores_ks", "-profile:v", "2", "-pix_fmt", "yuv422p10le"];
    let Some(path) = fixture(&ff, "prores_422.mov", &args) else { return };
    let s = read_stream(&path);
    assembly_platform::register();
    if assembly_platform::vt_prores::VtProResDecoder::new(&s.entry).is_err() {
        eprintln!("SKIPPED: no ProRes hardware decoder");
        return;
    }
    let dir = std::env::temp_dir().join(format!("fc-prores-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    assembly_codecs::hw::set_hardware_decoding(false);
    let off = export(&path, None, &dir.join("off.mov"));

    assembly_codecs::hw::set_hardware_decoding(true);
    // outside an export the factory hands out VideoToolbox ProRes (the playback path)
    let d = assembly_codecs::make_video_decoder(&s.entry).unwrap();
    assert_eq!(d.name(), "VideoToolbox ProRes");
    assert!(!d.exact());
    let auto = export(&path, None, &dir.join("auto.mov"));
    assert!(auto == off, "Auto: export bytes differ from Hardware decoding Off");

    // a source that played first (its cache holds VideoToolbox pictures, its spare decoder is one)
    let src = assembly_codecs::open_bytes("prores_422.mov", std::fs::read(&path).unwrap().into()).unwrap();
    let rate = src.info().frame_rate();
    let h0 = assembly_codecs::hw::hw_stats();
    for i in 0..24 {
        src.video_frame(FrameRequest::full(rate.tick_of(i))).unwrap();
    }
    assert!(assembly_codecs::hw::hw_stats().frames > h0.frames, "playback decoded on VideoToolbox");
    let played = export(&path, Some(src), &dir.join("played.mov"));
    assert!(played == off, "after playback: export bytes differ from Hardware decoding Off");
    let _ = std::fs::remove_dir_all(&dir);
}
