//! Still images (PNG, JPEG, GIF, WebP, TIFF, BMP, TGA, OpenEXR) as media sources; an animated GIF
//! is a movie ([`GifSource`]). Float images (OpenEXR, float TIFF) keep their values as linear float
//! frames, so HDR renders above 1.0 survive; 16-bit PNG / TIFF become linear float frames too (their
//! full depth, no banding in graded gradients); other images are 8-bit.

use std::sync::Arc;

use assembly_frame::VideoFrame;
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick};

use crate::{FrameRequest, MediaError, MediaInfo, MediaKind, MediaSource, Result, VideoStreamInfo};

/// Default still duration (the reference editor's preference default is 5 seconds).
pub const DEFAULT_STILL_DURATION: Tick = Tick(5 * TICKS_PER_SECOND);

pub fn sniff(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG")
        || b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"GIF8")
        || (b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP")
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*")
        || b.starts_with(b"BM")
        || b.starts_with(&[0x76, 0x2F, 0x31, 0x01])
}

/// Truevision TGA has no signature: it is recognised by its extension.
pub fn is_tga_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("tga"))
}

/// Decode one still into a frame: straight sRGB RGBA8, or linear premultiplied RGBA f32 for float
/// and 16-bit images. Returns the frame and whether the image has alpha.
pub fn decode_frame(name: &str, bytes: &[u8]) -> Result<(VideoFrame, bool)> {
    decode_frame_depth(name, bytes).map(|(f, a, _)| (f, a))
}

/// [`decode_frame`], plus the image's integer bit depth (16 for 16-bit images, else 8; float
/// images report 8 and are labelled by their float frame).
fn decode_frame_depth(name: &str, bytes: &[u8]) -> Result<(VideoFrame, bool, u32)> {
    use image::DynamicImage as D;
    let err = |e: image::ImageError| MediaError::Decode(format!("{name}: {e}"));
    let img =
        if is_tga_name(name) { image::load_from_memory_with_format(bytes, image::ImageFormat::Tga) } else { image::load_from_memory(bytes) }.map_err(err)?;
    let has_alpha = img.color().has_alpha();
    let (w, h) = (img.width(), img.height());
    if matches!(img, D::ImageRgb32F(_) | D::ImageRgba32F(_)) {
        let mut px = img.into_rgba32f().into_raw();
        for p in px.as_chunks_mut::<4>().0 {
            let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 1.0 };
            for c in &mut p[..3] {
                *c = if c.is_finite() { *c * a } else { 0.0 };
            }
            p[3] = a;
        }
        return Ok((VideoFrame::rgba_f32(w, h, px), has_alpha, 8));
    }
    if matches!(img, D::ImageLuma16(_) | D::ImageLumaA16(_) | D::ImageRgb16(_) | D::ImageRgba16(_)) {
        return Ok((rgba16_to_frame(w, h, &img.into_rgba16().into_raw()), has_alpha, 16));
    }
    Ok((VideoFrame::rgba8(w, h, img.to_rgba8().into_raw()), has_alpha, 8))
}

/// Straight sRGB-encoded RGBA16 -> a linear premultiplied float frame (every 16-bit level kept).
fn rgba16_to_frame(w: u32, h: u32, px: &[u16]) -> VideoFrame {
    let lut: Vec<f32> = (0..=u16::MAX).map(|v| assembly_color::srgb_to_linear(f32::from(v) / 65535.0)).collect();
    let out = px
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = f32::from(p[3]) / 65535.0;
            [lut[p[0] as usize] * a, lut[p[1] as usize] * a, lut[p[2] as usize] * a, a]
        })
        .collect();
    VideoFrame::rgba_f32(w, h, out)
}

/// Straight sRGB-encoded float RGBA (values may pass 1.0) -> a linear premultiplied float frame.
pub fn encoded_f32_to_frame(w: u32, h: u32, px: &[[f32; 4]]) -> VideoFrame {
    let lin = |v: f32| if v.is_finite() { v.signum() * assembly_color::srgb_to_linear(v.abs()) } else { 0.0 };
    let out = px
        .iter()
        .flat_map(|p| {
            let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 1.0 };
            [lin(p[0]) * a, lin(p[1]) * a, lin(p[2]) * a, a]
        })
        .collect();
    VideoFrame::rgba_f32(w, h, out)
}

