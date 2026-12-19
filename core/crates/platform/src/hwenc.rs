//! Logic of the Windows hardware encoder ([`crate::mf_encode`]) that needs no OS: safe code,
//! compiled on every target, so it is unit-tested on every machine (the Media Foundation calls
//! themselves can only run on Windows).
//!
//! - the environment opt-in switches (`APPA_WINDOWS_HW_DECODE=1`, `APPA_WINDOWS_HW_ENCODE=1`,
//!   [`switch_on`]; off until the Windows checklist passes on real hardware);
//! - which exports the hardware path takes and with what settings ([`plan`]; the same declines as
//!   VideoToolbox's `VtEncoder::new`, and the same bitrate / peak / keyframe distance / profile);
//! - Annex B output to length-prefixed samples with the parameter sets taken out ([`to_sample`]),
//!   and the `avcC` / `hvcC` records built from them ([`avc_config`], [`hevc_config`]);
//! - our planar Y'CbCr packed into NV12 / P010 input buffers ([`pack_nv12`], [`pack_p010`]);
//! - the fallback rule ([`FallbackEncoder`]): a hardware encoder that fails before it took a
//!   frame is replaced by Assembly Pro Engine's own encoder without the export noticing; one that fails
//!   later stops the export with the reason and turns hardware encoding off for the rest of the
//!   process ([`hardware_encoder_failed`]), so the next export uses the software encoder.

// Used by the Windows encoder only; the tests exercise it everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};

use assembly_export::{
    EncodedPacket, EncoderFrame, ExportError, ExportSettings, FieldOrder, Format, H264Pass, H264Profile, HevcProfile, Result, VideoEncoder, YuvLayout,
};
use assembly_isobmff::{AvcConfig, HevcConfig, HevcNalArray, SampleEntry};
use assembly_time::FrameRate;

/// Whether an environment opt-in switch is on: only when set to `1`, `on`, `true` or `yes` (any
/// case, surrounding spaces ignored). Unset is off: the Windows hardware paths stay opt-in until
/// the checklist (docs/perf-lanes/windows.md) passes on a real PC.
pub(crate) fn switch_on(value: Option<&str>) -> bool {
    value.map(|v| v.trim().to_ascii_lowercase()).is_some_and(|v| matches!(v.as_str(), "1" | "on" | "true" | "yes"))
}

/// What the hardware encoder writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EncKind {
    H264,
    /// HEVC Main (false) or Main 10 (true).
    Hevc {
        ten_bit: bool,
    },
}

/// Rate control, as Media Foundation names it (`eAVEncCommonRateControlMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RateMode {
    /// `eAVEncCommonRateControlMode_CBR` (0).
    Cbr,
    /// `eAVEncCommonRateControlMode_PeakConstrainedVBR` (1): average bitrate with a peak.
    PeakVbr,
}

impl RateMode {
    pub fn codecapi_value(self) -> u32 {
        match self {
            RateMode::Cbr => 0,
            RateMode::PeakVbr => 1,
        }
    }
}

/// Everything the hardware encoder is set up with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EncodePlan {
    pub kind: EncKind,
    pub width: u32,
    pub height: u32,
    pub rate: FrameRate,
    pub rate_mode: RateMode,
    /// Average (`CODECAPI_AVEncCommonMeanBitRate`, `MF_MT_AVG_BITRATE`) and peak
    /// (`CODECAPI_AVEncCommonMaxBitRate`) bitrate, bits per second.
    pub bitrate: u32,
    pub max_bitrate: u32,
    /// Frames between keyframes (`CODECAPI_AVEncMPVGOPSize`).
    pub gop: u32,
    /// `MF_MT_MPEG2_PROFILE`: `eAVEncH264VProfile` (Baseline 66, Main 77, High 100) or
    /// `eAVEncH265VProfile` (Main 1, Main 10 2).
    pub profile: u32,
}

impl EncodePlan {
    pub fn ten_bit(&self) -> bool {
        matches!(self.kind, EncKind::Hevc { ten_bit: true })
    }

    /// Bytes of one packed input picture (NV12: 1.5 bytes a pixel; P010: 3).
    pub fn input_len(&self) -> usize {
        let px = self.width as usize * self.height as usize;
        if self.ten_bit() { px * 3 } else { px * 3 / 2 }
    }

    /// Row stride of the packed input (`MF_MT_DEFAULT_STRIDE`).
    pub fn input_stride(&self) -> u32 {
        if self.ten_bit() { self.width * 2 } else { self.width }
    }
}

