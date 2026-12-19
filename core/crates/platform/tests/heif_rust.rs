//! The pure-Rust HEIF / HEIC reader (the path on Windows and every non-Apple system), tested on
//! every system: HEIF files written here around HEVC pictures made by ffmpeg (fixture generator
//! only) open as stills with the right picture, as one image (8- and 10-bit), as a grid of tiles
//! (how phones store photos, edge tiles cropped), rotated and mirrored. Skips without ffmpeg /
//! libx265.

mod common;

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

/// One HEVC picture of the test card (`crop` = ffmpeg crop filter), as (hvcC, sample).
fn hevc_picture(ff: &std::path::Path, name: &str, w: u32, h: u32, crop: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    hevc_picture_fmt(ff, name, w, h, crop, "yuv420p")
}

/// [`hevc_picture`] in pixel format `pix_fmt` (`yuv420p10le`: Main 10).
fn hevc_picture_fmt(ff: &std::path::Path, name: &str, w: u32, h: u32, crop: &str, pix_fmt: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let filter = format!("testsrc2=s={w}x{h}:d=1,{crop}");
    let args = ["-f", "lavfi", "-i", &filter, "-frames:v", "1", "-c:v", "libx265", "-tag:v", "hvc1", "-x265-params", "log-level=error", "-pix_fmt", pix_fmt];
    let path = common::fixture(ff, name, &args)?;
    let s = common::read_stream(&path);
    let assembly_isobmff::CodecConfig::Hevc(c) = &s.entry.codec else { panic!("HEVC") };
    Some((c.to_bytes(), s.samples.into_iter().next()?.0))
}

/// The test card itself as RGBA8 (the reference picture).
fn reference(ff: &std::path::Path, name: &str, w: u32, h: u32) -> Option<Vec<u8>> {
    let filter = format!("testsrc2=s={w}x{h}:d=1");
    let path = common::fixture(ff, name, &["-f", "lavfi", "-i", &filter, "-frames:v", "1"])?;
    let s = assembly_media::still::StillSource::decode("ref.png", &std::fs::read(path).ok()?).ok()?;
    let f = s.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).ok()?;
    Some(f.to_rgba8())
}

fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(payload);
    b
}

fn full(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![version];
    p.extend_from_slice(&flags.to_be_bytes()[1..]);
    p.extend_from_slice(payload);
    bx(kind, &p)
}

/// An HEIF file: items (id, type, data), properties (boxes), associations (item, property
/// indexes from 1), the primary item and its `dimg` tiles.
fn heif(items: &[(u16, &[u8; 4], Vec<u8>)], props: &[Vec<u8>], assoc: &[(u16, Vec<u8>)], primary: u16, tiles: &[u16]) -> Vec<u8> {
    let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1heic");
    let build = |data_at: u32| {
        let mut m = full(b"hdlr", 0, 0, b"\0\0\0\0pict\0\0\0\0\0\0\0\0\0\0\0\0\0");
        m.extend(full(b"pitm", 0, 0, &primary.to_be_bytes()));
        let mut iinf = (items.len() as u16).to_be_bytes().to_vec();
        for (id, kind, _) in items {
            let mut p = id.to_be_bytes().to_vec();
            p.extend_from_slice(&[0, 0]);
            p.extend_from_slice(*kind);
            p.push(0);
            iinf.extend(full(b"infe", 2, 0, &p));
        }
        m.extend(full(b"iinf", 0, 0, &iinf));
        // version 0: offset 4, length 4, base offset 0
        let mut iloc = vec![0x44, 0x00];
        iloc.extend_from_slice(&(items.len() as u16).to_be_bytes());
        let mut at = data_at;
        for (id, _, data) in items {
            iloc.extend_from_slice(&id.to_be_bytes());
            iloc.extend_from_slice(&[0, 0, 0, 1]);
            iloc.extend_from_slice(&at.to_be_bytes());
            iloc.extend_from_slice(&(data.len() as u32).to_be_bytes());
            at += data.len() as u32;
        }
        m.extend(full(b"iloc", 0, 0, &iloc));
        if !tiles.is_empty() {
            let mut r = primary.to_be_bytes().to_vec();
            r.extend_from_slice(&(tiles.len() as u16).to_be_bytes());
            for t in tiles {
                r.extend_from_slice(&t.to_be_bytes());
            }
            m.extend(full(b"iref", 0, 0, &bx(b"dimg", &r)));
        }
        let mut ipma = (assoc.len() as u32).to_be_bytes().to_vec();
        for (id, list) in assoc {
            ipma.extend_from_slice(&id.to_be_bytes());
            ipma.push(list.len() as u8);
            ipma.extend(list.iter().map(|i| i | 0x80));
        }
        let mut iprp = bx(b"ipco", &props.concat());
        iprp.extend(full(b"ipma", 0, 0, &ipma));
        m.extend(bx(b"iprp", &iprp));
        full(b"meta", 0, 0, &m)
    };
    let meta_len = build(0).len();
    let data_at = (ftyp.len() + meta_len + 8) as u32;
    let mut out = ftyp;
    out.extend(build(data_at));
    out.extend(bx(b"mdat", &items.iter().flat_map(|i| i.2.clone()).collect::<Vec<_>>()));
    out
}

