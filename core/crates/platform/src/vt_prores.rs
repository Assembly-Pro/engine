//! VideoToolbox (macOS) ProRes 422 decoding (Proxy / LT / 422 / HQ) on the Mac's ProRes engine.
//!
//! Hardware is required, as for the other VideoToolbox decoders (docs/adr/0001-platform-ffi.md):
//! a Mac without a ProRes engine keeps Assembly Pro Engine's own decoder (`assembly-prores`). ProRes 4444
//! (alpha, 12-bit) and interlaced frames stay in software too.
//!
//! Every ProRes frame is intra, so the decoder is synchronous (one sample in, its picture out)
//! and reports [`VideoDecoder::intra_only`]: the GOP cache decodes frames of one source in
//! parallel with several instances, and a seek is one frame decode. Pictures come out as the
//! software decoder's (planar 10-bit 4:2:2, the frame header's matrix and transfer, samples clipped
//! to 4-1019 as ours are) but not bit-exact: Apple's inverse DCT rounds differently, ±1 code
//! (`tests/vt_prores.rs`).
//!
//! A sample VideoToolbox cannot decode (a lost session, a frame the header check declines)
//! switches the instance to the software decoder for good; nothing needs replaying, every frame
//! being independent.

use std::ptr::NonNull;

use assembly_codecs::{CodecError, DecodedFrame, Result, VideoDecoder};
use assembly_frame::Chroma;
use assembly_isobmff::{CodecConfig, SampleEntry};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMFormatDescription, CMVideoFormatDescriptionCreate};

use crate::videotoolbox::{Layout, Output, P210_VIDEO, Session};

/// The ProRes 422 flavours VideoToolbox decodes here.
const FLAVOURS: [&[u8; 4]; 4] = [b"apco", b"apcs", b"apcn", b"apch"];

/// Whether the Mac has a ProRes hardware decoder for `fourcc`.
pub fn hardware_available(fourcc: &[u8; 4]) -> bool {
    // SAFETY: a pure query with no pointer arguments.
    unsafe { objc2_video_toolbox::VTIsHardwareDecodeSupported(u32::from_be_bytes(*fourcc)) }
}

/// A `CMVideoFormatDescription` for a ProRes flavour (no extensions: frames carry their own header).
fn format_description(fourcc: &[u8; 4], w: u32, h: u32) -> std::result::Result<CFRetained<CMFormatDescription>, String> {
    let (w, h) = (i32::try_from(w).map_err(|_| "picture too wide")?, i32::try_from(h).map_err(|_| "picture too tall")?);
    let mut out: *const CMFormatDescription = std::ptr::null();
    // SAFETY: no extensions; `out` is a valid pointer for the result.
    let status = unsafe { CMVideoFormatDescriptionCreate(None, u32::from_be_bytes(*fourcc), w, h, None, NonNull::from(&mut out)) };
    let fd = NonNull::new(out as *mut CMFormatDescription).filter(|_| status == 0).ok_or_else(|| format!("no ProRes format description ({status})"))?;
    // SAFETY: a "Create" function returns the description retained (+1); `CFRetained` takes it over.
    Ok(unsafe { CFRetained::from_raw(fd) })
}

/// The ProRes decoder on VideoToolbox, with the software decoder as its fallback.
pub struct VtProResDecoder {
    entry: SampleEntry,
    size: (u32, u32),
    session: Option<Session>,
    sw: Option<Box<dyn VideoDecoder>>,
}

