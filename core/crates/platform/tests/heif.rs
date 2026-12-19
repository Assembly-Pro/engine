//! HEIF / HEIC photos through ImageIO (macOS): a photo made by the system's own encoder (`sips`,
//! a fixture generator) opens as a still of the right size and picture; damaged files never crash. Skips without `sips` / ffmpeg.
#![cfg(target_os = "macos")]

use std::process::{Command, Stdio};
use std::sync::Arc;

use assembly_media::MediaSource;
use assembly_media::reader::{ByteReader, HEAD_LEN, SharedReader};

struct Bytes(Vec<u8>);

impl ByteReader for Bytes {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let a = offset as usize;
        let src = self.0.get(a..a + buf.len()).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(src);
        Ok(())
    }
}

fn open(bytes: Vec<u8>) -> Option<Result<assembly_media::SharedSource, assembly_media::MediaError>> {
    let head = bytes[..bytes.len().min(HEAD_LEN)].to_vec();
    let r: SharedReader = Arc::new(Bytes(bytes));
    assembly_platform::imageio::reader_opener("photo.heic", &head, &r)
}

#[test]
fn heic_photos_open_as_stills() {
    let ff = assembly_testkit::require_ffmpeg!();
    let dir = assembly_testkit::fixtures_dir("platform");
    let (png, heic) = (dir.join("photo_soft.png"), dir.join("photo_soft.heic"));
    let made = Command::new(&ff)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:d=1,gblur=sigma=1.5", "-frames:v", "1"])
        .arg(&png)
        .stdin(Stdio::null())
        .status();
    let sips = Command::new("sips").args(["-s", "format", "heic"]).arg(&png).arg("--out").arg(&heic).stdout(Stdio::null()).status();
    if !made.is_ok_and(|s| s.success()) || !sips.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: cannot make a HEIC fixture");
        return;
    }
    let bytes = std::fs::read(&heic).unwrap();
    assert!(assembly_platform::imageio::is_heif(&bytes));
    let src = open(bytes.clone()).expect("taken").unwrap();
    let info = src.info();
    assert_eq!(info.kind, assembly_media::MediaKind::Still);
    let v = info.video.as_ref().unwrap();
    assert_eq!((v.width, v.height), (640, 360));
    let f = src.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap();
    let assembly_frame::PixelData::Rgba8(px) = &f.data else { panic!("RGBA8 still") };
    let reference = assembly_media::still::StillSource::decode("src.png", &std::fs::read(&png).unwrap()).unwrap();
    let rf = reference.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap();
    let assembly_frame::PixelData::Rgba8(want) = &rf.data else { panic!("RGBA8 reference") };
    let mse = px.iter().zip(want.iter()).map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2)).sum::<f64>() / want.len() as f64;
    let db = 10.0 * (65025.0 / mse.max(1e-9)).log10();
    assert!(db > 30.0, "{db:.1} dB against the source picture");

    // other files are not taken; damaged HEIF files give an error or (as ImageIO decodes what is
    // there) a partial picture, never a crash
    assert!(open(std::fs::read(&png).unwrap()).is_none());
    assert!(matches!(open(bytes[..64].to_vec()), Some(Err(_))), "header only");
    for cut in [16, bytes.len() / 3, bytes.len() - 1] {
        let _ = open(bytes[..cut].to_vec());
    }
    let mut flipped = bytes.clone();
    for i in (40..flipped.len()).step_by(97) {
        flipped[i] ^= 0x5a;
    }
    let _ = open(flipped);
}

