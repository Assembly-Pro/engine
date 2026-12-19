//! VideoToolbox (macOS) H.264, HEVC and ProRes 422 encoding for exports
//! (`assembly_export::VideoEncoder`).
//!
//! Same FFI rules as [`crate::videotoolbox`]: every `unsafe` block has a `// SAFETY:` comment, the
//! output callback runs under `catch_unwind`, every failure is a `Result`.
//!
//! Frames are converted to Y'CbCr by the export's own BT.709 limited-range converters (the
//! software encoders' maths), copied into a `CVPixelBuffer` from the session's pool (NV12 for
//! H.264 and HEVC Main, 10-bit biplanar 4:2:0 for HEVC Main 10, 10-bit biplanar 4:2:2 for ProRes)
//! and submitted asynchronously; the output callback queues the compressed samples, which
//! [`VtEncoder::encode`] hands out in decoding order. H.264 and HEVC are encoded without frame
//! reordering (no B-frames), so decoding order is presentation order and every sample has a zero
//! composition offset. HEVC is muxed as `hvc1` (parameter sets in the `hvcC` only), the tag
//! QuickTime and Apple devices play.
//!
//! [`factory`] declines (the software encoder is used) when Export ▸ Hardware encoding is off and
//! for what this path does not take: MXF, HDR, interlaced, two-pass, non-square pixels, ProRes
//! 4444, or when VideoToolbox cannot create a session (for H.264 and HEVC: no hardware encoder; HEVC
//! then uses the pure-Rust `assembly-motion-hevcenc`).

use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

use assembly_export::{
    EncodedPacket, EncoderFrame, ExportError, ExportSettings, FieldOrder, Format, H264Pass, H264Profile, HevcProfile, Result, VideoEncoder, YuvLayout,
};
use assembly_isobmff::{AvcConfig, FourCc, HevcConfig, SampleEntry};
use assembly_time::FrameRate;
use objc2_core_foundation::{CFArray, CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMTimeFlags, CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeightOfPlane, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress, kCVImageBufferColorPrimaries_ITU_R_709_2,
    kCVImageBufferTransferFunction_ITU_R_709_2, kCVImageBufferYCbCrMatrix_ITU_R_709_2, kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperty, kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ColorPrimaries, kVTCompressionPropertyKey_DataRateLimits, kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix, kVTProfileLevel_H264_Baseline_AutoLevel,
    kVTProfileLevel_H264_High_AutoLevel, kVTProfileLevel_H264_Main_AutoLevel, kVTProfileLevel_HEVC_Main_AutoLevel, kVTProfileLevel_HEVC_Main10_AutoLevel,
    kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder, kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};

/// Source pixel formats: 8-bit 4:2:0, 10-bit 4:2:0 and 10-bit 4:2:2 biplanar, video range.
const NV12_VIDEO: u32 = u32::from_be_bytes(*b"420v");
const P010_VIDEO: u32 = u32::from_be_bytes(*b"x420");
const P210_VIDEO: u32 = u32::from_be_bytes(*b"x422");

/// Frames submitted but not yet returned before [`VtEncoder::encode`] waits for the oldest.
const MAX_IN_FLIGHT: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    H264,
    /// HEVC Main (false) or Main 10 (true).
    Hevc(bool),
    /// ProRes 422 flavour (`apch` / `apcn` / `apcs` / `apco`).
    ProRes(FourCc),
}

/// State shared with the output callback.
struct Shared {
    out: Mutex<Vec<std::result::Result<Vec<u8>, String>>>,
    /// The first sample's format description (its parameter sets make the `avcC` / `hvcC`).
    format: Mutex<Option<CFRetained<CMFormatDescription>>>,
}

/// A compression session with its callback state; dropping it completes and invalidates the
/// session before the callback state is freed.
struct Session {
    session: CFRetained<VTCompressionSession>,
    pool: CFRetained<CVPixelBufferPool>,
    shared: Box<Shared>,
}

// SAFETY: VTCompressionSession, its pixel buffer pool and the CoreMedia objects may be used from
// any thread; the encoder owning a `Session` is used by one thread at a time (`&mut self`), the
// callback state is behind mutexes.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session is valid until released; completing then invalidating it guarantees
        // no callback runs afterwards, so `shared` can be freed after this.
        unsafe {
            self.session.complete_frames(invalid_time());
            self.session.invalidate();
        }
    }
}