impl VtProResDecoder {
    /// A decoder for a ProRes 422 sample entry, or why VideoToolbox does not take it.
    pub fn new(entry: &SampleEntry) -> std::result::Result<Self, String> {
        let CodecConfig::ProRes { fourcc } = &entry.codec else { return Err("not ProRes".into()) };
        let fourcc = &fourcc.0;
        if !FLAVOURS.contains(&fourcc) {
            return Err("ProRes 4444 (alpha, 12-bit) stays in software".into());
        }
        if !hardware_available(fourcc) {
            return Err("no ProRes hardware decoder".into());
        }
        let v = entry.video.as_ref().ok_or("no picture size")?;
        let (w, h) = (u32::from(v.width), u32::from(v.height));
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Err(format!("picture size {w}x{h}"));
        }
        let layout = Layout {
            pixel_format: P210_VIDEO,
            coded: (w, h),
            crop: (0, 0, w, h),
            chroma: Chroma::C422,
            bits: 10,
            color: assembly_color::ColorInfo::REC709,
            par: (1, 1),
            // ProRes stays on the copy path: its planes are clipped to 4-1019 below (zero-copy
            // pictures would carry VideoToolbox's 0-3 / 1020-1023 codes to the GPU)
            zero_copy: false,
        };
        let session = Session::with_format(format_description(fourcc, w, h)?, layout, true)?;
        Ok(Self { entry: entry.clone(), size: (w, h), session: Some(session), sw: None })
    }

    /// Whether VideoToolbox still decodes (false once it fell back to software).
    pub fn is_hardware(&self) -> bool {
        self.session.is_some()
    }

    /// Decode `sample` on VideoToolbox, colouring the picture as the software decoder does.
    fn decode_vt(&self, sample: &[u8], pts: i64) -> std::result::Result<DecodedFrame, String> {
        let session = self.session.as_ref().ok_or("no session")?;
        let (hdr, ..) = assembly_prores::header::FrameHeader::parse(sample).map_err(|e| e.to_string())?;
        if (u32::from(hdr.width), u32::from(hdr.height)) != self.size
            || hdr.chroma != assembly_prores::ChromaFormat::Yuv422
            || hdr.interlace != assembly_prores::Interlace::Progressive
            || hdr.alpha != assembly_prores::AlphaType::None
        {
            return Err("frame header outside what this session decodes".into());
        }
        session.submit(sample, pts)?;
        session.wait();
        let mut out = None;
        for o in session.take() {
            match o {
                Output::Frame(f) if f.pts == pts => out = Some(f),
                Output::Frame(_) => {}
                Output::Failed(e) => return Err(e),
            }
        }
        let mut f = out.ok_or("VideoToolbox returned no picture")?;
        // as `assembly_codecs::video::ProResDecoder`: BT.709 with the header's matrix / transfer
        let mut color = assembly_color::ColorInfo::REC709;
        if let Some(m) = assembly_color::Matrix::from_code(hdr.color.matrix) {
            color.matrix = m;
        }
        if let Some(t) = assembly_color::Transfer::from_code(hdr.color.transfer) {
            color.transfer = t;
        }
        f.frame.color = color;
        // VideoToolbox keeps the SDI-reserved codes 0-3 and 1020-1023 that ours clips away
        if let assembly_frame::PixelData::Yuv16 { planes, .. } = &mut f.frame.data {
            for p in planes.iter_mut() {
                for v in std::sync::Arc::make_mut(p).iter_mut() {
                    *v = (*v).clamp(4, 1019);
                }
            }
        }
        Ok(f)
    }
}

impl VideoDecoder for VtProResDecoder {
    fn decode(&mut self, sample: &[u8], pts: i64) -> Result<Vec<DecodedFrame>> {
        if self.session.is_some() {
            match self.decode_vt(sample, pts) {
                Ok(f) => {
                    assembly_codecs::hw::note_hw_frames(1);
                    return Ok(vec![f]);
                }
                Err(e) => {
                    log::warn!("VideoToolbox ProRes: {e}; continuing with the software decoder");
                    assembly_codecs::hw::note_hw_fallback();
                    self.session = None;
                }
            }
        }
        if self.sw.is_none() {
            self.sw = Some(assembly_codecs::software_video_decoder(&self.entry)?);
        }
        let sw = self.sw.as_mut().ok_or_else(|| CodecError::Decode("no ProRes decoder".into()))?;
        sw.decode(sample, pts)
    }

    fn flush(&mut self) -> Vec<DecodedFrame> {
        Vec::new()
    }

    fn reset(&mut self) {}

    fn name(&self) -> &str {
        if self.session.is_some() { "VideoToolbox ProRes" } else { "Assembly Pro ProRes" }
    }

    fn intra_only(&self) -> bool {
        true
    }

    /// Within a code of `assembly-prores` while VideoToolbox decodes; exact once it has switched
    /// to the software decoder.
    fn exact(&self) -> bool {
        self.session.is_none()
    }
}