/// A still image, or an animated GIF as a movie.
pub fn open(name: &str, bytes: &[u8]) -> Result<crate::SharedSource> {
    if bytes.starts_with(b"GIF8")
        && let Some(g) = GifSource::decode(name, bytes)?
    {
        return Ok(Arc::new(g));
    }
    Ok(Arc::new(StillSource::decode(name, bytes)?))
}

/// Decoded animation frames are capped (an RGBA canvas per frame, all decoded when the file opens):
/// 256 MB is about 280 frames of 640×360 or 30 of 1080p; frames past it are left out (the clip is
/// shorter). Was 2 GB per source.
// ponytail: decodes up front; decode lazily from the file (keeping the canvas at key points) if
// long, large GIFs matter
const GIF_MAX_BYTES: usize = 256 << 20;

/// An animated GIF: every frame composited onto the canvas (disposal applied), shown for its delay.
pub struct GifSource {
    info: MediaInfo,
    frames: Vec<Arc<VideoFrame>>,
    /// Start of each frame.
    starts: Vec<Tick>,
}

impl GifSource {
    /// `None` for a GIF with a single frame (a still).
    pub fn decode(name: &str, bytes: &[u8]) -> Result<Option<Self>> {
        Self::decode_within(name, bytes, GIF_MAX_BYTES)
    }

    /// [`Self::decode`] keeping at most `budget` bytes of decoded frames.
    fn decode_within(name: &str, bytes: &[u8], budget: usize) -> Result<Option<Self>> {
        use image::AnimationDecoder;
        let err = |e: image::ImageError| MediaError::Decode(format!("{name}: {e}"));
        let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).map_err(err)?;
        let (mut frames, mut starts, mut delays) = (Vec::new(), Vec::new(), Vec::new());
        let (mut at, mut total_bytes) = (Tick::ZERO, 0usize);
        for f in dec.into_frames() {
            let f = f.map_err(err)?;
            let (n, d) = f.delay().numer_denom_ms();
            // 0 / 1 cs delays play at 10 cs, as browsers do
            let ms = if d == 0 || n / d.max(1) < 20 { 100 } else { n / d };
            let buf = f.into_buffer();
            let (w, h) = buf.dimensions();
            total_bytes = total_bytes.saturating_add(buf.len());
            if total_bytes > budget {
                break;
            }
            starts.push(at);
            at += Tick::from_units(ms as i64, 1000);
            delays.push(ms);
            frames.push(Arc::new(VideoFrame::rgba8(w, h, buf.into_raw())));
        }
        if frames.len() < 2 {
            return Ok(None);
        }
        let (w, h) = (frames[0].width, frames[0].height);
        delays.sort_unstable();
        let ms = delays.get(delays.len() / 2).copied().unwrap_or(100).max(1) as i64;
        let info = MediaInfo {
            name: name.to_string(),
            kind: MediaKind::Movie,
            duration: at,
            video: Some(VideoStreamInfo {
                width: w,
                height: h,
                frame_rate: FrameRate::new(1000, ms),
                par: (1, 1),
                codec: "GIF".into(),
                pixel_format: "RGBA 8-bit".into(),
                color: assembly_color::ColorInfo::SRGB_FULL,
                has_alpha: true,
                bitrate: None,
                hdr: None,
            }),
            audio: None,
            container: "GIF".into(),
            start_timecode: None,
            file_size: Some(bytes.len() as u64),
        };
        Ok(Some(Self { info, frames, starts }))
    }
}

impl MediaSource for GifSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> Result<Arc<VideoFrame>> {
        let i = self.starts.partition_point(|&s| s <= req.time).saturating_sub(1);
        self.frames.get(i).cloned().ok_or(MediaError::NoStream("video"))
    }
    fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> Result<assembly_frame::AudioBuffer> {
        Err(MediaError::NoStream("audio"))
    }
}

pub struct StillSource {
    info: MediaInfo,
    /// The picture, kept for the source's life (small or made-in-memory stills).
    frame: Option<Arc<VideoFrame>>,
    /// Or its file's bytes, decoded again on demand ([`Decoded`]): a page replay opens
    /// hundreds of large images, and keeping every one decoded held gigabytes.
    file: Option<StillFile>,
}

/// A decoded-on-demand still's file and its last picture (while anyone still holds it).
struct StillFile {
    name: String,
    bytes: Arc<[u8]>,
    id: u64,
    last: std::sync::Mutex<std::sync::Weak<VideoFrame>>,
}

/// Decoded pictures at least this large are decoded on demand (smaller ones stay decoded).
const ON_DEMAND_MIN: usize = 1 << 20;