fn ispe(w: u32, h: u32) -> Vec<u8> {
    let mut p = w.to_be_bytes().to_vec();
    p.extend_from_slice(&h.to_be_bytes());
    full(b"ispe", 0, 0, &p)
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mse = a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2)).sum::<f64>() / a.len() as f64;
    10.0 * (65025.0 / mse.max(1e-9)).log10()
}

/// Pixel (x, y) of a `w`-wide RGBA8 picture.
fn px(p: &[u8], w: u32, x: u32, y: u32) -> &[u8] {
    let i = ((y * w + x) * 4) as usize;
    &p[i..i + 4]
}

fn open(bytes: Vec<u8>) -> Option<Result<assembly_media::SharedSource, assembly_media::MediaError>> {
    let head = bytes[..bytes.len().min(HEAD_LEN)].to_vec();
    let r: SharedReader = Arc::new(Bytes(bytes));
    assembly_platform::heif::reader_opener("photo.heic", &head, &r)
}

#[test]
fn single_picture_opens_as_a_still() {
    let ff = assembly_testkit::require_ffmpeg!();
    let (Some((hvcc, sample)), Some(want)) = (hevc_picture(&ff, "heif_single.mp4", 320, 192, "null"), reference(&ff, "heif_ref_320.png", 320, 192)) else {
        eprintln!("SKIPPED: no libx265");
        return;
    };
    // nclx: Rec.709 primaries / transfer, BT.601 matrix (ffmpeg's RGB -> YUV default), limited range
    let nclx = bx(b"colr", b"nclx\0\x01\0\x01\0\x06\0");
    let file = heif(&[(1, b"hvc1", sample)], &[bx(b"hvcC", &hvcc), ispe(320, 192), nclx], &[(1, vec![1, 2, 3])], 1, &[]);
    assert!(assembly_platform::heif::is_heif(&file));
    let src = open(file.clone()).expect("taken").unwrap();
    let info = src.info();
    assert_eq!(info.kind, assembly_media::MediaKind::Still);
    let v = info.video.as_ref().unwrap();
    assert_eq!((v.width, v.height), (320, 192));
    let (_, _, got) = assembly_platform::heif::decode(&file).unwrap();
    let db = psnr(&got, &want);
    assert!(db > 30.0, "{db:.1} dB against the source picture");

    // not HEIF (or AVIF, left to the AVIF opener): not taken; damaged: an error, never a crash
    assert!(open(b"\0\0\0\x10ftypisom\0\0\0\0".to_vec()).is_none());
    assert!(open(b"\0\0\0\x18ftypmif1\0\0\0\0mif1avif".to_vec()).is_none());
    for cut in [16, 40, file.len() / 2, file.len() - 1] {
        let _ = assembly_platform::heif::decode(&file[..cut]);
    }
    let mut flipped = file.clone();
    for i in (24..flipped.len()).step_by(37) {
        flipped[i] ^= 0x5a;
    }
    let _ = assembly_platform::heif::decode(&flipped);
}