/// The plan for an export, or why the hardware path does not take it (the factory then declines
/// and Assembly Pro Engine's own encoder writes the file). The declines are VideoToolbox's.
pub(crate) fn plan(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> std::result::Result<EncodePlan, String> {
    let kind = match format {
        _ if !s.hardware_encoding => return Err("Hardware encoding is off".into()),
        _ if s.format.is_mxf() => return Err("MXF".into()),
        _ if s.signal.is_hdr() => return Err("HDR".into()),
        _ if s.signal != assembly_export::ColorSignal::default() => return Err("a colour signal other than BT.709".into()),
        _ if s.field_order != FieldOrder::Progressive => return Err("interlaced".into()),
        _ if s.pixel_aspect.is_some_and(|(n, d)| n != d) => return Err("non-square pixels".into()),
        Format::H264 if !matches!(s.h264_pass, H264Pass::Single) => return Err("two-pass".into()),
        Format::H264 if s.h264_level.is_some() => return Err("an explicit H.264 level".into()),
        Format::H264 => EncKind::H264,
        Format::Hevc => EncKind::Hevc { ten_bit: s.hevc_profile == HevcProfile::Main10 },
        _ => return Err(format!("{} is not encoded by Media Foundation", format.label())),
    };
    if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) || w > 8192 || h > 8192 {
        return Err(format!("frame size {w}x{h}"));
    }
    if rate.num <= 0 || rate.den <= 0 || rate.num > i64::from(u32::MAX) || rate.den > i64::from(u32::MAX) {
        return Err(format!("frame rate {}/{}", rate.num, rate.den));
    }
    let kbps = s.bitrate_kbps.max(100);
    let (rate_mode, max_kbps) = match s.bitrate_mode {
        assembly_export::BitrateMode::Cbr => (RateMode::Cbr, kbps),
        _ => (RateMode::PeakVbr, s.max_bitrate_kbps.filter(|m| *m >= kbps).unwrap_or_else(|| kbps.saturating_add(kbps / 2))),
    };
    let gop = s.keyframe_distance.filter(|k| *k > 0).unwrap_or_else(|| (rate.num as f64 / rate.den as f64 * 2.0).round().max(1.0) as u32);
    let profile = match (kind, s.h264_profile) {
        (EncKind::Hevc { ten_bit: false }, _) => 1,
        (EncKind::Hevc { ten_bit: true }, _) => 2,
        (_, H264Profile::Baseline) => 66,
        (_, H264Profile::Main) => 77,
        (_, H264Profile::High) => 100,
    };
    Ok(EncodePlan { kind, width: w, height: h, rate, rate_mode, bitrate: kbps.saturating_mul(1000), max_bitrate: max_kbps.saturating_mul(1000), gop, profile })
}

/// Presentation time of frame `index` in Media Foundation's 100 ns units.
pub(crate) fn frame_time_100ns(index: u64, rate: FrameRate) -> i64 {
    let t = i128::from(index) * 10_000_000 * i128::from(rate.den) / i128::from(rate.num.max(1));
    i64::try_from(t).unwrap_or(i64::MAX)
}

/// `MF_MT_FRAME_SIZE` / `MF_MT_FRAME_RATE` / `MF_MT_PIXEL_ASPECT_RATIO` packing: high 32 bits,
/// low 32 bits.
pub(crate) fn pack_pair(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

/// The NAL units of an Annex B byte stream (3- or 4-byte start codes; bytes before the first
/// start code and trailing zero bytes of each unit are left out).
pub(crate) fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(data.len(), |&n| n - 3);
        let mut nal = &data[s..end.max(s)];
        while let [rest @ .., 0] = nal {
            nal = rest;
        }
        if !nal.is_empty() {
            out.push(nal);
        }
    }
    out
}

/// NAL unit type of an H.264 (5 bits) or HEVC (6 bits) unit.
fn nal_type(kind: EncKind, nal: &[u8]) -> u8 {
    let b = nal.first().copied().unwrap_or(0);
    match kind {
        EncKind::H264 => b & 0x1f,
        EncKind::Hevc { .. } => (b >> 1) & 0x3f,
    }
}

/// The parameter sets the encoder wrote (first seen; they must not change within an export).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParamSets {
    pub vps: Vec<Vec<u8>>,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

impl ParamSets {
    /// Whether every set the format needs is known.
    pub fn complete(&self, kind: EncKind) -> bool {
        !self.sps.is_empty() && !self.pps.is_empty() && (kind == EncKind::H264 || !self.vps.is_empty())
    }

    /// Record one parameter set NAL unit; a different one of the same kind after the first (the
    /// encoder changed its stream mid-export) is an error, since the `avcC` / `hvcC` is written once.
    fn record(list: &mut Vec<Vec<u8>>, nal: &[u8], what: &str) -> std::result::Result<(), String> {
        if list.iter().any(|p| p == nal) {
            return Ok(());
        }
        if !list.is_empty() {
            return Err(format!("the hardware encoder changed its {what} mid-stream"));
        }
        list.push(nal.to_vec());
        Ok(())
    }
}

/// One encoder output (Annex B) as a sample with 4-byte length prefixes and whether it is a
/// keyframe (H.264 IDR, HEVC IRAP). Parameter sets go into `params` (they are muxed out of band:
/// `avc1` / `hvc1`), access unit delimiters are dropped. An output without any picture data is an
/// empty sample.
pub(crate) fn to_sample(kind: EncKind, annex_b: &[u8], params: &mut ParamSets) -> std::result::Result<(Vec<u8>, bool), String> {
    let mut out = Vec::with_capacity(annex_b.len() + 16);
    let mut key = false;
    for nal in nal_units(annex_b) {
        let t = nal_type(kind, nal);
        match (kind, t) {
            (EncKind::H264, 7) | (EncKind::Hevc { .. }, 33) => ParamSets::record(&mut params.sps, nal, "SPS")?,
            (EncKind::H264, 8) | (EncKind::Hevc { .. }, 34) => ParamSets::record(&mut params.pps, nal, "PPS")?,
            (EncKind::Hevc { .. }, 32) => ParamSets::record(&mut params.vps, nal, "VPS")?,
            (EncKind::H264, 9) | (EncKind::Hevc { .. }, 35) => {}
            _ => {
                let len = u32::try_from(nal.len()).map_err(|_| "NAL unit too large")?;
                key |= match kind {
                    EncKind::H264 => t == 5,
                    EncKind::Hevc { .. } => (16..=23).contains(&t),
                };
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(nal);
            }
        }
    }
    Ok((out, key))
}

/// The `avcC` for the parameter sets (4-byte NAL lengths), or `None` when they are not known yet.
pub(crate) fn avc_config(p: &ParamSets) -> Option<AvcConfig> {
    p.complete(EncKind::H264).then(|| AvcConfig::new(p.sps.clone(), p.pps.clone(), 4))
}