fn invalid_time() -> CMTime {
    CMTime { value: 0, timescale: 0, flags: CMTimeFlags(0), epoch: 0 }
}

fn time(value: i64, timescale: i64) -> CMTime {
    CMTime { value, timescale: i32::try_from(timescale).unwrap_or(i32::MAX), flags: CMTimeFlags::Valid, epoch: 0 }
}

/// The output callback. Never unwinds.
unsafe extern "C-unwind" fn output_callback(
    refcon: *mut c_void,
    _frame_refcon: *mut c_void,
    status: i32,
    _flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    if refcon.is_null() {
        return;
    }
    // SAFETY: `refcon` is the `Shared` the session was created with; the owning `Session`
    // invalidates the session (no more callbacks) before freeing it.
    let shared = unsafe { &*(refcon as *const Shared) };
    let r = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if status != 0 {
            return Err(format!("VideoToolbox encode error {status}"));
        }
        let Some(sample) = NonNull::new(sample) else {
            return Err("VideoToolbox dropped a frame".to_string());
        };
        // SAFETY: VideoToolbox passes a valid sample buffer for the duration of the callback.
        let sample = unsafe { sample.as_ref() };
        // SAFETY: a valid sample buffer; the getters return retained references.
        let (block, format) = unsafe { (sample.data_buffer(), sample.format_description()) };
        let block = block.ok_or("encoded sample without data")?;
        // SAFETY: a valid block buffer.
        let len = unsafe { block.data_length() };
        let mut data = vec![0u8; len];
        let dst = NonNull::new(data.as_mut_ptr() as *mut c_void).ok_or("empty encoded sample")?;
        // SAFETY: copies `len` bytes (the block's length) into `data`, which holds `len` bytes.
        let st = unsafe { block.copy_data_bytes(0, len, dst) };
        if st != 0 {
            return Err(format!("CMBlockBufferCopyDataBytes failed ({st})"));
        }
        let mut f = shared.format.lock().unwrap_or_else(PoisonError::into_inner);
        if f.is_none() {
            *f = format;
        }
        Ok(data)
    }));
    let r = r.unwrap_or_else(|_| Err("panic while reading an encoded frame".into()));
    shared.out.lock().unwrap_or_else(PoisonError::into_inner).push(r);
}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> std::result::Result<(), String> {
    // SAFETY: a valid session, key and value; VideoToolbox retains what it keeps.
    let st = unsafe { VTSessionSetProperty(session, key, Some(value)) };
    if st != 0 {
        return Err(format!("VTSessionSetProperty failed ({st})"));
    }
    Ok(())
}

