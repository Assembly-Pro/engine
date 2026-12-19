//! Settings ▸ Playback ▸ Hardware decoding through the decoder registry and the media stack:
//! Off gives the software decoder (and no hardware frames), Auto the hardware one where the
//! system has it (on Windows only with `APPA_WINDOWS_HW_DECODE=1`). Its own test binary:
//! the switch is process-wide.

mod common;

use assembly_media::FrameRequest;
use common::*;

#[test]
fn off_uses_the_software_decoder() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(path) = named(&ff, "hevc_main.mp4") else { return };
    let s = read_stream(&path);
    let available = assembly_platform::register();
    assert_eq!(assembly_platform::register(), available, "registering twice is harmless");
    #[cfg(windows)]
    if std::env::var(assembly_platform::WINDOWS_HW_DECODE_ENV).is_err() {
        assert!(matches!(available, assembly_platform::Availability::Unavailable(_)), "Media Foundation decoding is off by default: {available:?}");
    }

    assembly_codecs::hw::set_hardware_decoding(false);
    let d = assembly_codecs::make_video_decoder(&s.entry).unwrap();
    assert_eq!(d.name(), "Assembly Pro HEVC");
    let bytes: std::sync::Arc<[u8]> = std::fs::read(&path).unwrap().into();
    let (g0, h0) = (assembly_codecs::gop_stats(), assembly_codecs::hw::hw_stats());
    let src = assembly_codecs::open_bytes("hevc_main.mp4", bytes.clone()).unwrap();
    let rate = src.info().frame_rate();
    for i in 0..30 {
        src.video_frame(FrameRequest::full(rate.tick_of(i))).unwrap();
    }
    assert!(assembly_codecs::gop_stats().frames > g0.frames, "frames counted");
    assert_eq!(assembly_codecs::hw::hw_stats().frames, h0.frames, "Off: no hardware frames");

    assembly_codecs::hw::set_hardware_decoding(true);
    let d = assembly_codecs::make_video_decoder(&s.entry).unwrap();
    let hw = assembly_platform::hardware_decoder_for(&s.entry);
    if !hw {
        eprintln!("SKIPPED (Auto half): no hardware decoder ({available:?})");
        assert_eq!(d.name(), "Assembly Pro HEVC");
        return;
    }
    assert!(matches!(d.name(), "VideoToolbox HEVC" | "Media Foundation HEVC"), "{}", d.name());
    let h1 = assembly_codecs::hw::hw_stats();
    let src = assembly_codecs::open_bytes("hevc_main.mp4", bytes).unwrap();
    for i in 0..30 {
        src.video_frame(FrameRequest::full(rate.tick_of(i))).unwrap();
    }
    let h2 = assembly_codecs::hw::hw_stats();
    assert!(h2.frames > h1.frames && h2.sessions > h1.sessions, "Auto: hardware frames {h1:?} → {h2:?}");

    // the Windows kill switch: APPA_WINDOWS_HW_DECODE=0 leaves the stream to the software decoder
    #[cfg(windows)]
    {
        let old = std::env::var(assembly_platform::WINDOWS_HW_DECODE_ENV).ok();
        set_env(Some("0"));
        assert!(!assembly_platform::hardware_decoder_for(&s.entry), "APPA_WINDOWS_HW_DECODE=0: no hardware decoder");
        set_env(old.as_deref());
    }
}

/// Set (or remove) `APPA_WINDOWS_HW_DECODE` for this process.
#[cfg(windows)]
#[allow(unsafe_code)]
fn set_env(v: Option<&str>) {
    // SAFETY: this test binary has one test and no other thread reads the environment meanwhile.
    unsafe {
        match v {
            Some(v) => std::env::set_var(assembly_platform::WINDOWS_HW_DECODE_ENV, v),
            None => std::env::remove_var(assembly_platform::WINDOWS_HW_DECODE_ENV),
        }
    }
}