/// An RBSP (emulation prevention bytes removed) of the first `max` bytes of a NAL unit payload.
fn rbsp(payload: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max);
    let mut zeros = 0;
    for &b in payload {
        if out.len() >= max {
            break;
        }
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// The `hvcC` for the parameter sets: profile, tier, level and constraint flags read from the
/// SPS's `profile_tier_level` (byte aligned right after its first byte), 4:2:0, 8 or 10 bits,
/// 4-byte NAL lengths. `None` when the sets are not known yet or the SPS is too short.
pub(crate) fn hevc_config(p: &ParamSets, ten_bit: bool) -> Option<HevcConfig> {
    if !p.complete(EncKind::Hevc { ten_bit }) {
        return None;
    }
    let sps = p.sps.first()?;
    // 2-byte NAL header, then: vps id (4) | max_sub_layers_minus1 (3) | temporal_id_nesting (1),
    // then general_profile_space (2) tier (1) profile_idc (5), 32 compatibility flags, 48
    // constraint flags, general_level_idc
    let r = rbsp(sps.get(2..)?, 13);
    if r.len() < 13 {
        return None;
    }
    let depth = if ten_bit { 10 } else { 8 };
    let arrays = [(32u8, &p.vps), (33, &p.sps), (34, &p.pps)]
        .into_iter()
        .map(|(nal_type, nalus)| HevcNalArray { completeness: true, nal_type, nalus: nalus.clone() })
        .collect();
    Some(HevcConfig {
        general_profile_space: r[1] >> 6,
        general_tier_flag: r[1] & 0x20 != 0,
        general_profile_idc: r[1] & 0x1f,
        general_profile_compatibility_flags: u32::from_be_bytes([r[2], r[3], r[4], r[5]]),
        general_constraint_indicator_flags: r[6..12].iter().fold(0u64, |a, &b| (a << 8) | u64::from(b)),
        general_level_idc: r[12],
        min_spatial_segmentation_idc: 0,
        parallelism_type: 0,
        chroma_format_idc: 1,
        bit_depth_luma: depth,
        bit_depth_chroma: depth,
        avg_frame_rate: 0,
        constant_frame_rate: 0,
        num_temporal_layers: ((r[0] >> 1) & 7) + 1,
        temporal_id_nested: r[0] & 1 != 0,
        length_size: 4,
        arrays,
    })
}

/// The sample entry of a hardware H.264 / HEVC stream (an empty record while the parameter sets
/// are unknown).
pub(crate) fn sample_entry(kind: EncKind, p: &ParamSets, w: u32, h: u32) -> SampleEntry {
    match kind {
        EncKind::H264 => SampleEntry::avc(avc_config(p).unwrap_or_default(), w as u16, h as u16),
        EncKind::Hevc { ten_bit } => SampleEntry::hevc(hevc_config(p, ten_bit).unwrap_or_default(), w as u16, h as u16),
    }
}

/// Pack planar 8-bit 4:2:0 (`w`×`h` luma, `w/2`×`h/2` Cb and Cr) as NV12 into `out` (stride `w`):
/// the luma plane, then interleaved Cb Cr rows. `w` and `h` are even.
pub(crate) fn pack_nv12(y: &[u8], u: &[u8], v: &[u8], w: usize, h: usize, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(w * h * 3 / 2);
    out.extend_from_slice(&y[..(w * h).min(y.len())]);
    for (cb, cr) in u.iter().zip(v).take(w / 2 * (h / 2)) {
        out.extend_from_slice(&[*cb, *cr]);
    }
}

/// Pack planar 10-bit 4:2:0 as P010 into `out` (stride `2w` bytes): each sample in the high 10
/// bits of a little-endian 16-bit word; the luma plane, then interleaved Cb Cr rows.
pub(crate) fn pack_p010(y: &[u16], u: &[u16], v: &[u16], w: usize, h: usize, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(w * h * 3);
    for s in y.iter().take(w * h) {
        out.extend_from_slice(&(s << 6).to_le_bytes());
    }
    for (cb, cr) in u.iter().zip(v).take(w / 2 * (h / 2)) {
        out.extend_from_slice(&(cb << 6).to_le_bytes());
        out.extend_from_slice(&(cr << 6).to_le_bytes());
    }
}

/// Set once a hardware encoder failed after it had taken frames: the factory declines from then
/// on (this process), so the next export uses Assembly Pro Engine's own encoder.
static HW_ENCODER_FAILED: AtomicBool = AtomicBool::new(false);

/// Whether a hardware encoder failed mid-export in this process (see [`FallbackEncoder`]).
pub fn hardware_encoder_failed() -> bool {
    HW_ENCODER_FAILED.load(Ordering::Relaxed)
}

/// Builds the software encoder a [`FallbackEncoder`] switches to.
pub(crate) type SoftwareMaker = Box<dyn FnOnce() -> Result<Box<dyn VideoEncoder>> + Send>;

/// A hardware encoder with Assembly Pro Engine's own encoder behind it.
///
/// - The hardware encoder fails on the first frame (or its flush fails before it took any frame):
///   the software encoder is made and gets that frame, so the export carries on, entirely in
///   software (nothing was muxed yet: the container is opened after the first frames).
/// - It fails after it took frames: those frames' packets are already muxed with its parameter
///   sets, so switching would make a broken file. The export stops with the reason, and hardware
///   encoding is off for the rest of the process ([`hardware_encoder_failed`]): the next export is
///   in software.
///
/// Frames always arrive as RGBA ([`VideoEncoder::takes_yuv`] is `None`), so the software encoder
/// can take any frame the hardware one was given.
pub(crate) struct FallbackEncoder {
    hw: Option<Box<dyn VideoEncoder>>,
    sw: Option<Box<dyn VideoEncoder>>,
    make_sw: Option<SoftwareMaker>,
    /// The hardware encoder took a frame.
    took: bool,
    label: &'static str,
}

impl FallbackEncoder {
    pub fn new(hw: Box<dyn VideoEncoder>, make_sw: SoftwareMaker, label: &'static str) -> Self {
        Self { hw: Some(hw), sw: None, make_sw: Some(make_sw), took: false, label }
    }

    /// Whether frames still go to the hardware encoder.
    #[cfg(test)]
    pub fn is_hardware(&self) -> bool {
        self.hw.is_some()
    }

    fn active(&self) -> Option<&dyn VideoEncoder> {
        self.hw.as_deref().or(self.sw.as_deref())
    }

    /// Switch to the software encoder (the hardware one failed before taking a frame).
    fn switch_to_software(&mut self, why: &ExportError) -> Result<&mut Box<dyn VideoEncoder>> {
        log::warn!("{}: hardware encoder failed on the first frame ({why}); encoding in software", self.label);
        self.hw = None;
        if self.sw.is_none() {
            let make = self.make_sw.take().ok_or_else(|| ExportError::Encode("internal: no software encoder".into()))?;
            self.sw = Some(make()?);
        }
        self.sw.as_mut().ok_or_else(|| ExportError::Encode("internal: no software encoder".into()))
    }

    /// The hardware encoder failed after taking frames.
    fn stop(&mut self, why: ExportError) -> ExportError {
        HW_ENCODER_FAILED.store(true, Ordering::Relaxed);
        log::error!("{}: hardware encoder failed mid-export ({why}); hardware encoding is off until the app restarts", self.label);
        self.hw = None;
        ExportError::Encode(format!("the hardware encoder failed ({why}); export again: Assembly Pro Engine's own encoder will be used"))
    }
}

impl VideoEncoder for FallbackEncoder {
    fn sample_entry(&self) -> SampleEntry {
        self.active().map(|e| e.sample_entry()).unwrap_or_else(|| SampleEntry::avc(AvcConfig::default(), 0, 0))
    }
    fn timescale(&self) -> u32 {
        self.active().map_or(1, |e| e.timescale())
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        if let Some(hw) = self.hw.as_mut() {
            match hw.encode(f) {
                Ok(p) => {
                    self.took = true;
                    return Ok(p);
                }
                Err(e) if !self.took => return self.switch_to_software(&e)?.encode(f),
                Err(e) => return Err(self.stop(e)),
            }
        }
        match self.sw.as_mut() {
            Some(sw) => sw.encode(f),
            None => Err(ExportError::Encode("the hardware encoder failed earlier in this export".into())),
        }
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        if let Some(hw) = self.hw.as_mut() {
            match hw.flush() {
                Ok(p) => return Ok(p),
                Err(e) if !self.took => {
                    log::warn!("{}: hardware encoder failed to flush before any frame ({e})", self.label);
                    self.hw = None;
                    return Ok(Vec::new());
                }
                Err(e) => return Err(self.stop(e)),
            }
        }
        match self.sw.as_mut() {
            Some(sw) => sw.flush(),
            None => Ok(Vec::new()),
        }
    }
    fn takes_yuv(&self) -> Option<YuvLayout> {
        None
    }
    fn media_start(&self) -> Option<i64> {
        self.active().and_then(|e| e.media_start())
    }
}

/// Frames of the hardware encoder self-test ([`self_test`]).
const SELF_TEST_FRAMES: u64 = 6;

/// Minimum luma and chroma PSNR (10-bit scale) of the self-test. A working encoder at any export
/// bitrate is far above it on the smooth test pattern; the failures it is there for (wrong chroma
/// offset or stride, swapped planes, stale or blank pictures) are far below.
const SELF_TEST_MIN_DB: f64 = 30.0;

/// Self-test results of this process, by (what, width, height): true = passed.
static SELF_TESTS: std::sync::Mutex<Vec<((EncKind, u32, u32), bool)>> = std::sync::Mutex::new(Vec::new());

/// The self-test test pattern, frame `i` as straight sRGB RGBA8: smooth gradients with a block
/// moving 8 pixels a frame (easy to encode at any bitrate, different in every plane).
fn self_test_picture(i: u64, w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w.max(1), h.max(1));
    let block = (w / 6).max(2);
    let bx = (i as u32).saturating_mul(8) % w;
    let mut px = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        for x in 0..w {
            let inside = x >= bx && x < bx.saturating_add(block) && y >= h / 3 && y < h / 3 + h / 3;
            let (r, g, b) = if inside { (230, 200, 40) } else { ((x * 255 / w) as u8, (y * 255 / h) as u8, 160 - (x * 100 / w) as u8) };
            px.extend_from_slice(&[r, g, b, 255]);
        }
    }
    px
}

