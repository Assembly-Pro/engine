//! AVIF stills (AV1 Image File Format): the primary image item of a HEIF container, decoded by our
//! AV1 decoder. Implemented from the AVIF specification v1.1 and ISO/IEC 23008-12 (HEIF) item
//! boxes, read by [`crate::heif`] (shared with the pure-Rust HEIC reader).
//!
//! The picture keeps the AV1 stream's bit depth and colour (10-bit / HDR AVIFs stay deep). Read:
//! one `av01` picture or a `grid` of `av01` tiles; an alpha auxiliary image (straight alpha, kept
//! at the picture's bit depth); the crop (`clap`), rotation (`irot`) and mirror (`imir`)
//! properties, in file order.
// ponytail: not read: premultiplied alpha (`prem`, shown as if straight), image sequences (`avis`
// tracks: the first picture item is shown, or the file is refused when it has none), overlay
// (`iovl`) derived items, alpha planes of another size than the picture (left opaque)

use std::sync::Arc;

use assembly_frame::{PixelData, VideoFrame};
use assembly_media::reader::{SharedReader, read_range};
use assembly_media::{MediaError, SharedSource};

use crate::heif::{Item, Meta, Prop};
use crate::video::VideoDecoder;

/// Largest AVIF file read (bytes) and picture made (pixels).
const MAX_FILE: u64 = 256 << 20;
const MAX_PIXELS: u64 = 200_000_000;

/// Whether `head` starts an AVIF image file (`ftyp` naming the `avif` brand).
pub fn sniff(head: &[u8]) -> bool {
    // the first box (the rest of the file may be past `head`)
    let Ok(size) = crate::heif::be32(head, 0) else { return false };
    // (size 0: the box runs to the end)
    let size = if size == 0 { u32::try_from(head.len()).unwrap_or(u32::MAX) } else { size };
    let Some(body) = head.get(8..(size as usize).min(head.len())).filter(|_| size >= 8 && head.get(4..8) == Some(b"ftyp")) else { return false };
    // major brand, minor version, compatible brands
    body.len() >= 8 && (body[..4] == *b"avif" || body[8..].chunks_exact(4).any(|b| b == b"avif"))
}

/// [`assembly_media::Opener`] for AVIF files.
pub fn opener(name: &str, bytes: Arc<[u8]>) -> Option<Result<SharedSource, MediaError>> {
    sniff(&bytes).then(|| open(name, &bytes))
}

/// [`assembly_media::ReaderOpener`] for AVIF files (tried before MP4, which would claim them).
pub fn reader_opener(name: &str, head: &[u8], reader: &SharedReader) -> Option<Result<SharedSource, MediaError>> {
    if !sniff(head) {
        return None;
    }
    if reader.len() > MAX_FILE {
        return Some(Err(MediaError::Unsupported(format!("{name}: AVIF file too large"))));
    }
    Some(read_range(&**reader, 0, reader.len() as usize).map_err(|e| MediaError::Io(format!("{name}: {e}"))).and_then(|b| open(name, &b)))
}

fn open(name: &str, bytes: &[u8]) -> Result<SharedSource, MediaError> {
    let frame = decode(bytes).map_err(|e| MediaError::Decode(format!("{name}: {e}")))?;
    let has_alpha = matches!(&frame.data, PixelData::Yuv8 { alpha: Some(_), .. } | PixelData::Yuv16 { alpha: Some(_), .. });
    let bits = if let PixelData::Yuv16 { bits, .. } = &frame.data { *bits } else { 8 };
    let s = assembly_media::still::StillSource::from_frame(name, frame, has_alpha, bytes.len() as u64);
    Ok(Arc::new(if bits > 8 { s.with_source_bits(bits) } else { s }))
}

