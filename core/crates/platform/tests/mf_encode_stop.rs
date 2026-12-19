//! Media Foundation export encoding (Windows): a hardware encoder that fails after it took frames
//! stops the export with an error naming the cause (its packets are already muxed with its
//! parameter sets, so a silent switch would make a broken file), and the factory declines from
//! then on in this process, so the next export uses Assembly Pro Engine's own encoder. Its own test binary:
//! that switch is process-wide. Skips when the PC has no hardware H.264 encoder.
//!
//! Written 2026-11-21 without a Windows machine: compiled for `x86_64-pc-windows-msvc`, never run.
#![cfg(windows)]

use assembly_export::{EncoderFrame, ExportSettings, Format};
use assembly_platform::mf_encode::{MfEncoder, factory, with_software_fallback};
use assembly_time::FrameRate;

const W: u32 = 320;
const H: u32 = 192;

#[test]
fn a_mid_export_failure_stops_and_turns_hardware_encoding_off() {
    let s = ExportSettings { format: Format::H264, bitrate_kbps: 8000, ..Default::default() };
    let mut hw = match MfEncoder::new(Format::H264, W, H, FrameRate::FPS_24, &s) {
        Ok(e) => e,
        Err(why) => {
            eprintln!("SKIPPED: no Media Foundation hardware H.264 encoder ({why})");
            return;
        }
    };
    hw.fail_after(5);
    let mut enc = with_software_fallback(hw, Format::H264, W, H, FrameRate::FPS_24, &s);
    let rgba = vec![128u8; (W * H * 4) as usize];
    let mut failed = None;
    for i in 0..30 {
        if let Err(e) = enc.encode(&EncoderFrame { width: W, height: H, rgba: &rgba, hdr: None, yuv: None, index: i }) {
            failed = Some((i, e.to_string()));
            break;
        }
    }
    let (at, why) = failed.expect("the export stops");
    assert_eq!(at, 5);
    assert!(why.contains("test hook") && why.contains("export again"), "{why}");
    assert!(assembly_platform::hardware_encoder_failed());
    assert!(factory(Format::H264, W, H, FrameRate::FPS_24, &s).is_none(), "declined after a mid-export failure");
}