fn psnr10(a: &[u16], b: &[u16]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mse = a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2)).sum::<f64>() / a.len() as f64;
    if mse == 0.0 { 99.0 } else { 10.0 * (1023.0 * 1023.0 / mse).log10() }
}

/// Encode [`SELF_TEST_FRAMES`] frames of a test pattern at the export's size with `enc` (a fresh
/// hardware encoder, dropped afterwards), decode them with Assembly Pro Engine's own decoder and
/// compare every plane with the export's own Y'CbCr of the pattern. Err says what was wrong.
/// Catches a hardware encoder that opens and runs but writes wrong pictures, which the
/// [`FallbackEncoder`] rules cannot see.
pub(crate) fn self_test(enc: &mut dyn VideoEncoder, kind: EncKind, w: u32, h: u32) -> std::result::Result<(), String> {
    let (wu, hu) = (w as usize, h as usize);
    let mut packets = Vec::new();
    let mut reference: Vec<[Vec<u16>; 3]> = Vec::new();
    for i in 0..SELF_TEST_FRAMES {
        let rgba = self_test_picture(i, w, h);
        packets.extend(enc.encode(&EncoderFrame { width: w, height: h, rgba: &rgba, hdr: None, yuv: None, index: i }).map_err(|e| e.to_string())?);
        let (mut y, mut u, mut v) = (Vec::new(), Vec::new(), Vec::new());
        if matches!(kind, EncKind::Hevc { ten_bit: true }) {
            assembly_export::rgba_to_yuv420_10(&rgba, wu, hu, &mut y, &mut u, &mut v);
            reference.push([y, u, v]);
        } else {
            let (mut y8, mut u8_, mut v8) = (Vec::new(), Vec::new(), Vec::new());
            assembly_export::rgba_to_yuv420_8(&rgba, wu, hu, &mut y8, &mut u8_, &mut v8);
            let up = |p: Vec<u8>| p.into_iter().map(|s| u16::from(s) << 2).collect::<Vec<u16>>();
            reference.push([up(y8), up(u8_), up(v8)]);
        }
    }
    packets.extend(enc.flush().map_err(|e| e.to_string())?);
    if packets.len() as u64 != SELF_TEST_FRAMES {
        return Err(format!("{} samples for {SELF_TEST_FRAMES} frames", packets.len()));
    }
    if !packets.first().is_some_and(|p| p.key) {
        return Err("the first sample is not a keyframe".into());
    }
    let mut dec = assembly_codecs::software_video_decoder(&enc.sample_entry()).map_err(|e| format!("its stream does not open: {e}"))?;
    let mut frames = Vec::new();
    // presentation time = decode time + composition offset (B-frames come out of order)
    let mut dts = 0i64;
    for p in &packets {
        let pts = dts.saturating_add(i64::from(p.composition_offset));
        frames.extend(dec.decode(&p.data, pts).map_err(|e| format!("its stream does not decode: {e}"))?);
        dts = dts.saturating_add(i64::from(p.duration));
    }
    frames.extend(dec.flush());
    frames.sort_by_key(|f| f.pts);
    if frames.len() != reference.len() {
        return Err(format!("{} pictures decode of {SELF_TEST_FRAMES}", frames.len()));
    }
    for (i, (f, r)) in frames.iter().zip(&reference).enumerate() {
        let planes: Vec<Vec<u16>> = match &f.frame.data {
            assembly_frame::PixelData::Yuv8 { planes, .. } => planes.iter().map(|p| p.iter().map(|s| u16::from(*s) << 2).collect()).collect(),
            assembly_frame::PixelData::Yuv16 { planes, bits, .. } => {
                planes.iter().map(|p| p.iter().map(|s| s << 10u32.saturating_sub(*bits).min(15)).collect()).collect()
            }
            _ => return Err("not a Y'CbCr picture".into()),
        };
        for (k, name) in ["luma", "Cb", "Cr"].into_iter().enumerate() {
            let db = psnr10(planes.get(k).map_or(&[][..], |p| p.as_slice()), r.get(k).map_or(&[][..], |p| p.as_slice()));
            if db < SELF_TEST_MIN_DB {
                return Err(format!("frame {i} {name}: {db:.1} dB"));
            }
        }
    }
    Ok(())
}