/// A HEIC with transparency (the system encoder writes an alpha auxiliary image) keeps it through
/// ImageIO: a still with alpha, straight alpha matching the source ramp.
#[test]
fn heic_transparency_is_kept() {
    let ff = assembly_testkit::require_ffmpeg!();
    let dir = assembly_testkit::fixtures_dir("platform");
    let (png, heic) = (dir.join("alpha_ramp.png"), dir.join("alpha_ramp.heic"));
    let made = Command::new(&ff)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=0x3080c0:s=256x64:d=1,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='X'",
            "-frames:v",
            "1",
        ])
        .arg(&png)
        .stdin(Stdio::null())
        .status();
    let sips = Command::new("sips").args(["-s", "format", "heic"]).arg(&png).arg("--out").arg(&heic).stdout(Stdio::null()).status();
    if !made.is_ok_and(|s| s.success()) || !sips.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: cannot make a HEIC fixture");
        return;
    }
    let src = open(std::fs::read(&heic).unwrap()).expect("taken").unwrap();
    assert!(src.info().video.as_ref().unwrap().has_alpha, "transparency kept");
    let f = src.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap();
    let assembly_frame::PixelData::Rgba8(px) = &f.data else { panic!("RGBA8 still") };
    let (mut worst_a, mut worst_c) = (0u8, 0u8);
    for (i, p) in px.chunks_exact(4).enumerate() {
        let x = (i % 256) as u8;
        worst_a = worst_a.max(p[3].abs_diff(x));
        if x >= 64 {
            worst_c = worst_c.max(p[0].abs_diff(0x30)).max(p[1].abs_diff(0x80)).max(p[2].abs_diff(0xc0));
        }
    }
    assert!(worst_a <= 4 && worst_c <= 12, "alpha off by {worst_a}, colour by {worst_c}");
}

/// A HEIF wider than ImageIO's decode cap (20000 px) comes out scaled down to the cap, decoded at
/// that size, instead of being decoded at full size and refused after (a memory spike per photo).
#[test]
fn oversized_heif_is_decoded_scaled_down() {
    let ff = assembly_testkit::require_ffmpeg!();
    let dir = assembly_testkit::fixtures_dir("platform");
    let (png, heic) = (dir.join("wide.png"), dir.join("wide.heic"));
    let made = Command::new(&ff)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "color=c=gray:s=20000x800:d=1", "-frames:v", "1"])
        .arg(&png)
        .stdin(Stdio::null())
        .status();
    let sips = Command::new("sips").args(["-s", "format", "heic"]).arg(&png).arg("--out").arg(&heic).stdout(Stdio::null()).status();
    if !made.is_ok_and(|s| s.success()) || !sips.is_ok_and(|s| s.success()) {
        eprintln!("SKIPPED: cannot make a HEIC fixture");
        return;
    }
    let (w, h, rgba) = assembly_platform::imageio::decode(&std::fs::read(&heic).unwrap()).unwrap();
    assert!((14_000..=14_142).contains(&w), "{w}x{h}");
    assert_eq!(rgba.len(), w as usize * h as usize * 4);
}

/// JPEG XL through ImageIO: both signatures are taken, other files are not. No encoder ships with
/// macOS, so the decode check runs on a file named by `APPA_JXL_SAMPLE` (skipped otherwise).
#[test]
fn jpeg_xl_opens_as_a_still() {
    use assembly_platform::imageio::is_jxl;
    assert!(is_jxl(&[0xFF, 0x0A, 0xFA]));
    assert!(is_jxl(b"\0\0\0\x0CJXL \r\n\x87\n\0\0\0\x14ftypjxl "));
    assert!(!is_jxl(&[0xFF, 0xD8, 0xFF]) && !is_jxl(b"\x89PNG"));
    let Some(path) = std::env::var_os("APPA_JXL_SAMPLE") else {
        eprintln!("SKIPPED: set APPA_JXL_SAMPLE to a .jxl file to check decoding");
        return;
    };
    let src = open(std::fs::read(path).unwrap()).expect("taken").unwrap();
    let v = src.info().video.clone().unwrap();
    assert_eq!(src.info().kind, assembly_media::MediaKind::Still);
    let f = src.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap();
    assert_eq!((f.width, f.height), (v.width, v.height));
    eprintln!("decoded {}x{}", v.width, v.height);
}
