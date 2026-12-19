//! The pure-Rust HEIF / HEIC and JPEG XL readers (the path on Windows and every non-Apple system)
//! checked on a Mac against ImageIO (the macOS path) on the same files: photos made by the system's
//! own encoder (`sips`, a fixture generator: one picture and an iPhone-style grid of tiles) and
//! lossless JPEG XL files written here. `APPA_PHOTO_SAMPLES=<folder>` adds every `.heic` / `.heif` /
//! `.jxl` in that folder (real phone photos, rotated / 10-bit / alpha samples; never committed) and
//! prints the pixel differences per file. Skips without `sips` / ffmpeg.
#![cfg(target_os = "macos")]

use std::path::Path;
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

/// Pixel differences of two RGBA8 pictures over the colour channels, counting only pixels opaque
/// in both (ImageIO hands back premultiplied pixels, the pure-Rust readers straight ones).
struct Diff {
    psnr: f64,
    mean: f64,
    max: u8,
    /// Share of colour samples more than 8 levels apart.
    over8: f64,
}

fn diff(a: &[u8], b: &[u8]) -> Diff {
    assert_eq!(a.len(), b.len());
    let (mut se, mut sa, mut n, mut max, mut over) = (0f64, 0f64, 0usize, 0u8, 0usize);
    for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        if p[3] != 255 || q[3] != 255 {
            continue;
        }
        for k in 0..3 {
            let d = p[k].abs_diff(q[k]);
            se += f64::from(d).powi(2);
            sa += f64::from(d);
            max = max.max(d);
            over += usize::from(d > 8);
            n += 1;
        }
    }
    let n = n.max(1) as f64;
    Diff { psnr: 10.0 * (65025.0 / (se / n).max(1e-9)).log10(), mean: sa / n, max, over8: over as f64 / n }
}

/// Pure-Rust decode of a HEIF or JPEG XL file (RGBA8, its size).
fn rust_decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if assembly_platform::jxl::is_jxl(bytes) {
        assembly_platform::jxl::decode(bytes).map(|(w, h, p, _)| (w, h, p))
    } else {
        assembly_platform::heif::decode(bytes)
    }
}

/// Decode `bytes` both ways, print the differences, and return them.
fn compare(label: &str, bytes: &[u8]) -> Diff {
    let t = std::time::Instant::now();
    let (rw, rh, rust) = rust_decode(bytes).unwrap_or_else(|e| panic!("{label}: pure-Rust reader: {e}"));
    let rust_ms = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    let (iw, ih, io) = assembly_platform::imageio::decode(bytes).unwrap_or_else(|e| panic!("{label}: ImageIO: {e}"));
    let io_ms = t.elapsed().as_millis();
    assert_eq!((rw, rh), (iw, ih), "{label}: picture size (orientation applied)");
    let d = diff(&rust, &io);
    eprintln!(
        "PHOTO {label}: {rw}x{rh} psnr {:.1} dB, mean {:.2}, max {}, >8 levels {:.3}%, rust {rust_ms} ms, imageio {io_ms} ms",
        d.psnr,
        d.mean,
        d.max,
        d.over8 * 100.0
    );
    d
}