/// Recently used decoded stills, shared by the process, least recently used out first, within
/// a tenth of the engine's memory budget (4 GB at most).
struct Decoded {
    frames: std::collections::HashMap<u64, (Arc<VideoFrame>, u64)>,
    bytes: usize,
    clock: u64,
    budget: usize,
}

static DECODED: std::sync::LazyLock<std::sync::Mutex<Decoded>> = std::sync::LazyLock::new(|| {
    std::sync::Mutex::new(Decoded { frames: std::collections::HashMap::new(), bytes: 0, clock: 0, budget: crate::memory::cache_bytes(4 << 30, 0.1) })
});

impl Decoded {
    fn lock() -> std::sync::MutexGuard<'static, Decoded> {
        DECODED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn get(&mut self, id: u64) -> Option<Arc<VideoFrame>> {
        self.clock += 1;
        let now = self.clock;
        self.frames.get_mut(&id).map(|e| {
            e.1 = now;
            e.0.clone()
        })
    }

    fn put(&mut self, id: u64, frame: Arc<VideoFrame>) {
        self.clock += 1;
        let size = frame.byte_size();
        if let Some(old) = self.frames.insert(id, (frame, self.clock)) {
            self.bytes = self.bytes.saturating_sub(old.0.byte_size());
        }
        self.bytes = self.bytes.saturating_add(size);
        while self.bytes > self.budget {
            let Some(k) = self.frames.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| *k) else { break };
            if let Some(e) = self.frames.remove(&k) {
                self.bytes = self.bytes.saturating_sub(e.0.byte_size());
            }
        }
    }
}

impl Drop for StillFile {
    fn drop(&mut self) {
        let mut d = Decoded::lock();
        if let Some(e) = d.frames.remove(&self.id) {
            d.bytes = d.bytes.saturating_sub(e.0.byte_size());
        }
    }
}

impl StillSource {
    pub fn decode(name: &str, bytes: &[u8]) -> Result<Self> {
        let (frame, has_alpha, bits) = decode_frame_depth(name, bytes)?;
        let mut s = Self::from_frame(name, frame, has_alpha, bytes.len() as u64);
        if let Some(frame) = s.frame.take_if(|f| f.byte_size() >= ON_DEMAND_MIN) {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let last = std::sync::Mutex::new(Arc::downgrade(&frame));
            Decoded::lock().put(id, frame);
            s.file = Some(StillFile { name: name.to_string(), bytes: bytes.into(), id, last });
        }
        Ok(if bits > 8 { s.with_source_bits(bits) } else { s })
    }

    /// Describe the still as a `bits`-bit integer image (its file's depth, kept by its frame: a
    /// float frame for 16-bit PNG / TIFF / PSD, planar 10 / 12-bit for AVIF).
    pub fn with_source_bits(mut self, bits: u32) -> Self {
        if let Some(v) = &mut self.info.video {
            v.pixel_format = format!("{} {bits}-bit", if v.has_alpha { "RGBA" } else { "RGB" });
        }
        self
    }

    pub fn from_rgba(name: &str, w: u32, h: u32, rgba: Vec<u8>, has_alpha: bool, file_size: u64) -> Self {
        Self::from_frame(name, VideoFrame::rgba8(w, h, rgba), has_alpha, file_size)
    }

    /// A still showing `frame` (any pixel format; its size is the still's size).
    pub fn from_frame(name: &str, frame: VideoFrame, has_alpha: bool, file_size: u64) -> Self {
        let float = matches!(frame.data, assembly_frame::PixelData::RgbaF32(_));
        let info = still_info(name, frame.width, frame.height, has_alpha, float, file_size);
        Self { info, frame: Some(Arc::new(frame)), file: None }
    }
}

/// The media description of a `w`×`h` still named `name` (its codec is the file extension).
pub fn still_info(name: &str, w: u32, h: u32, has_alpha: bool, float: bool, file_size: u64) -> MediaInfo {
    let codec = name.rsplit('.').next().unwrap_or("image").to_ascii_uppercase();
    MediaInfo {
        name: name.to_string(),
        kind: MediaKind::Still,
        duration: DEFAULT_STILL_DURATION,
        video: Some(VideoStreamInfo {
            width: w,
            height: h,
            frame_rate: FrameRate::FPS_29_97,
            par: (1, 1),
            codec,
            pixel_format: match (float, has_alpha) {
                (true, true) => "RGBA 32-bit float".into(),
                (true, false) => "RGB 32-bit float".into(),
                (false, true) => "RGBA 8-bit".into(),
                (false, false) => "RGB 8-bit".into(),
            },
            color: assembly_color::ColorInfo::SRGB_FULL,
            has_alpha,
            bitrate: None,
            hdr: None,
        }),
        audio: None,
        container: "Image".into(),
        start_timecode: None,
        file_size: Some(file_size),
    }
}

