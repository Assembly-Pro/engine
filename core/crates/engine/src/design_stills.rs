//! Design files as still media: SVG, PDF / Illustrator (`.ai`) / EPS (first page) and Photoshop
//! documents (merged image), read by appa-motion's readers (`assembly-motion-svg`, `-pdf`, `-psd`).
//!
//! A vector still keeps its document size (PDF points as pixels) for layout, like any picture, and
//! is drawn at up to [`RASTER_SIDE`] on its long side, so a small logo scaled to fill a UHD frame
//! stays sharp (the renderer takes frames larger than the media size). Layered Photoshop import is
//! separate; here a PSD is its flattened composite.

use std::sync::{Arc, Mutex};

use assembly_frame::VideoFrame;
use assembly_media::still::{StillSource, still_info};
use assembly_media::{FrameRequest, MediaError, MediaInfo, MediaSource, SharedSource};

/// Long side (pixels) a vector still is drawn at when its document is smaller.
const RASTER_SIDE: f64 = 3840.0;
/// Most pixels a vector still is drawn with.
const MAX_PIXELS: f64 = 40e6;

/// [`assembly_media::Opener`] for SVG, PDF / AI / EPS and PSD / PSB files.
pub fn opener(name: &str, bytes: Arc<[u8]>) -> Option<Result<SharedSource, MediaError>> {
    let err = |e: String| MediaError::Decode(format!("{name}: {e}"));
    if assembly_motion_psd::is_psd(&bytes) {
        return Some(psd(name, bytes.clone()).map_err(err));
    }
    let doc = if assembly_motion_svg::looks_like_svg(&bytes) {
        assembly_motion_svg::parse(&bytes).map_err(|e| e.to_string())
    } else if assembly_motion_pdf::sniff(&bytes).is_some() {
        assembly_motion_pdf::parse(&bytes).map_err(|e| e.to_string())
    } else {
        return None;
    };
    Some(doc.map(|d| Arc::new(VectorStill::new(name, d, bytes.len() as u64)) as SharedSource).map_err(err))
}

fn psd(name: &str, bytes: Arc<[u8]>) -> Result<SharedSource, String> {
    let size = bytes.len() as u64;
    let p = assembly_motion_psd::Psd::parse(bytes).map_err(|e| e.to_string())?;
    let px = p.composite().map_err(|e| e.to_string())?;
    let has_alpha = px.data.iter().any(|p| p[3] < 1.0);
    if p.depth > 8 {
        // 16- and 32-bit documents keep their depth (a linear float frame)
        let s = StillSource::from_frame(name, assembly_media::still::encoded_f32_to_frame(px.width, px.height, &px.data), has_alpha, size);
        return Ok(Arc::new(if p.depth == 16 { s.with_source_bits(16) } else { s }));
    }
    let u8c = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let rgba = px.data.iter().flat_map(|p| p.map(u8c)).collect();
    Ok(Arc::new(StillSource::from_rgba(name, px.width, px.height, rgba, has_alpha, size)))
}

/// A vector picture drawn on demand at the requested scale (the last drawing is kept).
struct VectorStill {
    info: MediaInfo,
    doc: assembly_motion_svg::Doc,
    /// Drawn pixels per document pixel at full resolution.
    base: f64,
    last: Mutex<Option<(u32, Arc<VideoFrame>)>>,
}

impl VectorStill {
    fn new(name: &str, doc: assembly_motion_svg::Doc, file_size: u64) -> Self {
        let (w, h) = doc.pixel_size();
        let (dw, dh) = (doc.width.max(1e-3), doc.height.max(1e-3));
        let base = (RASTER_SIDE / dw.max(dh)).max(1.0).min((MAX_PIXELS / (dw * dh)).sqrt());
        Self { info: still_info(name, w, h, true, false, file_size), doc, base, last: Mutex::new(None) }
    }
}