impl Session {
    fn new(kind: Kind, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> std::result::Result<Session, String> {
        let (codec, pixel_format) = match kind {
            Kind::H264 => (u32::from_be_bytes(*b"avc1"), NV12_VIDEO),
            Kind::Hevc(false) => (u32::from_be_bytes(*b"hvc1"), NV12_VIDEO),
            Kind::Hevc(true) => (u32::from_be_bytes(*b"hvc1"), P010_VIDEO),
            Kind::ProRes(f) => (u32::from_be_bytes(f.0), P210_VIDEO),
        };
        let long_gop = matches!(kind, Kind::H264 | Kind::Hevc(_));
        // H.264 and HEVC must run on the media engine (otherwise our encoders are used: the better
        // software H.264, and for HEVC the pure-Rust one rather than Apple's software encoder);
        // ProRes uses the ProRes engine when the Mac has one, Apple's software encoder otherwise.
        // SAFETY: reading immutable framework constants.
        let (req, en) = unsafe {
            (kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder)
        };
        let spec_key = if long_gop { req } else { en };
        let spec = CFDictionary::<CFString, CFType>::from_slices(&[spec_key], &[CFBoolean::new(true).as_ref()]);
        // SAFETY: reading immutable framework constants.
        let (pf_key, w_key, h_key, io_key) =
            unsafe { (kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey) };
        let (pf, wn, hn) = (CFNumber::new_i32(pixel_format as i32), CFNumber::new_i32(w as i32), CFNumber::new_i32(h as i32));
        let io = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&[pf_key, w_key, h_key, io_key], &[pf.as_ref(), wn.as_ref(), hn.as_ref(), io.as_ref()]);
        let shared = Box::new(Shared { out: Mutex::new(Vec::new()), format: Mutex::new(None) });
        let mut out: *mut VTCompressionSession = std::ptr::null_mut();
        let (wi, hi) = (i32::try_from(w).map_err(|_| "width")?, i32::try_from(h).map_err(|_| "height")?);
        // SAFETY: every pointer is valid for the call; the refcon points into `shared`, which the
        // returned `Session` keeps alive until the session is invalidated.
        let status = unsafe {
            VTCompressionSession::create(
                None,
                wi,
                hi,
                codec,
                Some(spec.as_opaque()),
                Some(attrs.as_opaque()),
                None,
                Some(output_callback),
                &*shared as *const Shared as *mut c_void,
                NonNull::from(&mut out),
            )
        };
        let session = NonNull::new(out).filter(|_| status == 0).ok_or_else(|| format!("VTCompressionSessionCreate failed ({status})"))?;
        // SAFETY: a created session is returned retained (+1).
        let session = unsafe { CFRetained::from_raw(session) };
        // SAFETY: reading immutable framework constants.
        unsafe {
            set(&session, kVTCompressionPropertyKey_RealTime, CFBoolean::new(false).as_ref())?;
            let fps = CFNumber::new_f64(rate.num as f64 / rate.den.max(1) as f64);
            set(&session, kVTCompressionPropertyKey_ExpectedFrameRate, fps.as_ref())?;
            // the BT.709 signal the pixels are converted with (`new` declines any other), tagged
            // like our software encoders tag it; untagged, VideoToolbox guesses (BT.601 at SD)
            set(&session, kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2.as_ref())?;
            set(&session, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2.as_ref())?;
            set(&session, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2.as_ref())?;
            if long_gop {
                set(&session, kVTCompressionPropertyKey_AllowFrameReordering, CFBoolean::new(false).as_ref())?;
                let bps = CFNumber::new_i64(i64::from(s.bitrate_kbps.max(100)) * 1000);
                set(&session, kVTCompressionPropertyKey_AverageBitRate, bps.as_ref())?;
                // the VBR peak: at most max_bitrate per second of stream
                if let Some(max) = s.max_bitrate_kbps.filter(|m| *m > 0) {
                    let (bytes, secs) = (CFNumber::new_i64(i64::from(max) * 1000 / 8), CFNumber::new_f64(1.0));
                    let limits = CFArray::<CFNumber>::from_objects(&[&bytes, &secs]);
                    set(&session, kVTCompressionPropertyKey_DataRateLimits, limits.as_ref())?;
                }
                let keyint = s.keyframe_distance.filter(|k| *k > 0).unwrap_or_else(|| (rate.num as f64 / rate.den.max(1) as f64 * 2.0).round().max(1.0) as u32);
                set(&session, kVTCompressionPropertyKey_MaxKeyFrameInterval, CFNumber::new_i32(keyint.min(i32::MAX as u32) as i32).as_ref())?;
                let profile = match (kind, s.h264_profile) {
                    (Kind::Hevc(false), _) => kVTProfileLevel_HEVC_Main_AutoLevel,
                    (Kind::Hevc(true), _) => kVTProfileLevel_HEVC_Main10_AutoLevel,
                    (_, H264Profile::Baseline) => kVTProfileLevel_H264_Baseline_AutoLevel,
                    (_, H264Profile::Main) => kVTProfileLevel_H264_Main_AutoLevel,
                    (_, H264Profile::High) => kVTProfileLevel_H264_High_AutoLevel,
                };
                set(&session, kVTCompressionPropertyKey_ProfileLevel, profile.as_ref())?;
            }
        }
        // SAFETY: a valid session; the pool exists once the session has its source attributes.
        let pool = unsafe { session.pixel_buffer_pool() }.ok_or("VideoToolbox has no pixel buffer pool")?;
        Ok(Session { session, pool, shared })
    }

