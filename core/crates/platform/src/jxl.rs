//! JPEG XL images decoded in pure Rust (`jxl-oxide`, MIT OR Apache-2.0), as still media sources.
//! This is the path on Windows, Linux and every other non-Apple system; macOS keeps ImageIO
//! (`imageio.rs`) unless `ASSEMBLY_PURE_RUST_PHOTOS=1` (test switch, `lib.rs`).
//!
//! The first frame is rendered in sRGB (the decoder converts from the file's colour encoding),
//! with the file's orientation applied and its alpha kept (straight).
// ponytail: CMYK files and colour conversion from ICC profiles that are not simple matrix profiles
// are not handled (the decoder has no full colour management of its own); animations show frame 1.

use std::sync::Arc;

use assembly_media::reader::{ByteReader, SharedReader, read_range};
use assembly_media::{MediaError, SharedSource};
use jxl_oxide::{EnumColourEncoding, JxlImage, PixelFormat, RenderingIntent};

/// Largest JPEG XL file read (bytes) and picture decoded (pixels).
const MAX_FILE: u64 = 512 << 20;
const MAX_PIXELS: u64 = 200_000_000;

/// Whether `head` starts a JPEG XL file (bare codestream or ISO BMFF container).
pub fn is_jxl(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0x0A]) || head.starts_with(b"\0\0\0\x0CJXL \r\n\x87\n")
}

/// Reader opener ([`assembly_codecs::register_reader_opener`]): JPEG XL files as stills.
pub fn reader_opener(name: &str, head: &[u8], reader: &SharedReader) -> Option<Result<SharedSource, MediaError>> {
    if !is_jxl(head) {
        return None;
    }
    Some(open(name, &**reader))
}

fn open(name: &str, reader: &dyn ByteReader) -> Result<SharedSource, MediaError> {
    if reader.len() > MAX_FILE {
        return Err(MediaError::Unsupported(format!("{name}: JPEG XL file too large")));
    }
    let bytes = read_range(reader, 0, reader.len() as usize).map_err(|e| MediaError::Io(format!("{name}: {e}")))?;
    let (w, h, rgba, alpha) = decode(&bytes).map_err(|e| MediaError::Decode(format!("{name}: {e}")))?;
    Ok(Arc::new(assembly_media::still::StillSource::from_rgba(name, w, h, rgba, alpha, bytes.len() as u64)))
}

/// The first frame of a JPEG XL file as straight sRGB RGBA8, orientation applied, and whether the
/// file has an alpha channel.
pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>, bool), String> {
    // the decoder asserts on some damaged input: a refused file, never a crash
    std::panic::catch_unwind(|| decode_inner(bytes)).unwrap_or_else(|_| Err("damaged JPEG XL file".into()))
}

fn decode_inner(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>, bool), String> {
    let mut image = JxlImage::builder().read(bytes).map_err(|e| e.to_string())?;
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("picture size {w}x{h}"));
    }
    image.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
    let format = image.pixel_format();
    let n = match format {
        PixelFormat::Gray => 1,
        PixelFormat::Graya => 2,
        PixelFormat::Rgb => 3,
        PixelFormat::Rgba => 4,
        PixelFormat::Cmyk | PixelFormat::Cmyka => return Err("CMYK JPEG XL is not supported".into()),
    };
    if image.num_loaded_keyframes() == 0 {
        return Err("no picture in the file".into());
    }
    let render = image.render_frame(0).map_err(|e| e.to_string())?;
    let mut stream = render.stream();
    let (sw, sh, sc) = (stream.width(), stream.height(), stream.channels() as usize);
    if (sw, sh) != (w, h) || sc != n {
        return Err(format!("decoded {sw}x{sh}x{sc}, expected {w}x{h}x{n}"));
    }
    let px = w as usize * h as usize;
    let mut buf = vec![0u8; px * n];
    if stream.write_to_buffer(&mut buf) != buf.len() {
        return Err("truncated picture".into());
    }
    let rgba = match n {
        4 => buf,
        3 => buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        2 => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        _ => buf.iter().flat_map(|&v| [v, v, v, 255]).collect(),
    };
    Ok((w, h, rgba, format.has_alpha()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_and_damaged_files() {
        assert!(is_jxl(&[0xFF, 0x0A, 0xFA]));
        assert!(is_jxl(b"\0\0\0\x0CJXL \r\n\x87\n\0\0\0\x14ftypjxl "));
        assert!(!is_jxl(&[0xFF, 0xD8, 0xFF]) && !is_jxl(b"\x89PNG"));
        assert!(decode(b"").is_err());
        assert!(decode(&[0xFF, 0x0A]).is_err());
        assert!(decode(&[0xFF, 0x0A, 0xFA, 0x7F, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55]).is_err());
    }
}