/// Whether hardware encoding of `kind` at `w`×`h` passed its [`self_test`] in this process, running
/// it on the encoder `make` returns the first time (the result is kept). A failed test, or no
/// encoder, keeps that size on Assembly Pro Engine's own encoder.
pub(crate) fn passes_self_test(kind: EncKind, w: u32, h: u32, make: impl FnOnce() -> std::result::Result<Box<dyn VideoEncoder>, String>) -> bool {
    let key = (kind, w, h);
    if let Some((_, ok)) = SELF_TESTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().find(|(k, _)| *k == key) {
        return *ok;
    }
    let ok = match make().and_then(|mut e| self_test(e.as_mut(), kind, w, h)) {
        Ok(()) => true,
        Err(why) => {
            log::warn!("hardware encoder self-test failed for {kind:?} {w}x{h} ({why}); Assembly Pro Engine's own encoder is used");
            false
        }
    };
    SELF_TESTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((key, ok));
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_default_off() {
        assert!(!switch_on(None));
        assert!(!switch_on(Some("")));
        assert!(!switch_on(Some("auto")));
        for off in ["0", "off", "OFF", " false ", "No"] {
            assert!(!switch_on(Some(off)), "{off}");
        }
        for on in ["1", "on", " TRUE ", "Yes"] {
            assert!(switch_on(Some(on)), "{on}");
        }
    }

    fn settings(format: Format) -> ExportSettings {
        ExportSettings { format, bitrate_kbps: 8000, ..Default::default() }
    }

    #[test]
    fn plan_matches_the_videotoolbox_settings() {
        let p = plan(Format::H264, 1920, 1080, FrameRate::FPS_24, &settings(Format::H264)).unwrap();
        assert_eq!(p.kind, EncKind::H264);
        assert_eq!((p.bitrate, p.max_bitrate, p.rate_mode), (8_000_000, 12_000_000, RateMode::PeakVbr));
        assert_eq!(p.gop, 48, "2 s at 24 fps");
        assert_eq!(p.profile, 100, "High by default");
        assert_eq!((p.input_len(), p.input_stride()), (1920 * 1080 * 3 / 2, 1920));

        let mut s = settings(Format::H264);
        s.bitrate_mode = assembly_export::BitrateMode::Cbr;
        s.keyframe_distance = Some(10);
        s.h264_profile = H264Profile::Baseline;
        s.max_bitrate_kbps = Some(20_000);
        let p = plan(Format::H264, 640, 360, FrameRate::FPS_29_97, &s).unwrap();
        assert_eq!((p.bitrate, p.max_bitrate, p.rate_mode, p.gop, p.profile), (8_000_000, 8_000_000, RateMode::Cbr, 10, 66));
        assert_eq!(RateMode::Cbr.codecapi_value(), 0);
        assert_eq!(RateMode::PeakVbr.codecapi_value(), 1);

        let mut s = settings(Format::Hevc);
        s.max_bitrate_kbps = Some(10_000);
        let p = plan(Format::Hevc, 3840, 2160, FrameRate::FPS_24, &s).unwrap();
        assert_eq!((p.kind, p.profile, p.max_bitrate), (EncKind::Hevc { ten_bit: false }, 1, 10_000_000));
        s.hevc_profile = HevcProfile::Main10;
        let p = plan(Format::Hevc, 3840, 2160, FrameRate::FPS_24, &s).unwrap();
        assert_eq!((p.kind, p.profile, p.input_stride(), p.input_len()), (EncKind::Hevc { ten_bit: true }, 2, 7680, 3840 * 2160 * 3));
        // a peak below the target is raised to 1.5x, a tiny bitrate to 100 kbps
        s.max_bitrate_kbps = Some(1);
        s.bitrate_kbps = 3;
        let p = plan(Format::Hevc, 64, 64, FrameRate::FPS_24, &s).unwrap();
        assert_eq!((p.bitrate, p.max_bitrate), (100_000, 150_000));
    }

    #[test]
    fn plan_declines_what_the_hardware_path_does_not_take() {
        let base = settings(Format::H264);
        let declined = [
            (Format::H264, ExportSettings { hardware_encoding: false, ..base.clone() }),
            (Format::H264, ExportSettings { format: Format::MxfOp1a, ..base.clone() }),
            (Format::H264, ExportSettings { signal: assembly_export::ColorSignal { primaries: 9, transfer: 16, matrix: 9 }, ..base.clone() }),
            (Format::H264, ExportSettings { field_order: FieldOrder::UpperFirst, ..base.clone() }),
            (Format::H264, ExportSettings { h264_pass: H264Pass::First, ..base.clone() }),
            (Format::H264, ExportSettings { h264_level: Some(41), ..base.clone() }),
            (Format::H264, ExportSettings { pixel_aspect: Some((4, 3)), ..base.clone() }),
            (Format::ProRes, settings(Format::ProRes)),
            (Format::DnxHr, settings(Format::DnxHr)),
        ];
        for (f, s) in &declined {
            assert!(plan(*f, 1920, 1080, FrameRate::FPS_24, s).is_err(), "{f:?} {s:?}");
        }
        for (w, h) in [(0, 1080), (1921, 1080), (1920, 1081), (8194, 1080)] {
            assert!(plan(Format::H264, w, h, FrameRate::FPS_24, &base).is_err(), "{w}x{h}");
        }
        assert!(plan(Format::H264, 1920, 1080, FrameRate { num: 0, den: 1 }, &base).is_err());
        assert!(plan(Format::H264, 1920, 1080, FrameRate::FPS_24, &ExportSettings { pixel_aspect: Some((1, 1)), ..base.clone() }).is_ok());
    }

    #[test]
    fn times_in_100ns_units() {
        assert_eq!(frame_time_100ns(0, FrameRate::FPS_24), 0);
        assert_eq!(frame_time_100ns(24, FrameRate::FPS_24), 10_000_000);
        assert_eq!(frame_time_100ns(30000, FrameRate::FPS_29_97), 10_010_000_000);
        assert_eq!(frame_time_100ns(u64::MAX, FrameRate { num: 1, den: 1000 }), i64::MAX, "saturates");
        assert_eq!(pack_pair(1920, 1080), (1920u64 << 32) | 1080);
    }

    #[test]
    fn annex_b_units() {
        let s = [0xff, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 0, 1, 0x65, 9, 0, 0];
        assert_eq!(nal_units(&s), vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9][..]]);
        assert!(nal_units(&[]).is_empty());
        assert!(nal_units(&[0, 0, 1]).is_empty(), "empty unit");
        assert!(nal_units(&[1, 2, 3]).is_empty(), "no start code");
        // emulation prevention bytes are payload, not start codes
        assert_eq!(nal_units(&[0, 0, 1, 0x65, 0, 0, 3, 1]), vec![&[0x65, 0, 0, 3, 1][..]]);
    }

    #[test]
    fn h264_output_to_samples() {
        let mut p = ParamSets::default();
        let idr = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x67, 0x64, 0, 0x28, 0, 0, 0, 1, 0x68, 0xee, 0, 0, 1, 0x06, 5, 0, 0, 1, 0x65, 0x88, 0x80];
        let (s, key) = to_sample(EncKind::H264, &idr, &mut p).unwrap();
        assert!(key);
        assert_eq!(s, vec![0, 0, 0, 2, 0x06, 5, 0, 0, 0, 3, 0x65, 0x88, 0x80], "AUD and parameter sets out, SEI and slice kept");
        assert_eq!((p.sps.clone(), p.pps.clone()), (vec![vec![0x67, 0x64, 0, 0x28]], vec![vec![0x68, 0xee]]));
        let cfg = avc_config(&p).unwrap();
        assert_eq!((cfg.profile, cfg.compatibility, cfg.level, cfg.length_size), (0x64, 0, 0x28, 4));

        let (s, key) = to_sample(EncKind::H264, &[0, 0, 1, 0x41, 0x9a], &mut p).unwrap();
        assert!(!key);
        assert_eq!(s, vec![0, 0, 0, 2, 0x41, 0x9a]);
        // the same parameter sets again are fine, different ones are an error
        assert!(to_sample(EncKind::H264, &idr, &mut p).is_ok());
        assert!(to_sample(EncKind::H264, &[0, 0, 1, 0x67, 0x4d, 0, 0x1f, 0, 0, 1, 0x65, 1], &mut p).is_err());
        assert!(avc_config(&ParamSets { sps: vec![vec![0x67]], ..Default::default() }).is_none(), "no PPS yet");
    }

    /// The start of an HEVC Main SPS as x265 writes it (level 4), with emulation prevention bytes
    /// in its compatibility and constraint flags.
    const HEVC_SPS: [u8; 24] =
        [0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0xa0, 0x03, 0xc0, 0x80, 0x10, 0xe5];

    #[test]
    fn hevc_output_to_samples_and_hvcc() {
        let mut p = ParamSets::default();
        let mut au = vec![0, 0, 0, 1, 0x46, 0x01, 0x50];
        au.extend_from_slice(&[0, 0, 0, 1, 0x40, 0x01, 0x0c]);
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(&HEVC_SPS);
        au.extend_from_slice(&[0, 0, 0, 1, 0x44, 0x01, 0xc1]);
        au.extend_from_slice(&[0, 0, 0, 1, 0x26, 0x01, 0xaf]);
        let (s, key) = to_sample(EncKind::Hevc { ten_bit: false }, &au, &mut p).unwrap();
        assert!(key, "IDR_W_RADL");
        assert_eq!(s, vec![0, 0, 0, 3, 0x26, 0x01, 0xaf]);
        assert_eq!(p.vps, vec![vec![0x40, 0x01, 0x0c]]);
        assert!(p.complete(EncKind::Hevc { ten_bit: false }));
        let cfg = hevc_config(&p, false).unwrap();
        assert_eq!(cfg.general_profile_idc, 1);
        assert!(!cfg.general_tier_flag);
        assert_eq!(cfg.general_profile_compatibility_flags, 0x6000_0000);
        assert_eq!(cfg.general_constraint_indicator_flags, 0x9000_0000_0000);
        assert_eq!(cfg.general_level_idc, 120, "level 4");
        assert_eq!((cfg.num_temporal_layers, cfg.temporal_id_nested, cfg.length_size, cfg.chroma_format_idc), (1, true, 4, 1));
        assert_eq!(cfg.vps(), vec![&[0x40, 0x01, 0x0c][..]]);
        // the record round-trips through the muxer's parser
        assert_eq!(HevcConfig::parse(&cfg.to_bytes()).unwrap(), cfg);
        assert_eq!(hevc_config(&p, true).unwrap().bit_depth_luma, 10);
        // TRAIL_R: not a keyframe
        let (_, key) = to_sample(EncKind::Hevc { ten_bit: false }, &[0, 0, 1, 0x02, 0x01, 0xd0], &mut p).unwrap();
        assert!(!key);
        assert!(hevc_config(&ParamSets { sps: vec![vec![0x42, 0x01, 0x01]], pps: vec![vec![0x44]], vps: vec![vec![0x40]] }, false).is_none(), "SPS too short");
        let e = sample_entry(EncKind::Hevc { ten_bit: false }, &p, 1920, 1080);
        assert!(matches!(e.codec, assembly_isobmff::CodecConfig::Hevc(_)));
    }

    #[test]
    fn packs_nv12_and_p010() {
        let (w, h) = (4, 2);
        let y: Vec<u8> = (0..8).collect();
        let (u, v) = (vec![100, 101], vec![200, 201]);
        let mut out = Vec::new();
        pack_nv12(&y, &u, &v, w, h, &mut out);
        assert_eq!(out, vec![0, 1, 2, 3, 4, 5, 6, 7, 100, 200, 101, 201]);
        let y16: Vec<u16> = vec![64, 940, 512, 1023, 4, 5, 6, 7];
        pack_p010(&y16, &[512, 1], &[64, 2], w, h, &mut out);
        assert_eq!(out.len(), w * h * 3);
        assert_eq!(&out[..4], &[0x00, 0x10, 0x00, 0xeb], "64 << 6 = 0x1000, 940 << 6 = 0xeb00, little-endian");
        assert_eq!(&out[16..24], &[0x00, 0x80, 0x00, 0x10, 0x40, 0x00, 0x80, 0x00]);
    }

    /// A stand-in encoder: fails from frame `fail_at` on (and its flush when `fail_flush`).
    struct Fake {
        name: u8,
        fail_at: u64,
        fail_flush: bool,
        n: u64,
    }

    impl VideoEncoder for Fake {
        fn sample_entry(&self) -> SampleEntry {
            SampleEntry::avc(AvcConfig::default(), u16::from(self.name), 0)
        }
        fn timescale(&self) -> u32 {
            u32::from(self.name)
        }
        fn encode(&mut self, _f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
            if self.n >= self.fail_at {
                return Err(ExportError::Encode("device lost".into()));
            }
            self.n += 1;
            Ok(vec![EncodedPacket { data: vec![self.name], key: self.n == 1, duration: 1, composition_offset: 0 }])
        }
        fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
            if self.fail_flush { Err(ExportError::Encode("flush failed".into())) } else { Ok(Vec::new()) }
        }
    }

    fn fallback(fail_at: u64, fail_flush: bool) -> FallbackEncoder {
        let sw: SoftwareMaker = Box::new(|| Ok(Box::new(Fake { name: 2, fail_at: u64::MAX, fail_flush: false, n: 0 }) as Box<dyn VideoEncoder>));
        FallbackEncoder::new(Box::new(Fake { name: 1, fail_at, fail_flush, n: 0 }), sw, "test")
    }

    fn frame() -> EncoderFrame<'static> {
        EncoderFrame { width: 2, height: 2, rgba: &[0; 16], hdr: None, yuv: None, index: 0 }
    }

    #[test]
    fn fallback_rules() {
        // healthy hardware: everything from it
        let mut e = fallback(u64::MAX, false);
        for _ in 0..3 {
            assert_eq!(e.encode(&frame()).unwrap()[0].data, vec![1]);
        }
        assert!(e.flush().unwrap().is_empty());
        assert!(e.is_hardware() && e.timescale() == 1 && e.takes_yuv().is_none());

        // fails on the first frame: that frame and the rest in software, flush too
        let mut e = fallback(0, false);
        assert_eq!(e.encode(&frame()).unwrap()[0].data, vec![2]);
        assert!(!e.is_hardware());
        assert_eq!(e.timescale(), 2, "the software encoder's sample entry and timescale");
        assert_eq!(e.encode(&frame()).unwrap()[0].data, vec![2]);
        assert!(e.flush().is_ok());

        // a failed flush before any frame: nothing to lose
        let mut e = fallback(u64::MAX, true);
        assert!(e.flush().unwrap().is_empty());

        // fails after taking frames: the export stops, and hardware encoding is off from then on
        assert!(!hardware_encoder_failed());
        let mut e = fallback(2, false);
        e.encode(&frame()).unwrap();
        e.encode(&frame()).unwrap();
        let err = e.encode(&frame()).err().unwrap().to_string();
        assert!(err.contains("device lost") && err.contains("export again"), "{err}");
        assert!(hardware_encoder_failed());
        assert!(e.encode(&frame()).is_err(), "no silent switch after frames were muxed");
        let mut e = fallback(u64::MAX, true);
        e.encode(&frame()).unwrap();
        assert!(e.flush().is_err());
        HW_ENCODER_FAILED.store(false, Ordering::Relaxed);
    }

    /// Our own encoder standing in for a hardware one; `bad` changes the pictures it is given.
    struct StandIn {
        sw: Box<dyn VideoEncoder>,
        bad: fn(&mut [u8]),
    }

    impl VideoEncoder for StandIn {
        fn sample_entry(&self) -> SampleEntry {
            self.sw.sample_entry()
        }
        fn timescale(&self) -> u32 {
            self.sw.timescale()
        }
        fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
            let mut rgba = f.rgba.to_vec();
            (self.bad)(&mut rgba);
            self.sw.encode(&EncoderFrame { rgba: &rgba, ..*f })
        }
        fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
            self.sw.flush()
        }
    }

    fn stand_in(format: Format, s: &ExportSettings, w: u32, h: u32, bad: fn(&mut [u8])) -> Box<dyn VideoEncoder> {
        Box::new(StandIn { sw: assembly_export::software_encoder(format, w, h, FrameRate::FPS_24, s).unwrap(), bad })
    }

    #[test]
    fn self_test_passes_good_encoders_and_catches_wrong_pictures() {
        let h264 = settings(Format::H264);
        let (w, h) = (320, 180);
        // a correct encoder passes: H.264, HEVC Main, HEVC Main 10, also at a low bitrate and an odd macroblock size
        self_test(stand_in(Format::H264, &h264, w, h, |_| {}).as_mut(), EncKind::H264, w, h).unwrap();
        let low = ExportSettings { bitrate_kbps: 300, ..h264.clone() };
        self_test(stand_in(Format::H264, &low, 360, 202, |_| {}).as_mut(), EncKind::H264, 360, 202).unwrap();
        let hevc = settings(Format::Hevc);
        self_test(stand_in(Format::Hevc, &hevc, w, h, |_| {}).as_mut(), EncKind::Hevc { ten_bit: false }, w, h).unwrap();
        let hevc10 = ExportSettings { hevc_profile: HevcProfile::Main10, ..hevc };
        self_test(stand_in(Format::Hevc, &hevc10, w, h, |_| {}).as_mut(), EncKind::Hevc { ten_bit: true }, w, h).unwrap();

        // swapped chroma (red and blue), a blank picture, a shifted picture: caught
        let swap: fn(&mut [u8]) = |p| p.chunks_exact_mut(4).for_each(|c| c.swap(0, 2));
        let blank: fn(&mut [u8]) = |p| p.fill(0);
        let shift: fn(&mut [u8]) = |p| p.rotate_left(4 * 40);
        for (name, bad) in [("swap", swap), ("blank", blank), ("shift", shift)] {
            let r = self_test(stand_in(Format::H264, &h264, w, h, bad).as_mut(), EncKind::H264, w, h);
            assert!(r.is_err(), "{name} passed");
        }
        // an encoder that fails is a failed test, not a panic
        let mut failing = Fake { name: 1, fail_at: 3, fail_flush: false, n: 0 };
        assert!(self_test(&mut failing, EncKind::H264, w, h).is_err());
    }

    #[test]
    fn self_test_result_is_kept_per_size() {
        let s = settings(Format::H264);
        let calls = std::sync::atomic::AtomicU32::new(0);
        let make = |bad: fn(&mut [u8])| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(stand_in(Format::H264, &s, 64, 48, bad))
        };
        assert!(passes_self_test(EncKind::H264, 64, 48, || make(|_| {})));
        assert!(passes_self_test(EncKind::H264, 64, 48, || make(|p| p.fill(0))), "kept: not run again");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(!passes_self_test(EncKind::H264, 64, 50, || make(|p| p.fill(0))), "another size runs its own test");
        assert!(!passes_self_test(EncKind::Hevc { ten_bit: false }, 64, 48, || Err("no encoder".into())));
    }
}