impl MediaSource for StillSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, _req: FrameRequest) -> Result<Arc<VideoFrame>> {
        if let Some(f) = &self.frame {
            return Ok(f.clone());
        }
        let file = self.file.as_ref().ok_or(MediaError::NoStream("video"))?;
        let mut last = file.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(f) = last.upgrade() {
            return Ok(f);
        }
        if let Some(f) = Decoded::lock().get(file.id) {
            *last = Arc::downgrade(&f);
            return Ok(f);
        }
        let f = Arc::new(decode_frame_depth(&file.name, &file.bytes)?.0);
        *last = Arc::downgrade(&f);
        Decoded::lock().put(file.id, f.clone());
        Ok(f)
    }
    fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> Result<assembly_frame::AudioBuffer> {
        Err(MediaError::NoStream("audio"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A large still is decoded again on demand once its picture left the cache: same pixels.
    #[test]
    fn large_still_decodes_again_on_demand() {
        let (w, h) = (640u32, 480u32);
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x % 251) as u8, (y % 241) as u8, ((x + y) % 7) as u8, 255]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let s = StillSource::decode("big.png", &png).unwrap();
        let id = s.file.as_ref().expect("decoded on demand").id;
        let px = |s: &StillSource| s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8();
        let first = px(&s);
        assert_eq!(first, img.as_raw().as_slice());
        // out of the cache (and nobody holds it): decoded again from the file's bytes
        Decoded::lock().frames.remove(&id);
        assert_eq!(px(&s), first);
        drop(s);
        assert!(!Decoded::lock().frames.contains_key(&id), "dropping the source frees its cached picture");
        // small stills stay decoded
        assert!(
            StillSource::decode("small.png", &{
                let mut v = Vec::new();
                image::RgbaImage::new(4, 4).write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png).unwrap();
                v
            })
            .unwrap()
            .file
            .is_none()
        );
    }

    /// A 2×1 GIF with three frames (red 10 cs, green 20 cs, blue 10 cs), written by the `image` crate.
    fn gif() -> Vec<u8> {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let mut out = Vec::new();
        {
            let mut e = GifEncoder::new(&mut out);
            for (c, ms) in [([255, 0, 0, 255], 100), ([0, 255, 0, 255], 200), ([0, 0, 255, 255], 100)] {
                let f = Frame::from_parts(RgbaImage::from_pixel(2, 1, Rgba(c)), 0, 0, Delay::from_numer_denom_ms(ms, 1));
                e.encode_frame(f).unwrap();
            }
        }
        out
    }

    #[test]
    fn animated_gif_is_a_movie() {
        let s = open("a.gif", &gif()).unwrap();
        assert_eq!(s.info().kind, MediaKind::Movie);
        assert_eq!(s.info().duration, Tick::from_units(400, 1000));
        let px = |t_ms: i64| {
            let f = s.video_frame(FrameRequest::full(Tick::from_units(t_ms, 1000))).unwrap();
            match &f.data {
                assembly_frame::PixelData::Rgba8(d) => [d[0], d[1], d[2]],
                _ => panic!("rgba"),
            }
        };
        assert_eq!(px(50), [255, 0, 0]);
        assert_eq!(px(150), [0, 255, 0]);
        assert_eq!(px(299), [0, 255, 0]);
        assert_eq!(px(350), [0, 0, 255]);
        // decoded frames stay within the budget (frames past it are left out, the clip is shorter)
        let two = GifSource::decode_within("a.gif", &gif(), 2 * 2 * 4).unwrap().unwrap();
        assert_eq!((two.frames.len(), two.info().duration), (2, Tick::from_units(300, 1000)));
        const { assert!(GIF_MAX_BYTES <= 256 << 20) };
        // a damaged animation never panics
        let b = gif();
        for cut in 0..b.len() {
            let _ = open("a.gif", &b[..cut]);
        }
    }

    fn px8(s: &dyn MediaSource) -> [u8; 4] {
        match &s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap().data {
            assembly_frame::PixelData::Rgba8(d) => [d[0], d[1], d[2], d[3]],
            _ => panic!("rgba8"),
        }
    }

    #[test]
    fn tga_opens_by_extension() {
        use image::{ImageFormat, Rgba, RgbaImage};
        let mut out = std::io::Cursor::new(Vec::new());
        RgbaImage::from_pixel(3, 2, Rgba([10, 200, 30, 128])).write_to(&mut out, ImageFormat::Tga).unwrap();
        let b: Arc<[u8]> = out.into_inner().into();
        assert!(!sniff(&b), "TGA has no signature");
        let s = crate::open_bytes("render.TGA", b.clone(), &[]).unwrap();
        assert_eq!(s.info().kind, MediaKind::Still);
        let v = s.info().video.as_ref().unwrap();
        assert_eq!((v.width, v.height, v.has_alpha, v.codec.as_str()), (3, 2, true, "TGA"));
        assert_eq!(px8(&*s), [10, 200, 30, 128]);
        assert!(crate::open_bytes("render.bin", b, &[]).is_err(), "only a .tga name says it is TGA");
    }

    /// A 4096x1 16-bit gradient (every 16th level, alpha falling from opaque) kept deep through
    /// PNG and TIFF: more than 256 distinct levels, within float rounding of the 16-bit source.
    #[test]
    fn sixteen_bit_png_and_tiff_keep_their_depth() {
        use image::{ImageBuffer, ImageFormat, Rgba};
        let src: Vec<u16> = (0..4096u32).flat_map(|x| [(x * 16) as u16, (x * 16) as u16, 65535 - (x * 16) as u16, 65535 - (x * 8) as u16]).collect();
        let img = ImageBuffer::<Rgba<u16>, _>::from_raw(4096, 1, src.clone()).unwrap();
        for (fmt, name) in [(ImageFormat::Png, "ramp.png"), (ImageFormat::Tiff, "ramp.tif")] {
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, fmt).unwrap();
            let s = crate::open_bytes(name, out.into_inner().into(), &[]).unwrap();
            let v = s.info().video.as_ref().unwrap();
            assert_eq!((v.width, v.pixel_format.as_str(), v.has_alpha), (4096, "RGBA 16-bit", true), "{name}");
            let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
            let assembly_frame::PixelData::RgbaF32(px) = &f.data else { panic!("{name}: float frame") };
            // back to straight 16-bit codes
            let mut worst = 0f32;
            let mut levels = std::collections::BTreeSet::new();
            for (p, s) in px.chunks_exact(4).zip(src.chunks_exact(4)) {
                let a = p[3];
                let r = assembly_color::linear_to_srgb(p[0] / a) * 65535.0;
                worst = worst.max((r - f32::from(s[0])).abs()).max((a * 65535.0 - f32::from(s[3])).abs());
                levels.insert(r.round() as u32);
            }
            assert!(levels.len() > 4000, "{name}: {} levels", levels.len());
            assert!(worst < 1.0, "{name}: off by {worst} of 65535");
        }
        // 8-bit images are unchanged: straight RGBA8
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 1, Rgba([1, 2, 3, 4])).write_to(&mut out, ImageFormat::Png).unwrap();
        let s = crate::open_bytes("a.png", out.into_inner().into(), &[]).unwrap();
        assert_eq!(s.info().video.as_ref().unwrap().pixel_format, "RGBA 8-bit");
        assert_eq!(px8(&*s), [1, 2, 3, 4]);
    }

    #[test]
    fn exr_keeps_float_values_above_one() {
        use image::{ImageFormat, Rgba, Rgba32FImage};
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba32F(Rgba32FImage::from_pixel(4, 2, Rgba([4.0, 0.5, 0.25, 0.5]))).write_to(&mut out, ImageFormat::OpenExr).unwrap();
        let b: Arc<[u8]> = out.into_inner().into();
        assert!(sniff(&b));
        let s = crate::open_bytes("beauty.exr", b.clone(), &[]).unwrap();
        let v = s.info().video.as_ref().unwrap();
        assert_eq!((v.width, v.height, v.pixel_format.as_str()), (4, 2, "RGBA 32-bit float"));
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        // linear, premultiplied: HDR highlights are not clipped to 1.0
        assert_eq!(&f.to_linear_f32()[..4], &[2.0, 0.25, 0.125, 0.5]);
        for cut in 0..b.len() {
            let _ = crate::open_bytes("beauty.exr", b[..cut].into(), &[]);
        }
    }
}
