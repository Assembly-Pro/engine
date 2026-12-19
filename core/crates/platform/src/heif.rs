//! HEIF / HEIC photos (iPhone's default format) decoded in pure Rust, as still media sources: the
//! HEIF image container (ISO/IEC 23008-12) is read here and the HEVC picture(s) go through the
//! engine's own software decoder (`assembly-hevc`, via `assembly_codecs::video::HevcDecoder`). No OS
//! codec and no C code. This is the path on Windows, Linux and every other non-Apple system; macOS
//! keeps ImageIO (`imageio.rs`) unless `ASSEMBLY_PURE_RUST_PHOTOS=1` (test switch, `lib.rs`).
//!
//! What is read (item boxes and transforms: `assembly_codecs::heif`, shared with AVIF): the primary
//! item (`pitm`), as one `hvc1` picture or a `grid` of `hvc1` tiles (how phones store photos); its
//! crop (`clap`), rotation (`irot`) and mirroring (`imir`), applied in file order;
//! its colour (`colr`): an ICC profile's matrix colorants or `nclx` code points, converted to sRGB
//! as the rest of the app expects. The result is opaque 8-bit sRGB RGBA, as a phone shows it.
//
// ponytail: not read yet, all rare in camera photos: alpha planes (`auxl`; the photo comes out
// opaque), HDR gain maps (the SDR base picture is shown), overlay (`iovl`) and identity (`iden`) derived items, AVIF / JPEG-in-HEIF items. ICC profiles are taken as
// matrix profiles with an sRGB-like tone curve (true of Display P3).

use std::sync::Arc;

use assembly_codecs::VideoDecoder;
use assembly_codecs::heif::{Item, Meta, Prop, be32};
use assembly_color::spaces::{Gamut, Mat3, gamut_matrix, inverse, mul};
use assembly_media::reader::{ByteReader, SharedReader, read_range};
use assembly_media::{MediaError, SharedSource};

/// Largest HEIF file read (bytes) and picture made (pixels).
const MAX_FILE: u64 = 512 << 20;
const MAX_PIXELS: u64 = 200_000_000;

