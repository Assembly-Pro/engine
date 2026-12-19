//! AVIF stills beyond one plain picture: transparency (an alpha auxiliary image, full and limited
//! range, 8-bit alpha on a 10-bit picture), crop / rotation / mirror (`clap`, `irot`, `imir`) and
//! grids of tiles (8- and 10-bit, edge tiles cropped). Files are written here around AV1 pictures
//! made by ffmpeg's libsvtav1 (fixture generator only) and compared with ffmpeg's own picture,
//! transformed by ffmpeg's filters. On macOS, AVIF files written by the system encoder (`sips`:
//! alpha, grid) are checked too. Skips without ffmpeg.

mod common;

use std::path::Path;
use std::sync::Arc;

use assembly_codecs::heif::{Meta, Prop};
use assembly_frame::PixelData;
use assembly_media::{FrameRequest, MediaKind};
use assembly_time::Tick;

const W: u32 = 320;
const H: u32 = 200;
const CARD: &str = "testsrc2=s=320x200:d=1";

/// An AV1 picture of lavfi `filter` (av1C body, coded data): encoded by ffmpeg into an AVIF and
/// read back with the item reader.
fn av1(ff: &Path, name: &str, filter: &str, pix_fmt: &str, range: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let args = ["-f", "lavfi", "-i", filter, "-frames:v", "1", "-c:v", "libsvtav1", "-crf", "8", "-pix_fmt", pix_fmt, "-color_range", range];
    let b = std::fs::read(common::fixture(ff, name, &args)?).ok()?;
    let m = Meta::parse(&b).ok()?;
    let it = m.item(m.primary).ok()?;
    let c = m.props(it).find_map(|p| if let Prop::Av1c(c) = p { Some(c.clone()) } else { None })?;
    Some((c, m.data(&b, it).ok()?))
}

/// ffmpeg's RGBA8 of lavfi `filter` (the reference picture).
fn reference(ff: &Path, filter: &str) -> Vec<u8> {
    common::ffmpeg_out(ff, &["-f", "lavfi", "-i", filter, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
}

fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(payload);
    b
}

fn full(kind: &[u8; 4], version: u8, payload: &[u8]) -> Vec<u8> {
    bx(kind, &[&[version, 0, 0, 0][..], payload].concat())
}

fn ispe(w: u32, h: u32) -> Vec<u8> {
    full(b"ispe", 0, &[w.to_be_bytes(), h.to_be_bytes()].concat())
}

fn clap(w: u32, h: u32, off_x: i32, off_y: i32) -> Vec<u8> {
    bx(b"clap", &[w, 1, h, 1, off_x as u32, 1, off_y as u32, 1].iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>())
}

const ALPHA_URN: &[u8] = b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0";

/// An AVIF file: items (id, type, data), properties (boxes), associations (item, property indexes
/// from 1), references (type, from, to) and the primary item.
fn avif(items: &[(u16, &[u8; 4], Vec<u8>)], props: &[Vec<u8>], assoc: &[(u16, Vec<u8>)], refs: &[(&[u8; 4], u16, Vec<u16>)], primary: u16) -> Vec<u8> {
    let ftyp = bx(b"ftyp", b"avif\0\0\0\0mif1avifmiaf");
    let build = |data_at: u32| {
        let mut m = full(b"hdlr", 0, b"\0\0\0\0pict\0\0\0\0\0\0\0\0\0\0\0\0\0");
        m.extend(full(b"pitm", 0, &primary.to_be_bytes()));
        let mut iinf = (items.len() as u16).to_be_bytes().to_vec();
        for (id, kind, _) in items {
            iinf.extend(full(b"infe", 2, &[&id.to_be_bytes()[..], &[0, 0], &kind[..], &[0]].concat()));
        }
        m.extend(full(b"iinf", 0, &iinf));
        // version 0: offset 4, length 4, no base offset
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
        m.extend(full(b"iloc", 0, &iloc));
        let r: Vec<u8> = refs
            .iter()
            .flat_map(|(k, from, to)| {
                bx(k, &[&from.to_be_bytes()[..], &(to.len() as u16).to_be_bytes(), &to.iter().flat_map(|t| t.to_be_bytes()).collect::<Vec<u8>>()].concat())
            })
            .collect();
        if !r.is_empty() {
            m.extend(full(b"iref", 0, &r));
        }
        let mut ipma = (assoc.len() as u32).to_be_bytes().to_vec();
        for (id, list) in assoc {
            ipma.extend_from_slice(&id.to_be_bytes());
            ipma.push(list.len() as u8);
            ipma.extend(list.iter().map(|i| i | 0x80));
        }
        let mut iprp = bx(b"ipco", &props.concat());
        iprp.extend(full(b"ipma", 0, &ipma));
        m.extend(bx(b"iprp", &iprp));
        full(b"meta", 0, &m)
    };
    let data_at = (ftyp.len() + build(0).len() + 8) as u32;
    let mut out = ftyp;
    out.extend(build(data_at));
    out.extend(bx(b"mdat", &items.iter().flat_map(|i| i.2.clone()).collect::<Vec<_>>()));
    out
}

/// PSNR over the colour channels of two RGBA8 pictures.
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let (mut se, mut n) = (0f64, 0usize);
    for (x, y) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        for k in 0..3 {
            se += (f64::from(x[k]) - f64::from(y[k])).powi(2);
            n += 1;
        }
    }
    10.0 * (65025.0 / (se / n as f64).max(1e-9)).log10()
}