impl MediaSource for VectorStill {
    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        // power-of-two steps (rounded up), so playback at one quality reuses one drawing
        let step = 2f64.powi((req.scale.clamp(1.0 / 64.0, 1.0) as f64).log2().ceil() as i32);
        let k = self.base * step;
        let (w, h) = (((self.doc.width * k).ceil() as u32).clamp(1, 30_000), ((self.doc.height * k).ceil() as u32).clamp(1, 30_000));
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((lw, f)) = &*last
            && *lw == w
        {
            return Ok(f.clone());
        }
        let img = assembly_motion_svg::rasterize(&self.doc, w, h, k);
        // premultiplied → straight sRGB RGBA8
        let rgba = img
            .data
            .iter()
            .flat_map(|p| {
                let a = p[3].clamp(0.0, 1.0);
                let c = |v: f32| if a > 0.0 { ((v / a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8 } else { 0 };
                [c(p[0]), c(p[1]), c(p[2]), (a * 255.0 + 0.5) as u8]
            })
            .collect();
        let f = Arc::new(VideoFrame::rgba8(w, h, rgba));
        *last = Some((w, f.clone()));
        Ok(f)
    }

    fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        Err(MediaError::NoStream("audio"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_media::MediaKind;
    use assembly_time::Tick;

    fn open(name: &str, bytes: &[u8]) -> SharedSource {
        crate::MediaPool::default().open_bytes(name, bytes.into()).unwrap()
    }

    fn rgba(f: &VideoFrame, x: u32, y: u32) -> [u8; 4] {
        let assembly_frame::PixelData::Rgba8(d) = &f.data else { panic!("rgba8") };
        let i = ((y * f.width + x) * 4) as usize;
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    #[test]
    fn svg_logo_is_a_sharp_still_at_its_document_size() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20" viewBox="0 0 40 20"><rect x="0" y="0" width="20" height="20" fill="#ff0000"/></svg>"##;
        let s = open("logo.svg", svg);
        let v = s.info().video.clone().unwrap();
        assert_eq!((s.info().kind, v.width, v.height, v.has_alpha, v.codec.as_str()), (MediaKind::Still, 40, 20, true, "SVG"));
        // drawn at UHD size: 96 drawn pixels per document pixel
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        assert_eq!((f.width, f.height), (3840, 1920));
        assert_eq!(rgba(&f, 100, 100), [255, 0, 0, 255]);
        assert_eq!(rgba(&f, 3000, 100)[3], 0, "transparent outside the shape");
        // a quarter-resolution preview draws a quarter of the pixels
        let q = s.video_frame(FrameRequest { time: Tick::ZERO, scale: 0.25 }).unwrap();
        assert_eq!((q.width, q.height), (960, 480));
    }

    #[test]
    fn pdf_first_page_is_a_still() {
        // one 200×100 pt page with a blue square at the bottom left (PDF y is up)
        let content = "0 0 1 rg 0 0 50 50 re f";
        let pdf = assembly_motion_pdf::write::pdf(
            &[
                (1, "<< /Type /Catalog /Pages 2 0 R >>".into(), None),
                (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(), None),
                (3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".into(), None),
                (4, "<< >>".into(), Some(content.as_bytes().to_vec())),
            ],
            1,
        );
        let s = open("poster.pdf", &pdf);
        let v = s.info().video.clone().unwrap();
        assert_eq!((v.width, v.height, v.codec.as_str()), (200, 100, "PDF"));
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        assert_eq!((f.width, f.height), (3840, 1920));
        assert_eq!(rgba(&f, 100, 1900), [0, 0, 255, 255]);
        assert_eq!(rgba(&f, 3000, 100)[3], 0);
    }

    #[test]
    fn psd_opens_as_its_merged_image() {
        let mut doc = assembly_motion_psd::write::WDoc::new(4, 2);
        doc.composite = Some(vec![[0.0, 1.0, 0.0, 1.0]; 8]);
        let s = open("design.psd", &assembly_motion_psd::write::write(&doc));
        let v = s.info().video.clone().unwrap();
        assert_eq!((v.width, v.height, v.has_alpha, v.codec.as_str()), (4, 2, false, "PSD"));
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        assert_eq!(rgba(&f, 3, 1), [0, 255, 0, 255]);
    }

    /// A 16-bit document keeps its depth: a 4096-step grey ramp comes back with every level, not
    /// 256; an 8-bit one is unchanged.
    #[test]
    fn sixteen_bit_psd_keeps_its_depth() {
        let ramp: Vec<[f32; 4]> = (0..4096)
            .map(|x| {
                let v = x as f32 * 16.0 / 65535.0;
                [v, v, v, 1.0]
            })
            .collect();
        let mut doc = assembly_motion_psd::write::WDoc::new(4096, 1);
        doc.depth = 16;
        doc.composite = Some(ramp.clone());
        let s = open("deep.psd", &assembly_motion_psd::write::write(&doc));
        let v = s.info().video.clone().unwrap();
        assert_eq!((v.width, v.pixel_format.as_str(), v.has_alpha), (4096, "RGB 16-bit", false));
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        let assembly_frame::PixelData::RgbaF32(px) = &f.data else { panic!("float frame") };
        let codes: Vec<f32> = px.chunks_exact(4).map(|p| assembly_color::linear_to_srgb(p[0]) * 65535.0).collect();
        let levels: std::collections::BTreeSet<u32> = codes.iter().map(|c| c.round() as u32).collect();
        let worst = codes.iter().zip(&ramp).map(|(c, r)| (c - r[0] * 65535.0).abs()).fold(0f32, f32::max);
        assert!(levels.len() > 4000 && worst < 1.0, "{} levels, off by {worst}", levels.len());
        doc.depth = 8;
        let s = open("flat.psd", &assembly_motion_psd::write::write(&doc));
        assert_eq!(s.info().video.as_ref().unwrap().pixel_format, "RGB 8-bit");
        let f = s.video_frame(FrameRequest::full(Tick::ZERO)).unwrap();
        assert!(matches!(f.data, assembly_frame::PixelData::Rgba8(_)));
    }

    #[test]
    fn damaged_design_files_never_panic() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><circle cx="2" cy="2" r="2"/></svg>"#;
        let psd = assembly_motion_psd::write::write(&assembly_motion_psd::write::WDoc::new(2, 2));
        for b in [&svg[..], &psd[..]] {
            for cut in 0..b.len() {
                if let Some(Ok(s)) = opener("x", b[..cut].into()) {
                    let _ = s.video_frame(FrameRequest { time: Tick::ZERO, scale: 1.0 / 64.0 });
                }
            }
        }
    }
}