#[test]
fn grid_tiles_rotation_and_mirror() {
    let ff = assembly_testkit::require_ffmpeg!();
    // a 2 x 2 grid of 128 x 128 tiles for a 250 x 200 picture (right and bottom tiles cropped)
    let mut tiles = Vec::new();
    for (i, (x, y)) in [(0, 0), (128, 0), (0, 128), (128, 128)].into_iter().enumerate() {
        let crop = format!("pad=256:256:0:0,crop=128:128:{x}:{y}");
        let Some(t) = hevc_picture(&ff, &format!("heif_tile{i}.mp4"), 250, 200, &crop) else {
            eprintln!("SKIPPED: no libx265");
            return;
        };
        tiles.push(t);
    }
    let Some(want) = reference(&ff, "heif_ref_250.png", 250, 200) else { return };
    let grid = vec![0, 0, 1, 1, 0, 250, 0, 200];
    let mut items = vec![(10u16, b"grid", grid)];
    let mut props = vec![ispe(250, 200), bx(b"irot", &[0]), bx(b"imir", &[1])];
    let mut assoc = vec![(10u16, vec![1])];
    for (i, (hvcc, sample)) in tiles.into_iter().enumerate() {
        items.push((i as u16 + 1, b"hvc1", sample));
        props.push(bx(b"hvcC", &hvcc));
        assoc.push((i as u16 + 1, vec![props.len() as u8]));
    }
    let (w, h, got) = assembly_platform::heif::decode(&heif(&items, &props, &assoc, 10, &[1, 2, 3, 4])).unwrap();
    assert_eq!((w, h), (250, 200));
    let db = psnr(&got, &want);
    assert!(db > 30.0, "grid: {db:.1} dB against the source picture");

    // rotated a quarter turn anti-clockwise: the top-right corner comes to the top-left
    assoc[0].1 = vec![1, 2];
    props[1] = bx(b"irot", &[1]);
    let (w, h, rot) = assembly_platform::heif::decode(&heif(&items, &props, &assoc, 10, &[1, 2, 3, 4])).unwrap();
    assert_eq!((w, h), (200, 250));
    for (x, y) in [(0, 0), (10, 30), (199, 249)] {
        let d: u32 = px(&rot, 200, x, y).iter().zip(px(&got, 250, 249 - y, x)).map(|(a, b)| u32::from(a.abs_diff(*b))).sum();
        assert_eq!(d, 0, "rotated pixel {x},{y}");
    }
    // mirrored left-right (axis 1) after the turn: file order
    assoc[0].1 = vec![1, 2, 3];
    let (_, _, rm) = assembly_platform::heif::decode(&heif(&items, &props, &assoc, 10, &[1, 2, 3, 4])).unwrap();
    assert_eq!(px(&rm, 200, 0, 5), px(&rot, 200, 199, 5));

    // a grid missing a tile is an error
    assert!(assembly_platform::heif::decode(&heif(&items, &props, &assoc, 10, &[1, 2, 3])).is_err());
}

#[test]
fn ten_bit_picture_opens() {
    let ff = assembly_testkit::require_ffmpeg!();
    let (Some((hvcc, sample)), Some(want)) =
        (hevc_picture_fmt(&ff, "heif_single10.mp4", 320, 192, "null", "yuv420p10le"), reference(&ff, "heif_ref_320.png", 320, 192))
    else {
        eprintln!("SKIPPED: no libx265");
        return;
    };
    let nclx = bx(b"colr", b"nclx\0\x01\0\x01\0\x06\0");
    let file = heif(&[(1, b"hvc1", sample)], &[bx(b"hvcC", &hvcc), ispe(320, 192), nclx], &[(1, vec![1, 2, 3])], 1, &[]);
    let (w, h, got) = assembly_platform::heif::decode(&file).unwrap();
    assert_eq!((w, h), (320, 192));
    let db = psnr(&got, &want);
    assert!(db > 30.0, "10-bit: {db:.1} dB against the source picture");
}