fn sips_heic(png: &Path, heic: &Path) -> bool {
    Command::new("sips").args(["-s", "format", "heic"]).arg(png).arg("--out").arg(heic).stdout(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn ffmpeg_png(ff: &Path, filter: &str, png: &Path) -> bool {
    Command::new(ff)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", filter, "-frames:v", "1"])
        .arg(png)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn open(name: &str, bytes: Vec<u8>, opener: assembly_media::ReaderOpener) -> Option<Result<assembly_media::SharedSource, assembly_media::MediaError>> {
    let head = bytes[..bytes.len().min(HEAD_LEN)].to_vec();
    let r: SharedReader = Arc::new(Bytes(bytes));
    opener(name, &head, &r)
}

#[test]
fn heic_from_the_system_encoder_matches_imageio() {
    let ff = assembly_testkit::require_ffmpeg!();
    let dir = assembly_testkit::fixtures_dir("platform");
    // one picture, and a 12 MP photo (the system encoder stores it as a grid of 512 x 512 tiles,
    // as phones do)
    for (name, filter, size) in
        [("rust_soft", "testsrc2=s=640x360:d=1,gblur=sigma=1.5", (640, 360)), ("rust_grid", "testsrc2=s=4032x3024:d=1,gblur=sigma=1", (4032, 3024))]
    {
        let (png, heic) = (dir.join(format!("{name}.png")), dir.join(format!("{name}.heic")));
        if !ffmpeg_png(&ff, filter, &png) || !sips_heic(&png, &heic) {
            eprintln!("SKIPPED: cannot make a HEIC fixture");
            return;
        }
        let bytes = std::fs::read(&heic).unwrap();
        if name == "rust_grid" {
            assert!(bytes.windows(4).any(|w| w == b"grid"), "the system encoder wrote a grid");
        }
        let d = compare(name, &bytes);
        assert!(d.psnr > 30.0, "{name}: pure-Rust vs ImageIO {:.1} dB", d.psnr);
        // both against the source picture: the pure-Rust reader is at least as close as ImageIO
        let st = assembly_media::still::StillSource::decode("src.png", &std::fs::read(&png).unwrap()).unwrap();
        let src = st.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).unwrap().to_rgba8();
        let (rust, io) = (assembly_platform::heif::decode(&bytes).unwrap().2, assembly_platform::imageio::decode(&bytes).unwrap().2);
        let (r, i) = (diff(&rust, &src), diff(&io, &src));
        eprintln!("PHOTO {name} vs source: pure-Rust {:.1} dB, ImageIO {:.1} dB", r.psnr, i.psnr);
        assert!(r.psnr > 40.0 && r.psnr + 1.0 >= i.psnr, "{name}: pure-Rust {:.1} dB, ImageIO {:.1} dB against the source", r.psnr, i.psnr);
        // and as a still through the opener other systems register
        let src = open("photo.heic", bytes, assembly_platform::heif::reader_opener).expect("taken").unwrap();
        assert_eq!(src.info().kind, assembly_media::MediaKind::Still);
        let v = src.info().video.clone().unwrap();
        assert_eq!((v.width, v.height), size);
    }
}

#[test]
fn jpeg_xl_matches_the_source_and_imageio() {
    use zune_core::bit_depth::BitDepth;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::EncoderOptions;
    let (w, h) = (96usize, 64usize);
    let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, ((i * 7) % 256) as u8, (i % w * 255 / w) as u8]).collect();
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let gray: Vec<u8> = rgba.chunks_exact(4).map(|p| p[1]).collect();
    let enc = |data: &[u8], cs| {
        let mut out = Vec::new();
        zune_jpegxl::JxlSimpleEncoder::new(data, EncoderOptions::new(w, h, cs, BitDepth::Eight)).encode(&mut out).unwrap();
        out
    };
    // lossless: the pure-Rust reader gives back the source pixels exactly
    let file = enc(&rgb, ColorSpace::RGB);
    let (fw, fh, got, alpha) = assembly_platform::jxl::decode(&file).unwrap();
    assert_eq!((fw as usize, fh as usize, alpha), (w, h, false));
    assert!(got.chunks_exact(4).zip(rgb.chunks_exact(3)).all(|(g, s)| g[..3] == *s && g[3] == 255), "RGB lossless");
    let d = compare("jxl_lossless_rgb", &file);
    assert!(d.psnr > 45.0, "pure-Rust vs ImageIO {:.1} dB", d.psnr);

    let (_, _, got, alpha) = assembly_platform::jxl::decode(&enc(&rgba, ColorSpace::RGBA)).unwrap();
    assert!(alpha, "alpha kept");
    assert_eq!(got, rgba, "RGBA lossless, straight alpha");
    // ImageIO (the macOS path) keeps the transparency too: straight alpha, colour within the
    // rounding of its premultiplied bitmap
    let (_, _, io, io_alpha) = assembly_platform::imageio::decode_with_alpha(&enc(&rgba, ColorSpace::RGBA)).unwrap();
    assert!(io_alpha, "ImageIO alpha kept");
    for (g, s) in io.chunks_exact(4).zip(rgba.chunks_exact(4)) {
        assert_eq!(g[3], s[3], "ImageIO alpha");
        let tol = if s[3] == 0 { 255 } else { 255 / u16::from(s[3]) + 1 };
        assert!((0..3).all(|k| u16::from(g[k].abs_diff(s[k])) <= tol), "ImageIO colour {g:?} vs {s:?}");
    }
    let opaque = assembly_platform::imageio::decode_with_alpha(&file).unwrap();
    assert!(!opaque.3, "an opaque file stays opaque");
    let (_, _, got, _) = assembly_platform::jxl::decode(&enc(&gray, ColorSpace::Luma)).unwrap();
    assert!(got.chunks_exact(4).zip(&gray).all(|(g, &v)| g == [v, v, v, 255]), "grey");

    // as a still through the opener other systems register; other files and damaged ones
    let src = open("pic.jxl", enc(&rgba, ColorSpace::RGBA), assembly_platform::jxl::reader_opener).expect("taken").unwrap();
    assert!(src.info().video.as_ref().unwrap().has_alpha);
    assert!(open("pic.png", b"\x89PNG\r\n\x1a\n".to_vec(), assembly_platform::jxl::reader_opener).is_none());
    for cut in [2, 12, file.len() / 2, file.len() - 1] {
        let _ = assembly_platform::jxl::decode(&file[..cut]);
    }
    let mut flipped = file.clone();
    for i in (8..flipped.len()).step_by(13) {
        flipped[i] ^= 0x5a;
    }
    let _ = assembly_platform::jxl::decode(&flipped);
}

/// Every HEIF / JPEG XL file in `APPA_PHOTO_SAMPLES`, pure Rust vs ImageIO (opaque pixels).
#[test]
fn sample_folder_matches_imageio() {
    let Some(dir) = std::env::var_os("APPA_PHOTO_SAMPLES") else {
        eprintln!("SKIPPED: set APPA_PHOTO_SAMPLES to a folder of .heic / .heif / .jxl files");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "heic" | "heif" | "jxl")))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no samples");
    let mut worst = f64::INFINITY;
    for f in &files {
        let d = compare(&f.file_name().unwrap().to_string_lossy(), &std::fs::read(f).unwrap());
        worst = worst.min(d.psnr);
    }
    eprintln!("PHOTO {} files, worst {worst:.1} dB", files.len());
    // sharp synthetic test cards differ most at colour edges, where ImageIO's chroma is the less
    // accurate one (see the source comparison above); phone photos stay above 40 dB
    assert!(worst > 25.0, "worst file {worst:.1} dB");
}