    fn take(&self) -> Vec<std::result::Result<Vec<u8>, String>> {
        std::mem::take(&mut *self.shared.out.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Wait until every frame up to presentation time `until` (or all, when invalid) was emitted.
    fn complete(&self, until: CMTime) -> std::result::Result<(), String> {
        // SAFETY: a valid session.
        let st = unsafe { self.session.complete_frames(until) };
        if st != 0 {
            return Err(format!("VTCompressionSessionCompleteFrames failed ({st})"));
        }
        Ok(())
    }
}

/// Unlocks a pixel buffer's base address when dropped.
struct Locked<'a>(&'a CVImageBuffer);

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: `fill` locked the buffer with the same flags; it is still alive (borrowed).
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags(0)) };
    }
}

/// Plane `i` of a locked pixel buffer as rows of `row_bytes` bytes, or an error when the plane
/// is smaller than `rows` × `row_bytes`.
fn plane_rows<'l>(
    pb: &CVImageBuffer,
    _lock: &'l mut Locked<'_>,
    i: usize,
    rows: usize,
    row_bytes: usize,
) -> std::result::Result<(&'l mut [u8], usize), String> {
    let base = CVPixelBufferGetBaseAddressOfPlane(pb, i) as *mut u8;
    let stride = CVPixelBufferGetBytesPerRowOfPlane(pb, i);
    let height = CVPixelBufferGetHeightOfPlane(pb, i);
    if base.is_null() || stride < row_bytes || height < rows {
        return Err(format!("pixel buffer plane {i} is smaller than the frame"));
    }
    let len = stride.checked_mul(height).ok_or("plane size overflows")?;
    // SAFETY: the base address is locked while `_lock` lives and the slice borrows it; CoreVideo
    // maps `bytes_per_row * height` writable bytes from each plane's base address, and nothing
    // else accesses the buffer until it is submitted.
    Ok((unsafe { std::slice::from_raw_parts_mut(base, len) }, stride))
}

/// The H.264, HEVC or ProRes 422 encoder on VideoToolbox.
pub struct VtEncoder {
    session: Session,
    kind: Kind,
    w: u32,
    h: u32,
    rate: FrameRate,
    signal: assembly_export::ColorSignal,
    sent: u64,
    returned: u64,
    y8: Vec<u8>,
    u8_: Vec<u8>,
    v8: Vec<u8>,
    y16: Vec<u16>,
    cb16: Vec<u16>,
    cr16: Vec<u16>,
}

impl VtEncoder {
    /// An encoder for `format`, or why VideoToolbox does not take it.
    pub fn new(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> std::result::Result<Self, String> {
        let kind = match format {
            _ if !s.hardware_encoding => return Err("Hardware encoding is off".into()),
            _ if s.format.is_mxf() => return Err("MXF".into()),
            _ if s.signal.is_hdr() => return Err("HDR".into()),
            _ if s.signal != assembly_export::ColorSignal::default() => return Err("a colour signal other than BT.709".into()),
            _ if s.field_order != FieldOrder::Progressive => return Err("interlaced".into()),
            Format::H264 if !matches!(s.h264_pass, H264Pass::Single) => return Err("two-pass".into()),
            Format::H264 if s.pixel_aspect.is_some_and(|(n, d)| n != d) => return Err("non-square pixels".into()),
            // VideoToolbox picks the level itself; an explicit one is our encoder's job
            Format::H264 if s.h264_level.is_some() => return Err("an explicit H.264 level".into()),
            Format::H264 => Kind::H264,
            Format::Hevc if s.pixel_aspect.is_some_and(|(n, d)| n != d) => return Err("non-square pixels".into()),
            Format::Hevc => Kind::Hevc(s.hevc_profile == HevcProfile::Main10),
            Format::ProRes => {
                let p = assembly_export::prores_profile(&s.prores_profile);
                let f = FourCc(p.fourcc());
                if !matches!(&f.0, b"apch" | b"apcn" | b"apcs" | b"apco") {
                    return Err("ProRes 4444".into());
                }
                Kind::ProRes(f)
            }
            _ => return Err(format!("{} is not encoded by VideoToolbox", format.label())),
        };
        if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) || w > 8192 || h > 8192 {
            return Err(format!("frame size {w}x{h}"));
        }
        let session = Session::new(kind, w, h, rate, s)?;
        Ok(Self {
            session,
            kind,
            w,
            h,
            rate,
            signal: s.signal,
            sent: 0,
            returned: 0,
            y8: Vec::new(),
            u8_: Vec::new(),
            v8: Vec::new(),
            y16: Vec::new(),
            cb16: Vec::new(),
            cr16: Vec::new(),
        })
    }