/// The RGBA8 pixels whose index passes `keep`.
fn pick(px: &[u8], keep: impl Fn(usize) -> bool) -> Vec<u8> {
    px.chunks_exact(4).enumerate().filter(|(i, _)| keep(*i)).flat_map(|(_, p)| p.to_vec()).collect()
}

/// Opens through the byte opener and the reader opener (as import does); both the same.
fn open(bytes: Vec<u8>) -> assembly_media::SharedSource {
    let b: Arc<[u8]> = bytes.into();
    let reader: assembly_media::SharedReader = Arc::new(assembly_media::reader::MemReader(b.clone()));
    let via_reader = assembly_media::reader::open_reader("t.avif", reader, &assembly_codecs::reader_openers(), &assembly_codecs::openers()).unwrap();
    let s = assembly_codecs::open_bytes("t.avif", b).unwrap();
    assert_eq!(s.info().video.as_ref().unwrap().pixel_format, via_reader.info().video.as_ref().unwrap().pixel_format);
    assert_eq!(s.info().kind, MediaKind::Still);
    s
}

fn frame(s: &assembly_media::SharedSource) -> Arc<assembly_frame::VideoFrame> {
    s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap()
}

#[test]
fn avif_crop_rotation_and_mirror_match_ffmpeg() {
    let Some(ff) = assembly_testkit::oracle::ffmpeg_or_skip("AVIF transforms") else { return };
    let Some((cfg, pic)) = av1(&ff, "avif_card.avif", CARD, "yuv420p", "tv") else { return };
    // clap: a 200x120 aperture centred 20 px right and 10 px up -> left 80, top 30
    let crop = "crop=200:120:80:30";
    let cases: [(&str, Vec<Vec<u8>>, String); 8] = [
        ("plain", vec![], String::new()),
        ("irot 1 (quarter turn anti-clockwise)", vec![bx(b"irot", &[1])], ",transpose=2".into()),
        ("irot 2", vec![bx(b"irot", &[2])], ",hflip,vflip".into()),
        ("irot 3", vec![bx(b"irot", &[3])], ",transpose=1".into()),
        ("imir 0 (top-bottom)", vec![bx(b"imir", &[0])], ",vflip".into()),
        ("imir 1 (left-right)", vec![bx(b"imir", &[1])], ",hflip".into()),
        ("clap", vec![clap(200, 120, 20, -10)], format!(",{crop}")),
        ("clap + irot 1 + imir 1", vec![clap(200, 120, 20, -10), bx(b"irot", &[1]), bx(b"imir", &[1])], format!(",{crop},transpose=2,hflip")),
    ];
    let mut base = 0.0;
    for (label, extra, filter) in cases {
        let mut props = vec![bx(b"av1C", &cfg), ispe(W, H)];
        props.extend(extra);
        let assoc = vec![(1, (1..=props.len() as u8).collect())];
        let s = open(avif(&[(1, b"av01", pic.clone())], &props, &assoc, &[], 1));
        let f = frame(&s);
        let want = reference(&ff, &format!("{CARD}{filter}"));
        let v = s.info().video.as_ref().unwrap();
        assert_eq!((f.width, f.height), (v.width, v.height), "{label}");
        assert_eq!(f.to_rgba8().len(), want.len(), "{label}: size {}x{}", f.width, f.height);
        let db = psnr(&f.to_rgba8(), &want);
        eprintln!("{label}: {}x{} {db:.1} dB", f.width, f.height);
        if label == "plain" {
            base = db;
        }
        // (the turns resample 4:2:0 chroma differently from ffmpeg's RGB turn: a few dB)
        assert!(db > 35.0 && db > base - 6.0, "{label}: {db:.1} dB (plain {base:.1})");
    }
}