/// The primary image of an AVIF file as decoded (planar Y'CbCr at the stream's bit depth), with
/// its alpha plane and crop / rotation / mirror applied.
pub fn decode(bytes: &[u8]) -> Result<VideoFrame, String> {
    let meta = Meta::parse(bytes)?;
    let item = meta.item(meta.primary)?;
    let mut frame = decode_item(&meta, bytes, item)?;
    if let Some(a) = meta.alpha_of(item.id) {
        let alpha = decode_item(&meta, bytes, a)?;
        frame = with_alpha(frame, &alpha);
    }
    Ok(meta.transformed(item, frame))
}

/// One `av01` picture or `grid` of them, as decoded.
fn decode_item(meta: &Meta, bytes: &[u8], item: &Item) -> Result<VideoFrame, String> {
    if &item.kind == b"grid" {
        let (rows, cols, ow, oh) = meta.grid_layout(bytes, item)?;
        if ow == 0 || oh == 0 || u64::from(ow) * u64::from(oh) > MAX_PIXELS {
            return Err(format!("picture size {ow}x{oh}"));
        }
        let tiles = item
            .tiles
            .iter()
            .map(|&id| meta.item(id).and_then(|t| if &t.kind == b"grid" { Err("nested grid".into()) } else { decode_item(meta, bytes, t) }))
            .collect::<Result<Vec<_>, _>>()?;
        return stitch(&tiles, rows, cols, ow, oh);
    }
    let config = meta.props(item).find_map(|p| if let Prop::Av1c(c) = p { Some(c) } else { None }).ok_or("no AV1 primary image")?;
    if let Some((w, h)) = meta.props(item).find_map(|p| if let Prop::Size(w, h) = p { Some((*w, *h)) } else { None })
        && u64::from(w) * u64::from(h) > MAX_PIXELS
    {
        return Err(format!("picture size {w}x{h}"));
    }
    let config = assembly_isobmff::Av1Config::parse(config).map_err(|e| e.to_string())?;
    let data = meta.data(bytes, item)?;
    let mut dec = crate::video::Av1Decoder::new(config.config_obus);
    let mut frames = dec.decode(&data, 0).map_err(|e| e.to_string())?;
    frames.extend(dec.flush());
    Ok(frames.into_iter().next().ok_or("no picture decoded")?.frame)
}