    /// A pool buffer holding the frame in the session's source format.
    fn pixel_buffer(&mut self, f: &EncoderFrame) -> std::result::Result<CFRetained<CVImageBuffer>, String> {
        let (w, h) = (self.w as usize, self.h as usize);
        let yuv = self.takes_yuv().and_then(|l| f.yuv.filter(|p| p.len() == l.len(w, h)));
        if (f.width, f.height) != (self.w, self.h) || (yuv.is_none() && f.rgba.len() != w * h * 4) {
            return Err(format!("frame is {}x{}, the encoder {w}x{h}", f.width, f.height));
        }
        let mut out: *mut CVImageBuffer = std::ptr::null_mut();
        // SAFETY: a valid pool; the new buffer is returned retained (+1).
        let st = unsafe { CVPixelBufferPool::create_pixel_buffer(None, &self.session.pool, NonNull::from(&mut out)) };
        let pb = NonNull::new(out).filter(|_| st == 0).ok_or_else(|| format!("CVPixelBufferPoolCreatePixelBuffer failed ({st})"))?;
        // SAFETY: created retained (+1).
        let pb = unsafe { CFRetained::from_raw(pb) };
        // SAFETY: a valid pixel buffer; unlocked by `Locked`.
        if unsafe { CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags(0)) } != 0 {
            return Err("cannot lock the pixel buffer".into());
        }
        let mut lock = Locked(&pb);
        let cw = w / 2;
        match self.kind {
            _ if let Some(p) = yuv => {
                // converted on the GPU in the buffer's own layout: copy the two planes in, row by
                // row (NV12: 1 byte a sample, 4:2:0; P210: 2 bytes, 4:2:2)
                let (bytes, chroma_rows) = if matches!(self.kind, Kind::ProRes(_)) { (2, h) } else { (1, h / 2) };
                let (src_y, src_c) = p.split_at(w * h * bytes);
                let row = w * bytes;
                let (yp, ys) = plane_rows(&pb, &mut lock, 0, h, row)?;
                for (r, src) in src_y.chunks_exact(row).enumerate() {
                    yp[r * ys..r * ys + row].copy_from_slice(src);
                }
                let (cp, cs) = plane_rows(&pb, &mut lock, 1, chroma_rows, row)?;
                for (r, src) in src_c.chunks_exact(row).enumerate() {
                    cp[r * cs..r * cs + row].copy_from_slice(src);
                }
            }
            Kind::H264 | Kind::Hevc(false) => {
                assembly_export::rgba_to_yuv420_8(f.rgba, w, h, &mut self.y8, &mut self.u8_, &mut self.v8);
                let (yp, ys) = plane_rows(&pb, &mut lock, 0, h, w)?;
                for (row, src) in self.y8.chunks_exact(w).enumerate() {
                    yp[row * ys..row * ys + w].copy_from_slice(src);
                }
                let (cp, cs) = plane_rows(&pb, &mut lock, 1, h / 2, w)?;
                for (row, (u, v)) in self.u8_.chunks_exact(cw).zip(self.v8.chunks_exact(cw)).enumerate() {
                    for (k, d) in cp[row * cs..row * cs + w].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        *d = [u[k], v[k]];
                    }
                }
            }
            Kind::Hevc(true) => {
                assembly_export::rgba_to_yuv420_10(f.rgba, w, h, &mut self.y16, &mut self.cb16, &mut self.cr16);
                // 10-bit samples in the high bits of native-endian 16-bit words
                let (yp, ys) = plane_rows(&pb, &mut lock, 0, h, w * 2)?;
                for (row, src) in self.y16.chunks_exact(w).enumerate() {
                    for (d, v) in yp[row * ys..row * ys + w * 2].as_chunks_mut::<2>().0.iter_mut().zip(src) {
                        *d = (v << 6).to_ne_bytes();
                    }
                }
                let (cp, cs) = plane_rows(&pb, &mut lock, 1, h / 2, w * 2)?;
                for (row, (u, v)) in self.cb16.chunks_exact(cw).zip(self.cr16.chunks_exact(cw)).enumerate() {
                    for (k, d) in cp[row * cs..row * cs + w * 2].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let (a, b) = ((u[k] << 6).to_ne_bytes(), (v[k] << 6).to_ne_bytes());
                        *d = [a[0], a[1], b[0], b[1]];
                    }
                }
            }
            Kind::ProRes(_) => {
                self.y16.resize(w * h, 0);
                self.cb16.resize(cw * h, 0);
                self.cr16.resize(cw * h, 0);
                assembly_export::rgba_to_yuv422_10(f.rgba, w, h, &mut self.y16, &mut self.cb16, &mut self.cr16);
                // 10-bit samples in the high bits of native-endian 16-bit words
                let (yp, ys) = plane_rows(&pb, &mut lock, 0, h, w * 2)?;
                for (row, src) in self.y16.chunks_exact(w).enumerate() {
                    for (d, v) in yp[row * ys..row * ys + w * 2].as_chunks_mut::<2>().0.iter_mut().zip(src) {
                        *d = (v << 6).to_ne_bytes();
                    }
                }
                let (cp, cs) = plane_rows(&pb, &mut lock, 1, h, w * 2)?;
                for (row, (u, v)) in self.cb16.chunks_exact(cw).zip(self.cr16.chunks_exact(cw)).enumerate() {
                    for (k, d) in cp[row * cs..row * cs + w * 2].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let (a, b) = ((u[k] << 6).to_ne_bytes(), (v[k] << 6).to_ne_bytes());
                        *d = [a[0], a[1], b[0], b[1]];
                    }
                }
            }
        }
        drop(lock);
        Ok(pb)
    }

    fn packets(&mut self) -> Result<Vec<EncodedPacket>> {
        let mut out = Vec::new();
        for r in self.session.take() {
            let data = r.map_err(ExportError::Encode)?;
            let key = match self.kind {
                Kind::H264 => has_idr(&data),
                Kind::Hevc(_) => has_irap(&data),
                Kind::ProRes(_) => true,
            };
            self.returned += 1;
            out.push(EncodedPacket { data, key, duration: self.rate.den as u32, composition_offset: 0 });
        }
        Ok(out)
    }

    fn frame_time(&self, index: u64) -> CMTime {
        time(index as i64 * self.rate.den, self.rate.num)
    }
}