#[test]
fn avif_alpha_grids_and_ten_bit() {
    let Some(ff) = assembly_testkit::oracle::ffmpeg_or_skip("AVIF alpha and grids") else { return };
    // alpha: a left-to-right ramp (made as limited-range video), written full range (ffmpeg
    // expands it to 0..255) and limited range (16..235 as made)
    let ramp = "nullsrc=s=320x200:d=1,format=yuv420p,geq=lum='16+219*X/(W-1)':cb=128:cr=128";
    let ramp_tv = ramp;
    let Some(alpha_pc) = av1(&ff, "avif_alpha_pc.avif", ramp, "yuv420p", "pc") else { return };
    let Some(alpha_tv) = av1(&ff, "avif_alpha_tv.avif", ramp_tv, "yuv420p", "tv") else { return };
    let Some((cfg8, pic8)) = av1(&ff, "avif_card.avif", CARD, "yuv420p", "tv") else { return };
    let Some((cfg10, pic10)) = av1(&ff, "avif_card10.avif", CARD, "yuv420p10le", "tv") else { return };
    let want = reference(&ff, CARD);
    let alpha_at = |x: u32| x as f64 * 255.0 / (W - 1) as f64;
    let check_alpha = |label: &str, px: &[u8], w: u32, at: &dyn Fn(u32, u32) -> f64| {
        let worst = (0..px.len() / 4).map(|i| (px[i * 4 + 3] as f64 - at(i as u32 % w, i as u32 / w)).abs()).fold(0.0, f64::max);
        assert!(worst <= 6.0, "{label}: alpha off by {worst}");
    };

    // one picture + alpha (full and limited range), 8- and 10-bit pictures
    for (label, (cfg, pic), alpha, bits) in [
        ("8-bit, full-range alpha", (&cfg8, &pic8), &alpha_pc, 8),
        ("8-bit, limited-range alpha", (&cfg8, &pic8), &alpha_tv, 8),
        ("10-bit, 8-bit alpha", (&cfg10, &pic10), &alpha_pc, 10),
    ] {
        let props = vec![bx(b"av1C", cfg), ispe(W, H), bx(b"av1C", &alpha.0), full(b"auxC", 0, ALPHA_URN)];
        let file =
            avif(&[(1, b"av01", pic.clone()), (2, b"av01", alpha.1.clone())], &props, &[(1, vec![1, 2]), (2, vec![3, 2, 4])], &[(b"auxl", 2, vec![1])], 1);
        let s = open(file);
        let v = s.info().video.as_ref().unwrap();
        let fmt = if bits == 8 { "RGBA 8-bit" } else { "RGBA 10-bit" };
        assert_eq!((v.has_alpha, v.pixel_format.as_str()), (true, fmt), "{label}");
        let f = frame(&s);
        match &f.data {
            PixelData::Yuv8 { alpha: Some(_), .. } if bits == 8 => {}
            PixelData::Yuv16 { alpha: Some(_), bits: 10, .. } if bits == 10 => {}
            other => panic!(
                "{label}: {}",
                match other {
                    PixelData::Yuv16 { .. } => "Yuv16",
                    _ => "not planar with alpha",
                }
            ),
        }
        let px = f.to_rgba8();
        check_alpha(label, &px, W, &|x, _| alpha_at(x));
        // colour where the picture is mostly opaque (straight alpha keeps it)
        let db = psnr(&pick(&px, |i| i as u32 % W > W / 2), &pick(&want, |i| i as u32 % W > W / 2));
        assert!(db > 30.0, "{label}: colour {db:.1} dB");
    }

    // a 3x2 grid of 128x128 tiles cropped to 320x200 (8- and 10-bit), with an alpha grid of
    // the same layout and a quarter turn: tiles, alpha and turn line up
    for (bits, pix_fmt) in [(8, "yuv420p"), (10, "yuv420p10le")] {
        let mut items = Vec::new();
        let mut tiles = Vec::new();
        let mut alpha_tiles = Vec::new();
        let mut cfg = None;
        let mut acfg = None;
        for (i, (x, y)) in [(0, 0), (128, 0), (256, 0), (0, 128), (128, 128), (256, 128)].into_iter().enumerate() {
            let crop = format!("crop={}:{}:{x}:{y},pad=128:128", 128.min(W - x), 128.min(H - y));
            let Some((c, p)) = av1(&ff, &format!("avif_tile{bits}_{i}.avif"), &format!("{CARD},{crop}"), pix_fmt, "tv") else { return };
            let Some((ac, ap)) = av1(&ff, &format!("avif_atile_{i}.avif"), &format!("{ramp},{crop}"), "yuv420p", "pc") else { return };
            let (id, aid) = (10 + i as u16, 20 + i as u16);
            items.push((id, b"av01", p));
            items.push((aid, b"av01", ap));
            tiles.push(id);
            alpha_tiles.push(aid);
            cfg.get_or_insert(c);
            acfg.get_or_insert(ac);
        }
        // grid payload: version 0, flags 0 (16-bit size), rows - 1, columns - 1, width, height
        let grid = [&[0u8, 0, 1, 2][..], &(W as u16).to_be_bytes(), &(H as u16).to_be_bytes()].concat();
        items.push((1, b"grid", grid.clone()));
        items.push((2, b"grid", grid));
        let props = vec![bx(b"av1C", &cfg.unwrap()), ispe(128, 128), ispe(W, H), bx(b"irot", &[1]), bx(b"av1C", &acfg.unwrap()), full(b"auxC", 0, ALPHA_URN)];
        let mut assoc: Vec<(u16, Vec<u8>)> = tiles.iter().map(|&t| (t, vec![1, 2])).collect();
        assoc.extend(alpha_tiles.iter().map(|&t| (t, vec![5, 2])));
        assoc.push((1, vec![3, 4]));
        assoc.push((2, vec![3, 6, 4]));
        let refs = vec![(b"dimg", 1, tiles.clone()), (b"dimg", 2, alpha_tiles.clone()), (b"auxl", 2, vec![1])];
        let file = avif(&items, &props, &assoc, &refs, 1);
        let s = open(file.clone());
        let f = frame(&s);
        assert_eq!((f.width, f.height), (H, W), "{bits}-bit grid turned");
        assert!(matches!(&f.data, PixelData::Yuv16 { bits: 10, .. }) == (bits == 10), "{bits}-bit grid keeps its depth");
        let px = f.to_rgba8();
        let want = reference(&ff, &format!("{CARD},transpose=2"));
        let db = psnr(&pick(&px, |i| (i as u32 / H) < W / 2), &pick(&want, |i| (i as u32 / H) < W / 2));
        eprintln!("{bits}-bit grid + alpha + turn: {db:.1} dB");
        assert!(db > 30.0, "{bits}-bit grid: {db:.1} dB");
        // turned anti-clockwise: the ramp's right end (opaque) is now the top row
        check_alpha(&format!("{bits}-bit grid alpha"), &px, H, &|_, y| alpha_at(W - 1 - y));
        // damaged grids never panic
        for cut in (0..file.len()).step_by(97) {
            let _ = assembly_codecs::open_bytes("t.avif", file[..cut].into()).map(|s| s.video_frame(FrameRequest::full(Tick::ZERO)));
        }
    }
}

