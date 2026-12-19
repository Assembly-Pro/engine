//! HEIF / HEIC photos (iPhone's default format) and JPEG XL images decoded by macOS ImageIO, as
//! still media sources.
//!
//! FFI module of this crate (docs/adr/0001-platform-ffi.md, amendment 1): every `unsafe` block has a
//! `// SAFETY:` comment and failures are `Result`s. The picture is drawn into an 8-bit sRGB bitmap
//! with the file's orientation applied, as a phone shows it; transparency is kept (straight alpha).
// ponytail: ImageIO on macOS only (wide gamut is converted to sRGB, HDR gain maps are ignored); a
// pure-Rust HEIF reader over our HEVC decoder replaces it before the Windows launch (ADR 0001,
// amendment 1).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use assembly_media::reader::{ByteReader, SharedReader, read_range};
use assembly_media::{MediaError, SharedSource};
use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB};

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(data: &CFData, options: Option<&CFDictionary>) -> *mut c_void;
    fn CGImageSourceCreateThumbnailAtIndex(source: NonNull<c_void>, index: usize, options: Option<&CFDictionary>) -> *mut CGImage;
    static kCGImageSourceCreateThumbnailFromImageAlways: &'static CFString;
    static kCGImageSourceCreateThumbnailWithTransform: &'static CFString;
    static kCGImageSourceThumbnailMaxPixelSize: &'static CFString;
}

/// Largest HEIF file read (bytes) and picture decoded (pixels).
const MAX_FILE: u64 = 512 << 20;
const MAX_PIXELS: usize = 200_000_000;
/// Longest side ImageIO decodes to (a square of it stays under [`MAX_PIXELS`]): larger pictures
/// come out scaled down instead of being decoded at full size first and refused after.
const MAX_SIDE: i32 = 14_142;

/// Whether `head` starts an HEIF image file (`ftyp` with an HEIF image brand).
pub fn is_heif(head: &[u8]) -> bool {
    head.get(4..8) == Some(b"ftyp")
        && head.get(8..12).is_some_and(|b| matches!(b, b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"))
}

/// Whether `head` starts a JPEG XL file (bare codestream or ISO BMFF container).
// ponytail: macOS 14+ only (ImageIO); a pure-Rust decoder (jxl-oxide, MIT/Apache) if Windows needs it
pub fn is_jxl(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0x0A]) || head.starts_with(b"\0\0\0\x0CJXL \r\n\x87\n")
}

/// Reader opener ([`assembly_codecs::register_reader_opener`]): HEIF and JPEG XL files as stills.
/// AVIF files (also HEIF, often branded `mif1`) are left to the built-in AVIF opener, as on every
/// other system (it keeps 10-bit pictures deep).
pub fn reader_opener(name: &str, head: &[u8], reader: &SharedReader) -> Option<Result<SharedSource, MediaError>> {
    if (!is_heif(head) && !is_jxl(head)) || assembly_codecs::avif::sniff(head) {
        return None;
    }
    Some(open(name, &**reader))
}

fn open(name: &str, reader: &dyn ByteReader) -> Result<SharedSource, MediaError> {
    if reader.len() > MAX_FILE {
        return Err(MediaError::Unsupported(format!("{name}: HEIF file too large")));
    }
    let bytes = read_range(reader, 0, reader.len() as usize).map_err(|e| MediaError::Io(format!("{name}: {e}")))?;
    let (w, h, rgba, alpha) = decode_with_alpha(&bytes).map_err(|e| MediaError::Decode(format!("{name}: {e}")))?;
    Ok(Arc::new(assembly_media::still::StillSource::from_rgba(name, w, h, rgba, alpha, bytes.len() as u64)))
}

/// The first image of an HEIF or JPEG XL file as straight sRGB RGBA8, orientation applied (alpha
/// kept; see [`decode_with_alpha`]).
pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    decode_with_alpha(bytes).map(|(w, h, p, _)| (w, h, p))
}

/// [`decode`], and whether the image has an alpha channel (straight alpha in the pixels; opaque
/// images have 255 everywhere).
pub fn decode_with_alpha(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>, bool), String> {
    let data = CFData::from_bytes(bytes);
    // SAFETY: `data` is a valid CFData for the call; the returned source is +1 (released below).
    let source = NonNull::new(unsafe { CGImageSourceCreateWithData(&data, None) }).ok_or("ImageIO cannot read the file")?;
    // SAFETY: a "Create" function returns the source retained (+1); `CFRetained` releases it.
    let source = unsafe { CFRetained::<CFType>::from_raw(source.cast()) };
    // SAFETY: reading immutable framework constants.
    let (always, transform, max_size) =
        unsafe { (kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize) };
    let yes = CFBoolean::new(true);
    let side = objc2_core_foundation::CFNumber::new_i32(MAX_SIDE);
    // full size up to MAX_SIDE, from the image itself, rotated / mirrored by its orientation
    let opts = CFDictionary::<CFString, CFType>::from_slices(&[always, transform, max_size], &[yes.as_ref(), yes.as_ref(), side.as_ref()]);
    let src_ptr = NonNull::from(&*source).cast::<c_void>();
    // SAFETY: `src_ptr` is the live image source; the options dictionary is valid for the call;
    // the returned image is +1.
    let image = NonNull::new(unsafe { CGImageSourceCreateThumbnailAtIndex(src_ptr, 0, Some(opts.as_opaque())) }).ok_or("ImageIO cannot decode the image")?;
    // SAFETY: created retained (+1).
    let image = unsafe { CFRetained::from_raw(image) };
    let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
        return Err(format!("picture size {w}x{h}"));
    }
    let mut rgba = vec![0u8; w * h * 4];
    // SAFETY: reading an immutable framework constant.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or("no sRGB colour space")?;
    // SAFETY: `rgba` holds `h` rows of `w * 4` bytes and outlives the context (dropped below,
    // before `rgba` is returned).
    let ctx = unsafe { CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&srgb), CGImageAlphaInfo::PremultipliedLast.0) }
        .ok_or("cannot make a bitmap for the picture")?;
    let rect = objc2_core_foundation::CGRect::new(objc2_core_foundation::CGPoint::new(0.0, 0.0), objc2_core_foundation::CGSize::new(w as f64, h as f64));
    CGContext::draw_image(Some(&ctx), rect, Some(&image));
    drop(ctx);
    let alpha = !matches!(CGImage::alpha_info(Some(&image)), CGImageAlphaInfo::None | CGImageAlphaInfo::NoneSkipFirst | CGImageAlphaInfo::NoneSkipLast);
    if alpha {
        // the bitmap is premultiplied: back to straight alpha, as stills are held
        for p in rgba.as_chunks_mut::<4>().0 {
            let a = u32::from(p[3]);
            if a > 0 && a < 255 {
                for c in &mut p[..3] {
                    *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
    // (an alpha channel that is opaque everywhere is no transparency)
    let alpha = alpha && rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 255);
    Ok((w as u32, h as u32, rgba, alpha))
}