/// Whether a length-prefixed (4-byte) H.264 sample holds an IDR slice.
fn has_idr(sample: &[u8]) -> bool {
    let mut i = 0usize;
    while let Some(len) = sample.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize) {
        if sample.get(i + 4).is_some_and(|h| h & 0x1f == 5) {
            return true;
        }
        i = i.saturating_add(4).saturating_add(len);
    }
    false
}

/// Whether a length-prefixed (4-byte) HEVC sample holds an IRAP picture (NAL types 16..=23).
fn has_irap(sample: &[u8]) -> bool {
    let mut i = 0usize;
    while let Some(len) = sample.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize) {
        if sample.get(i + 4).is_some_and(|h| (16..=23).contains(&((h >> 1) & 0x3f))) {
            return true;
        }
        i = i.saturating_add(4).saturating_add(len);
    }
    false
}

impl VideoEncoder for VtEncoder {
    fn sample_entry(&self) -> SampleEntry {
        let mut e = match self.kind {
            Kind::ProRes(f) => {
                let mut e = SampleEntry::prores(f, self.w as u16, self.h as u16);
                if let Some(v) = e.video.as_mut() {
                    v.depth = 24;
                }
                e
            }
            Kind::H264 | Kind::Hevc(_) => {
                // the parameter sets arrive with the first encoded frame
                if self.session.shared.format.lock().unwrap_or_else(PoisonError::into_inner).is_none() {
                    let _ = self.session.complete(invalid_time());
                }
                let fd = self.session.shared.format.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Kind::Hevc(_) = self.kind {
                    let cfg = fd.and_then(|fd| hevc_config(&fd)).unwrap_or_default();
                    SampleEntry::hevc(cfg, self.w as u16, self.h as u16)
                } else {
                    let (sps, pps) = fd.map(|fd| h264_parameter_sets(&fd)).unwrap_or_default();
                    SampleEntry::avc(AvcConfig::new(sps, pps, 4), self.w as u16, self.h as u16)
                }
            }
        };
        self.signal.apply_to(&mut e, matches!(self.kind, Kind::ProRes(_)));
        e
    }
    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }
    fn takes_yuv(&self) -> Option<YuvLayout> {
        // the GPU writes little-endian words; CoreVideo's 16-bit planes are native-endian
        match self.kind {
            Kind::H264 | Kind::Hevc(false) => Some(YuvLayout::Nv12),
            Kind::ProRes(_) if cfg!(target_endian = "little") => Some(YuvLayout::P210),
            _ => None,
        }
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        let pb = self.pixel_buffer(f).map_err(ExportError::Encode)?;
        let (pts, dur) = (self.frame_time(self.sent), time(self.rate.den, self.rate.num));
        // SAFETY: a valid session and pixel buffer (VideoToolbox retains it while it needs it).
        let st = unsafe { self.session.session.encode_frame(&pb, pts, dur, None, std::ptr::null_mut(), std::ptr::null_mut()) };
        if st != 0 {
            return Err(ExportError::Encode(format!("VTCompressionSessionEncodeFrame failed ({st})")));
        }
        self.sent += 1;
        if self.sent - self.returned > MAX_IN_FLIGHT {
            // bounded memory: wait for the oldest frames
            let until = self.frame_time(self.sent - MAX_IN_FLIGHT / 2);
            self.session.complete(until).map_err(ExportError::Encode)?;
        }
        self.packets()
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        self.session.complete(invalid_time()).map_err(ExportError::Encode)?;
        let p = self.packets()?;
        if self.returned != self.sent {
            return Err(ExportError::Encode(format!("VideoToolbox returned {} of {} frames", self.returned, self.sent)));
        }
        Ok(p)
    }
}