/// AVIF files written by the system encoder (macOS `sips`): transparency (Apple writes the HEVC
/// alpha URN) and a 48-tile grid, against the PNG they were made from.
#[test]
fn avif_from_the_system_encoder() {
    let Some(ff) = assembly_testkit::oracle::ffmpeg_or_skip("AVIF system encoder") else { return };
    if !Path::new("/usr/bin/sips").exists() {
        eprintln!("SKIPPED: no sips (macOS only)");
        return;
    }
    let dir = common::dir();
    for (name, filter, has_alpha) in [
        ("sips_alpha", "testsrc2=s=640x360:d=1,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='X*255/(W-1)'", true),
        ("sips_grid", "testsrc2=s=1600x1200:d=1", false),
    ] {
        let Some(png) = common::fixture(&ff, &format!("{name}.png"), &["-f", "lavfi", "-i", filter, "-frames:v", "1"]) else { return };
        let out = dir.join(format!("{name}.avif"));
        if !out.exists() {
            let ok =
                std::process::Command::new("sips").args(["-s", "format", "avif"]).arg(&png).arg("--out").arg(&out).stdout(std::process::Stdio::null()).status();
            if !ok.is_ok_and(|s| s.success()) {
                eprintln!("SKIPPED: sips cannot write AVIF here");
                return;
            }
        }
        // the system decoder's own picture of the file (sips back to PNG) is the colour reference
        let back = dir.join(format!("{name}.back.png"));
        if !back.exists() {
            let ok =
                std::process::Command::new("sips").args(["-s", "format", "png"]).arg(&out).arg("--out").arg(&back).stdout(std::process::Stdio::null()).status();
            assert!(ok.is_ok_and(|s| s.success()), "{name}: sips decode");
        }
        let bytes = std::fs::read(&out).unwrap();
        let s = open(bytes);
        assert_eq!(s.info().video.as_ref().unwrap().has_alpha, has_alpha, "{name}");
        let got = frame(&s).to_rgba8();
        let raw = |p: &Path| common::ffmpeg_out(&ff, &["-i", p.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        let (src, want) = (raw(&png), raw(&back));
        assert_eq!(got.len(), want.len(), "{name}: size");
        // colour where the picture is at least half opaque: ours against the system decoder's,
        // and both against the source (the system decoder interpolates chroma, we do not: test
        // card edges differ; neither is further from the source); alpha against the source PNG
        let opaque = |p: &[u8]| pick(p, |i| src[i * 4 + 3] >= 128);
        let (db, ours, theirs) = (psnr(&opaque(&got), &opaque(&want)), psnr(&opaque(&got), &opaque(&src)), psnr(&opaque(&want), &opaque(&src)));
        let alpha_err = (0..got.len() / 4).map(|i| got[i * 4 + 3].abs_diff(src[i * 4 + 3])).max().unwrap();
        eprintln!("{name}: {db:.1} dB vs the system decoder; vs source {ours:.1} dB (system decoder {theirs:.1}); alpha off by at most {alpha_err}");
        assert!(db > 25.0 && ours > theirs - 1.0 && alpha_err <= 8, "{name}");
    }
}