/// Grid tiles (row by row, all the same size and format) laid out and cropped to `ow`×`oh`.
fn stitch(tiles: &[VideoFrame], rows: usize, cols: usize, ow: u32, oh: u32) -> Result<VideoFrame, String> {
    let first = tiles.first().ok_or("grid without tiles")?;
    let (tw, th) = (first.width as usize, first.height as usize);
    if tw * cols < ow as usize || th * rows < oh as usize {
        return Err("grid tiles do not cover the picture".into());
    }
    if tiles.iter().any(|t| (t.width as usize, t.height as usize) != (tw, th)) {
        return Err("grid tiles of different sizes".into());
    }
    let (ow_, oh_) = (ow as usize, oh as usize);
    let data = match &first.data {
        PixelData::Yuv8 { chroma, .. } => {
            let planes = tiles
                .iter()
                .map(|t| match &t.data {
                    PixelData::Yuv8 { planes, chroma: c, .. } if c == chroma => Ok(planes),
                    _ => Err("grid tiles of different formats"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let p = |k: usize| Arc::new(stitch_plane(&planes.iter().map(|p| &p[k][..]).collect::<Vec<_>>(), *chroma, k > 0, cols, tw, th, ow_, oh_));
            PixelData::Yuv8 { planes: [p(0), p(1), p(2)], chroma: *chroma, alpha: None }
        }
        PixelData::Yuv16 { chroma, bits, .. } => {
            let planes = tiles
                .iter()
                .map(|t| match &t.data {
                    PixelData::Yuv16 { planes, chroma: c, bits: b, .. } if c == chroma && b == bits => Ok(planes),
                    _ => Err("grid tiles of different formats"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let p = |k: usize| Arc::new(stitch_plane(&planes.iter().map(|p| &p[k][..]).collect::<Vec<_>>(), *chroma, k > 0, cols, tw, th, ow_, oh_));
            PixelData::Yuv16 { planes: [p(0), p(1), p(2)], chroma: *chroma, bits: *bits, alpha: None }
        }
        _ => return Err("grid tile is not a planar picture".into()),
    };
    Ok(VideoFrame { width: ow, height: oh, data, color: first.color, par: (1, 1), pts: first.pts })
}

/// One plane of the stitched picture: tile `i` lands at column `i % cols`, row `i / cols`; chroma
/// planes at their subsampled size.
#[allow(clippy::too_many_arguments)]
fn stitch_plane<T: Copy + Default>(
    tiles: &[&[T]],
    chroma: assembly_frame::Chroma,
    is_chroma: bool,
    cols: usize,
    tw: usize,
    th: usize,
    ow: usize,
    oh: usize,
) -> Vec<T> {
    let (sx, sy) = if is_chroma { chroma.shifts() } else { (0, 0) };
    let (tw, th, ow, oh) = (tw.div_ceil(1 << sx), th.div_ceil(1 << sy), ow.div_ceil(1 << sx), oh.div_ceil(1 << sy));
    let mut out = vec![T::default(); ow * oh];
    for (i, src) in tiles.iter().enumerate() {
        let (x0, y0) = ((i % cols) * tw, (i / cols) * th);
        if x0 >= ow || src.len() < tw * th {
            continue;
        }
        let n = tw.min(ow - x0);
        for y in 0..th.min(oh.saturating_sub(y0)) {
            out[(y0 + y) * ow + x0..][..n].copy_from_slice(&src[y * tw..][..n]);
        }
    }
    out
}

/// `frame` with the luma of `alpha` (an alpha auxiliary picture of the same size) as its alpha
/// plane, rescaled to the frame's bit depth and to full range. Unchanged (opaque) when the sizes
/// differ.
fn with_alpha(mut frame: VideoFrame, alpha: &VideoFrame) -> VideoFrame {
    if (alpha.width, alpha.height) != (frame.width, frame.height) {
        return frame;
    }
    let (src, src_bits): (Vec<u32>, u32) = match &alpha.data {
        PixelData::Yuv8 { planes, .. } => (planes[0].iter().map(|&v| v as u32).collect(), 8),
        PixelData::Yuv16 { planes, bits, .. } => (planes[0].iter().map(|&v| v as u32).collect(), *bits),
        _ => return frame,
    };
    let limited = alpha.color.range == assembly_color::Range::Limited;
    let to = |dst_bits: u32| -> Vec<u32> {
        let (smax, dmax) = (((1u64 << src_bits) - 1) as f64, ((1u64 << dst_bits) - 1) as f64);
        let k = (1u32 << src_bits.saturating_sub(8)) as f64;
        src.iter()
            .map(|&v| {
                let n = if limited { ((v as f64 - 16.0 * k) / (219.0 * k)).clamp(0.0, 1.0) } else { v as f64 / smax };
                if !limited && src_bits == dst_bits { v } else { (n * dmax).round() as u32 }
            })
            .collect()
    };
    match &mut frame.data {
        PixelData::Yuv8 { alpha: a, .. } => *a = Some(Arc::new(to(8).into_iter().map(|v| v.min(255) as u8).collect())),
        PixelData::Yuv16 { alpha: a, bits, .. } => {
            let b = *bits;
            *a = Some(Arc::new(to(b).into_iter().map(|v| v.min(u16::MAX as u32) as u16).collect()));
        }
        _ => {}
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_only_avif_brands() {
        let ftyp = |major: &[u8; 4], compat: &[u8; 4]| [&[0, 0, 0, 20][..], b"ftyp", major, &[0; 4], compat].concat();
        assert!(sniff(&ftyp(b"avif", b"mif1")));
        assert!(sniff(&ftyp(b"mif1", b"avif")));
        assert!(!sniff(&ftyp(b"heic", b"mif1")));
        assert!(!sniff(&ftyp(b"isom", b"mp41")));
        assert!(!sniff(b"\x89PNG"));
    }
}