/// Whether `head` starts an HEIF image file (`ftyp` with an HEIF image brand).
pub fn is_heif(head: &[u8]) -> bool {
    head.get(4..8) == Some(b"ftyp")
        && head.get(8..12).is_some_and(|b| matches!(b, b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"))
}

/// Reader opener ([`assembly_codecs::register_reader_opener`]): HEIF files as stills. AVIF files
/// (also HEIF, often branded `mif1`) are left to the built-in AVIF opener.
pub fn reader_opener(name: &str, head: &[u8], reader: &SharedReader) -> Option<Result<SharedSource, MediaError>> {
    if !is_heif(head) || assembly_codecs::avif::sniff(head) {
        return None;
    }
    Some(open(name, &**reader))
}

fn open(name: &str, reader: &dyn ByteReader) -> Result<SharedSource, MediaError> {
    if reader.len() > MAX_FILE {
        return Err(MediaError::Unsupported(format!("{name}: HEIF file too large")));
    }
    let bytes = read_range(reader, 0, reader.len() as usize).map_err(|e| MediaError::Io(format!("{name}: {e}")))?;
    let (w, h, rgba) = decode(&bytes).map_err(|e| MediaError::Decode(format!("{name}: {e}")))?;
    Ok(Arc::new(assembly_media::still::StillSource::from_rgba(name, w, h, rgba, false, bytes.len() as u64)))
}

/// The primary image of an HEIF file as straight sRGB RGBA8 (opaque), crop / rotation / mirroring
/// applied.
pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let meta = Meta::parse(bytes)?;
    let item = meta.item(meta.primary)?;
    let (w, h, mut rgba) = match &item.kind {
        b"hvc1" => {
            let f = decode_tile(&meta, bytes, item)?;
            (f.width, f.height, f.to_rgba8())
        }
        b"grid" => decode_grid(&meta, bytes, item)?,
        other => return Err(format!("primary image is {} (only HEVC pictures and grids are read)", String::from_utf8_lossy(other))),
    };
    if rgba.len() != w as usize * h as usize * 4 {
        return Err("decoded picture size mismatch".into());
    }
    if let Some(m) = to_srgb(&meta, item) {
        convert_gamut(&mut rgba, &m);
    }
    let f = meta.transformed(item, assembly_frame::VideoFrame::rgba8(w, h, rgba));
    let (w, h) = (f.width, f.height);
    let rgba = match f.data {
        assembly_frame::PixelData::Rgba8(d) => Arc::try_unwrap(d).unwrap_or_else(|d| (*d).clone()),
        _ => f.to_rgba8(),
    };
    Ok((w, h, rgba))
}

/// One `hvc1` item decoded, with the colour of its `nclx` property (if any) over the bitstream's.
fn decode_tile(meta: &Meta, d: &[u8], item: &Item) -> Result<assembly_frame::VideoFrame, String> {
    let hvcc = meta.props(item).find_map(|p| if let Prop::Hvcc(h) = p { Some(h.clone()) } else { None }).ok_or("HEVC picture without 'hvcC'")?;
    if let Some((w, h)) = meta.props(item).find_map(|p| if let Prop::Size(w, h) = p { Some((*w, *h)) } else { None })
        && u64::from(w) * u64::from(h) > MAX_PIXELS
    {
        return Err(format!("picture size {w}x{h}"));
    }
    let sample = meta.data(d, item)?;
    let mut dec = assembly_codecs::video::HevcDecoder::new(hvcc).map_err(|e| e.to_string())?;
    let mut frames = dec.decode(&sample, 0).map_err(|e| e.to_string())?;
    frames.extend(dec.flush());
    let mut f = frames.into_iter().next().ok_or("no picture decoded")?.frame;
    if let Some(Prop::Nclx(_, t, m, full)) = meta.props(item).find(|p| matches!(p, Prop::Nclx(..))) {
        if let Some(m) = u8::try_from(*m).ok().and_then(assembly_color::Matrix::from_code) {
            f.color.matrix = m;
        }
        if let Some(t) = u8::try_from(*t).ok().and_then(assembly_color::Transfer::from_code) {
            f.color.transfer = t;
        }
        f.color.range = if *full { assembly_color::Range::Full } else { assembly_color::Range::Limited };
    }
    Ok(f)
}

/// A `grid` item: its tiles decoded and laid out row by row, cropped to the output size.
fn decode_grid(meta: &Meta, d: &[u8], item: &Item) -> Result<(u32, u32, Vec<u8>), String> {
    let (rows, cols, ow, oh) = meta.grid_layout(d, item)?;
    if ow == 0 || oh == 0 || u64::from(ow) * u64::from(oh) > MAX_PIXELS {
        return Err(format!("picture size {ow}x{oh}"));
    }
    let (ow_, oh_) = (ow as usize, oh as usize);
    let mut out = vec![0u8; ow_ * oh_ * 4];
    let mut tile_size = None;
    for (i, &id) in item.tiles.iter().enumerate() {
        let tile = meta.item(id)?;
        if &tile.kind != b"hvc1" {
            return Err("grid tile is not an HEVC picture".into());
        }
        let f = decode_tile(meta, d, tile)?;
        let (tw, th) = (f.width as usize, f.height as usize);
        if *tile_size.get_or_insert((tw, th)) != (tw, th) {
            return Err("grid tiles of different sizes".into());
        }
        let px = f.to_rgba8();
        let (x0, y0) = ((i % cols) * tw, (i / cols) * th);
        for y in 0..th {
            let oy = y0 + y;
            if oy >= oh_ || x0 >= ow_ {
                break;
            }
            let n = tw.min(ow_ - x0) * 4;
            let at = (oy * ow_ + x0) * 4;
            let (Some(dst), Some(src)) = (out.get_mut(at..at + n), px.get(y * tw * 4..y * tw * 4 + n)) else {
                return Err("grid tile size mismatch".into());
            };
            dst.copy_from_slice(src);
        }
    }
    match tile_size {
        Some((tw, th)) if tw * cols >= ow_ && th * rows >= oh_ => Ok((ow, oh, out)),
        _ => Err("grid tiles do not cover the picture".into()),
    }
}

/// Linear RGB of the item's colour space -> linear sRGB, when that is not already sRGB / Rec.709.
/// ICC profile first (matrix colorants), then `nclx` primaries; tiles of a grid share one colour.
fn to_srgb(meta: &Meta, item: &Item) -> Option<[[f32; 3]; 3]> {
    let colr = |it: &Item| meta.props(it).find(|p| matches!(p, Prop::Icc(_) | Prop::Nclx(..))).cloned();
    let c = colr(item).or_else(|| item.tiles.first().and_then(|&t| meta.item(t).ok()).and_then(colr))?;
    let m = match c {
        Prop::Icc(icc) => icc_to_srgb(&icc)?,
        Prop::Nclx(p, ..) => {
            let g = match p {
                9 => Gamut::Bt2020,
                12 => Gamut::P3D65,
                _ => return None,
            };
            gamut_matrix(g, Gamut::Bt709)
        }
        _ => return None,
    };
    let near_identity = (0..3).all(|i| (0..3).all(|j| (m[i][j] - if i == j { 1.0 } else { 0.0 }).abs() < 2e-3));
    (!near_identity).then(|| assembly_color::spaces::to_f32(&m))
}

/// An ICC matrix profile's colorants (D50 PCS) -> linear sRGB, or `None` without them.
fn icc_to_srgb(icc: &[u8]) -> Option<Mat3> {
    let count = be32(icc, 128).ok()? as usize;
    let tag = |sig: &[u8; 4]| -> Option<[f64; 3]> {
        (0..count.min(256)).find_map(|i| {
            let at = 132 + i * 12;
            if icc.get(at..at + 4)? != sig {
                return None;
            }
            let off = be32(icc, at + 4).ok()? as usize;
            if icc.get(off..off + 4)? != b"XYZ " {
                return None;
            }
            let f = |k: usize| be32(icc, off + 8 + k * 4).ok().map(|v| v as i32 as f64 / 65536.0);
            Some([f(0)?, f(1)?, f(2)?])
        })
    };
    let (r, g, b) = (tag(b"rXYZ")?, tag(b"gXYZ")?, tag(b"bXYZ")?);
    let src: Mat3 = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
    // sRGB's own colorants, Bradford-adapted to D50 as ICC profiles store them
    const SRGB_D50: Mat3 = [[0.436_074_7, 0.385_064_9, 0.143_080_4], [0.222_504_5, 0.716_878_6, 0.060_616_9], [0.013_932_2, 0.097_104_5, 0.714_173_3]];
    Some(mul(&inverse(&SRGB_D50), &src))
}

/// sRGB-encoded RGB8 in another gamut -> sRGB (clipped), in place.
fn convert_gamut(rgba: &mut [u8], m: &[[f32; 3]; 3]) {
    let to_lin = assembly_color::srgb_u8_to_linear_table();
    for p in rgba.chunks_exact_mut(4) {
        let c = assembly_color::spaces::apply3(m, [to_lin[p[0] as usize], to_lin[p[1] as usize], to_lin[p[2] as usize]]);
        for k in 0..3 {
            p[k] = assembly_color::linear_to_srgb_u8(c[k].clamp(0.0, 1.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_p3_profile_becomes_srgb() {
        // a matrix ICC profile with Display P3's D50 colorants
        let mut icc = vec![0u8; 132];
        let tags: [(&[u8; 4], [f64; 3]); 3] =
            [(b"rXYZ", [0.515_1, 0.241_2, -0.001_1]), (b"gXYZ", [0.292_0, 0.692_2, 0.041_9]), (b"bXYZ", [0.157_1, 0.066_6, 0.784_1])];
        icc[128..132].copy_from_slice(&3u32.to_be_bytes());
        let data_at = 132 + 3 * 12;
        for (i, (sig, _)) in tags.iter().enumerate() {
            icc.extend_from_slice(*sig);
            icc.extend_from_slice(&((data_at + i * 20) as u32).to_be_bytes());
            icc.extend_from_slice(&20u32.to_be_bytes());
        }
        for (_, v) in tags {
            icc.extend_from_slice(b"XYZ \0\0\0\0");
            for c in v {
                icc.extend_from_slice(&((c * 65536.0).round() as i32).to_be_bytes());
            }
        }
        let m = icc_to_srgb(&icc).unwrap();
        let want = gamut_matrix(Gamut::P3D65, Gamut::Bt709);
        for i in 0..3 {
            for j in 0..3 {
                assert!((m[i][j] - want[i][j]).abs() < 0.01, "{m:?} vs {want:?}");
            }
        }
        // pure P3 red is outside sRGB: clips to sRGB red; white stays white
        let mut px = vec![255, 0, 0, 255, 255, 255, 255, 255];
        convert_gamut(&mut px, &assembly_color::spaces::to_f32(&m));
        assert_eq!(&px[..3], &[255, 0, 0]);
        assert!(px[4..7].iter().all(|&v| v >= 253), "{px:?}");
    }

    #[test]
    fn damaged_files_are_errors() {
        assert!(decode(b"").is_err());
        assert!(decode(b"\0\0\0\x10ftypheic\0\0\0\0").is_err());
        // a box claiming more bytes than the file has
        assert!(decode(b"\0\0\0\x10ftypheic\0\0\0\0\xff\0\0\0meta").is_err());
    }
}