/// The `hvcC` record VideoToolbox attached to an HEVC format description (its sample description
/// extension atoms).
fn hevc_config(fd: &CMFormatDescription) -> Option<HevcConfig> {
    // SAFETY: a valid format description and an immutable framework constant; the value is retained.
    let atoms = unsafe { fd.extension(kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms) }?;
    let atoms = atoms.downcast::<CFDictionary>().ok()?;
    // SAFETY: the atoms dictionary maps atom names (CFString) to CF values (CFData or arrays of it).
    let atoms = unsafe { atoms.cast_unchecked::<CFString, CFType>() };
    let hvcc = atoms.get(&CFString::from_static_str("hvcC"))?.downcast::<CFData>().ok()?;
    HevcConfig::parse(&hvcc.to_vec()).ok()
}

/// The SPS and PPS of an H.264 format description.
fn h264_parameter_sets(fd: &CMFormatDescription) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let (mut sps, mut pps) = (Vec::new(), Vec::new());
    let mut count = 0usize;
    // SAFETY: a valid format description; only the count is written.
    let st = unsafe { CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, 0, std::ptr::null_mut(), std::ptr::null_mut(), &mut count, std::ptr::null_mut()) };
    if st != 0 {
        return (sps, pps);
    }
    for i in 0..count.min(64) {
        let (mut p, mut n) = (std::ptr::null::<u8>(), 0usize);
        // SAFETY: a valid format description and index below the count; the returned pointer
        // stays valid while `fd` lives and is copied at once.
        let st = unsafe { CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, i, &mut p, &mut n, std::ptr::null_mut(), std::ptr::null_mut()) };
        if st != 0 || p.is_null() || n == 0 {
            continue;
        }
        // SAFETY: CoreMedia returned `n` readable bytes at `p`.
        let bytes = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
        match bytes.first().map(|b| b & 0x1f) {
            Some(7) => sps.push(bytes),
            Some(8) => pps.push(bytes),
            _ => {}
        }
    }
    (sps, pps)
}

/// The export encoder factory: a [`VtEncoder`] for H.264, HEVC and ProRes 422 exports VideoToolbox
/// takes, `None` (our software encoder) otherwise.
pub fn factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    if !matches!(format, Format::H264 | Format::Hevc | Format::ProRes) || !s.hardware_encoding {
        return None;
    }
    match VtEncoder::new(format, w, h, rate, s) {
        Ok(e) => Some(Ok(Box::new(e))),
        Err(why) => {
            log::info!("hardware encoding declined for {}: {why}", format.label());
            None
        }
    }
}
