//! Logic of the Windows hardware decoder ([`crate::mediafoundation`]) that needs no OS: safe code,
//! compiled on every target, so it is unit-tested on every machine (the Media Foundation calls
//! themselves can only run on Windows).
//!
//! - which streams the hardware path takes ([`hw_format`]; the same declines as VideoToolbox's
//!   `layout`, narrowed to what DXVA decodes: 4:2:0, H.264 8-bit, HEVC Main / Main 10);
//! - length-prefixed (`avcC` / `hvcC`) samples to Annex B, with the parameter sets in front of
//!   each restart point ([`to_annex_b`]);
//! - the reorder buffer ([`ReorderBuffer`]) that puts pictures in presentation order;
//! - leaving out the RASL pictures of a run that starts at an HEVC CRA, as our decoder does
//!   ([`RaslGate`]);
//! - copying an NV12 / P010 picture (luma plane, then interleaved CbCr) into planar
//!   [`PixelData::Yuv8`] / [`PixelData::Yuv16`] ([`copy_biplanar`], the maths of VideoToolbox's
//!   `copy_out`).

// Used by the Windows decoder only; the tests exercise it everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Arc;

use assembly_codecs::DecodedFrame;
use assembly_codecs::hw::{NalCodec, NalStreamInfo};
use assembly_frame::{Chroma, PixelData, VideoFrame, pool};

/// What the hardware decoder outputs for a stream it takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HwFormat {
    pub codec: NalCodec,
    /// 10-bit (P010 output, HEVC Main 10 decoding profile) rather than 8-bit (NV12).
    pub ten_bit: bool,
    /// Coded (decoded surface) size and output rectangle, luma samples.
    pub coded: (u32, u32),
    pub crop: (u32, u32, u32, u32),
}

/// The output format for a stream, or why the hardware path does not take it (the factory then
/// declines and our software decoder is used).
pub(crate) fn hw_format(info: &NalStreamInfo) -> Result<HwFormat, String> {
    match info.codec {
        NalCodec::H264 | NalCodec::Hevc => {}
        c => return Err(format!("{c:?} is not decoded through Media Foundation yet")),
    }
    if info.interlaced {
        return Err("field-coded H.264".into());
    }
    if info.chroma_format_idc != 1 {
        return Err(format!("chroma_format_idc {} (DXVA decodes 4:2:0 only)", info.chroma_format_idc));
    }
    if info.bit_depth_luma != info.bit_depth_chroma {
        return Err(format!("{}-bit luma / {}-bit chroma", info.bit_depth_luma, info.bit_depth_chroma));
    }
    let ten_bit = match (info.codec, info.bit_depth_luma) {
        (_, 8) => false,
        (NalCodec::Hevc, 10) => true,
        (_, b) => return Err(format!("{b}-bit {:?}", info.codec)),
    };
    match info.codec {
        // Baseline (constrained), Main, High: the DXVA H.264 VLD profile
        NalCodec::H264 if !matches!(info.profile_idc, 66 | 77 | 100) => return Err(format!("H.264 profile_idc {}", info.profile_idc)),
        // Main, Main 10
        NalCodec::Hevc if !matches!(info.profile_idc, 1 | 2) => return Err(format!("HEVC general_profile_idc {}", info.profile_idc)),
        _ => {}
    }
    let (cx, cy, w, h) = info.crop;
    if w == 0 || h == 0 || w > 8192 || h > 8192 || cx.saturating_add(w) > info.coded.0 || cy.saturating_add(h) > info.coded.1 {
        return Err(format!("picture size {w}x{h}"));
    }
    Ok(HwFormat { codec: info.codec, ten_bit, coded: info.coded, crop: info.crop })
}

/// Annex B start code written before every NAL unit.
const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Append `sample` (NAL units with `length_size`-byte big-endian length prefixes) to `out` as an
/// Annex B byte stream, preceded by `parameter_sets` (each as one NAL unit). Fails on a malformed
/// sample (a length prefix past the end, an empty NAL unit, a bad prefix size) rather than feeding
/// the hardware a guess: the caller falls back to the software decoder.
pub(crate) fn to_annex_b(sample: &[u8], length_size: usize, parameter_sets: &[Vec<u8>], out: &mut Vec<u8>) -> Result<(), String> {
    if !(1..=4).contains(&length_size) {
        return Err(format!("NAL length prefix of {length_size} bytes"));
    }
    out.reserve(sample.len() + parameter_sets.iter().map(|p| p.len() + 4).sum::<usize>() + 16);
    for p in parameter_sets.iter().filter(|p| !p.is_empty()) {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(p);
    }
    let mut pos = 0usize;
    while pos < sample.len() {
        let pre = sample.get(pos..pos + length_size).ok_or("truncated NAL length prefix")?;
        let len = pre.iter().fold(0usize, |a, &b| (a << 8) | b as usize);
        pos += length_size;
        if len == 0 {
            return Err("empty NAL unit".into());
        }
        let nal = sample.get(pos..pos.saturating_add(len)).ok_or("NAL unit runs past the end of the sample")?;
        pos += len;
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
    }
    Ok(())
}

/// Pictures waiting for presentation order. The OS decoder normally returns them in presentation
/// order already; if it returns them in decoding order, holding the stream's reorder depth
/// (`max_num_reorder_frames` / `sps_max_num_reorder_pics`) is enough to restore it, as for
/// VideoToolbox.
#[derive(Default)]
pub(crate) struct ReorderBuffer {
    depth: usize,
    /// Sorted by pts.
    pending: Vec<DecodedFrame>,
}

impl ReorderBuffer {
    pub fn new(depth: usize) -> Self {
        Self { depth, pending: Vec::new() }
    }

    /// Add a decoded picture (a later picture with the same pts goes after the earlier one).
    pub fn push(&mut self, f: DecodedFrame) {
        let at = self.pending.partition_point(|p| p.pts <= f.pts);
        self.pending.insert(at, f);
    }

    /// The pictures that are due: everything beyond the reorder depth, smallest pts first.
    pub fn due(&mut self) -> Vec<DecodedFrame> {
        let n = self.pending.len().saturating_sub(self.depth);
        self.pending.drain(..n).collect()
    }

    /// Everything still held, in presentation order (end of stream).
    pub fn flush(&mut self) -> Vec<DecodedFrame> {
        std::mem::take(&mut self.pending)
    }

    /// Forget everything (seek).
    pub fn clear(&mut self) {
        self.pending.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.pending.len()
    }
}

/// Leaves out the RASL pictures of a decoding run that starts at an HEVC CRA / BLA picture: they
/// reference pictures before the run, which were never decoded. Our software decoder leaves them
/// out too (VideoToolbox's decoder applies the same rule).
#[derive(Clone, Debug)]
pub(crate) struct RaslGate {
    first: bool,
    skip_rasl: bool,
}

impl Default for RaslGate {
    fn default() -> Self {
        Self { first: true, skip_rasl: false }
    }
}

impl RaslGate {
    /// Whether `sample` (length-prefixed) is to be left out. Call once per sample, in decoding
    /// order.
    pub fn skip(&mut self, info: &NalStreamInfo, sample: &[u8]) -> bool {
        let mut skip = false;
        if info.codec == NalCodec::Hevc {
            let types = info.nal_types(sample);
            if types.iter().any(|t| (16..=23).contains(t)) {
                // CRA / BLA starting a run (an IDR, 19..=20, has no leading pictures to drop)
                self.skip_rasl = self.first && types.iter().any(|t| (16..=21).contains(t) && !(19..=20).contains(t));
            } else if self.skip_rasl && types.iter().any(|t| matches!(t, 8 | 9)) {
                skip = true;
            }
        }
        self.first = false;
        skip
    }

    /// A new run starts with the next sample (seek).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether no sample was seen since the last reset.
    pub fn at_start(&self) -> bool {
        self.first
    }
}

/// What every output picture carries besides its samples.
#[derive(Clone, Debug)]
pub(crate) struct PictureInfo {
    /// Output rectangle within the decoded surface (luma samples): x, y, width, height.
    pub crop: (u32, u32, u32, u32),
    /// Significant bits per sample: 8 (`Yuv8`, NV12) or 10 (`Yuv16`, P010).
    pub bits: u32,
    pub color: assembly_color::ColorInfo,
    pub par: (u32, u32),
}

impl PictureInfo {
    pub fn new(info: &NalStreamInfo) -> Self {
        Self { crop: info.crop, bits: info.bit_depth_luma, color: info.color, par: info.par }
    }
}

/// Bytes `[start, start + len)` of `data`, or an error (never a panic) when out of range.
fn span(data: &[u8], start: usize, len: usize) -> Result<&[u8], String> {
    start.checked_add(len).and_then(|end| data.get(start..end)).ok_or_else(|| "decoded picture row out of range".to_string())
}

/// Copy a 4:2:0 biplanar picture (NV12: 8-bit; P010: 10-bit in the high bits of little-endian
/// 16-bit words) into a planar frame, cropping to `p.crop`. `luma` and `chroma` are the two
/// planes, each `stride` bytes per row (the CbCr plane has half the rows). Rows are read through
/// bounds-checked slices: a plane too small for the picture is an error.
pub(crate) fn copy_biplanar(luma: &[u8], chroma: &[u8], stride: usize, p: &PictureInfo) -> Result<VideoFrame, String> {
    let (cx, cy, w, h) = p.crop;
    let (ox, oy, w, h) = (cx as usize, cy as usize, w as usize, h as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (cox, coy) = (ox / 2, oy / 2);
    let bps = if p.bits > 8 { 2 } else { 1 };
    if (ox + w) * bps > stride || (cox + cw) * 2 * bps > stride {
        return Err("decoded picture rows are narrower than the picture".into());
    }
    let data = if bps == 1 {
        let mut yp = pool::take_u8(w * h);
        for y in 0..h {
            yp.extend_from_slice(span(luma, (oy + y) * stride + ox, w)?);
        }
        let (mut u, mut v) = (pool::take_u8(cw * ch), pool::take_u8(cw * ch));
        for y in 0..ch {
            // One pass per plane (not push-per-pixel): the compiler vectorises it, ~6x faster.
            let pairs = span(chroma, (coy + y) * stride + cox * 2, cw * 2)?.as_chunks::<2>().0;
            u.extend(pairs.iter().map(|p| p[0]));
            v.extend(pairs.iter().map(|p| p[1]));
        }
        PixelData::Yuv8 { planes: [Arc::new(yp), Arc::new(u), Arc::new(v)], chroma: Chroma::C420, alpha: None }
    } else {
        let shift = 16 - p.bits;
        let mut yp = pool::take_u16(w * h);
        for y in 0..h {
            yp.extend(span(luma, (oy + y) * stride + ox * 2, w * 2)?.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b) >> shift));
        }
        let (mut u, mut v) = (pool::take_u16(cw * ch), pool::take_u16(cw * ch));
        for y in 0..ch {
            let quads = span(chroma, (coy + y) * stride + cox * 4, cw * 4)?.as_chunks::<4>().0;
            u.extend(quads.iter().map(|q| u16::from_le_bytes([q[0], q[1]]) >> shift));
            v.extend(quads.iter().map(|q| u16::from_le_bytes([q[2], q[3]]) >> shift));
        }
        PixelData::Yuv16 { planes: [Arc::new(yp), Arc::new(u), Arc::new(v)], chroma: Chroma::C420, bits: p.bits, alpha: None }
    };
    Ok(VideoFrame { width: w as u32, height: h as u32, data, color: p.color, par: p.par, pts: assembly_time::Tick::ZERO })
}

/// The two planes of a mapped biplanar surface: luma `rows` rows of `stride` bytes from
/// `offset`, the CbCr plane right after it (`rows / 2` rows, rounded up), as D3D11 lays out NV12 /
/// P010 when mapped. Errors when `data` is too short.
pub(crate) fn split_biplanar(data: &[u8], offset: usize, stride: usize, rows: usize) -> Result<(&[u8], &[u8]), String> {
    let luma_len = stride.checked_mul(rows).ok_or("plane size overflows")?;
    let chroma_len = stride.checked_mul(rows.div_ceil(2)).ok_or("plane size overflows")?;
    let luma = span(data, offset, luma_len).map_err(|_| "decoded luma plane out of range".to_string())?;
    let chroma = span(data, offset + luma_len, chroma_len).map_err(|_| "decoded chroma plane out of range".to_string())?;
    Ok((luma, chroma))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(codec: NalCodec) -> NalStreamInfo {
        NalStreamInfo {
            codec,
            length_size: 4,
            highest_tid: None,
            parameter_sets: vec![vec![0x67, 1, 2], vec![0x68, 3]],
            coded: (1920, 1088),
            crop: (0, 0, 1920, 1080),
            chroma_format_idc: 1,
            bit_depth_luma: 8,
            bit_depth_chroma: 8,
            interlaced: false,
            profile_idc: if codec == NalCodec::Hevc { 1 } else { 100 },
            color: assembly_color::ColorInfo::default(),
            par: (1, 1),
            reorder: 2,
        }
    }

    #[test]
    fn hw_format_takes_and_declines() {
        let h264 = info(NalCodec::H264);
        assert_eq!(hw_format(&h264).map(|f| f.ten_bit), Ok(false));
        let mut hevc10 = info(NalCodec::Hevc);
        (hevc10.bit_depth_luma, hevc10.bit_depth_chroma, hevc10.profile_idc) = (10, 10, 2);
        assert_eq!(hw_format(&hevc10).map(|f| f.ten_bit), Ok(true));
        let declined = |f: &dyn Fn(&mut NalStreamInfo)| {
            let mut i = info(NalCodec::H264);
            f(&mut i);
            hw_format(&i).is_err()
        };
        assert!(declined(&|i| (i.bit_depth_luma, i.bit_depth_chroma) = (10, 10)), "H.264 High 10");
        assert!(declined(&|i| i.profile_idc = 122), "H.264 4:2:2 profile");
        assert!(declined(&|i| i.chroma_format_idc = 2), "4:2:2");
        assert!(declined(&|i| i.chroma_format_idc = 0), "monochrome");
        assert!(declined(&|i| i.bit_depth_chroma = 10), "depth mismatch");
        assert!(declined(&|i| i.interlaced = true), "field coded");
        assert!(declined(&|i| i.crop = (0, 0, 0, 1080)), "empty");
        assert!(declined(&|i| i.crop = (8, 0, 1920, 1080)), "crop past the coded width");
        assert!(declined(&|i| (i.coded, i.crop) = ((8208, 4096), (0, 0, 8200, 4096))), "too wide");
        assert!(declined(&|i| i.codec = NalCodec::Av1), "AV1");
        let mut hevc = info(NalCodec::Hevc);
        hevc.profile_idc = 4; // range extensions
        assert!(hw_format(&hevc).is_err());
    }

    #[test]
    fn annex_b_from_length_prefixed() {
        let sets = vec![vec![0x67, 0xaa], vec![0x68, 0xbb]];
        // two NAL units with 4-byte prefixes
        let sample = [0, 0, 0, 2, 0x65, 0x01, 0, 0, 0, 3, 0x41, 0x00, 0x03];
        let mut out = Vec::new();
        to_annex_b(&sample, 4, &sets, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x67, 0xaa, 0, 0, 0, 1, 0x68, 0xbb, 0, 0, 0, 1, 0x65, 0x01, 0, 0, 0, 1, 0x41, 0x00, 0x03]);
        // without parameter sets; 1- and 2-byte prefixes
        for (ls, sample) in [(1usize, vec![2u8, 0x65, 9, 1, 0x41]), (2, vec![0, 2, 0x65, 9, 0, 1, 0x41])] {
            let mut out = Vec::new();
            to_annex_b(&sample, ls, &[], &mut out).unwrap();
            assert_eq!(out, [0, 0, 0, 1, 0x65, 9, 0, 0, 0, 1, 0x41], "length size {ls}");
        }
        // appends to what is already there
        let mut out = vec![7];
        to_annex_b(&[0, 1, 0x41], 2, &[], &mut out).unwrap();
        assert_eq!(out, [7, 0, 0, 0, 1, 0x41]);
        // an emulation prevention byte inside a NAL unit stays as is
        let mut out = Vec::new();
        to_annex_b(&[0, 0, 0, 4, 0x41, 0, 0, 3], 4, &[], &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x41, 0, 0, 3]);
    }

    #[test]
    fn annex_b_rejects_malformed_samples() {
        let mut out = Vec::new();
        assert!(to_annex_b(&[0, 0, 0, 9, 1, 2], 4, &[], &mut out).is_err(), "NAL past the end");
        assert!(to_annex_b(&[0, 0, 0], 4, &[], &mut out).is_err(), "truncated prefix");
        assert!(to_annex_b(&[0, 0, 0, 0], 4, &[], &mut out).is_err(), "empty NAL");
        assert!(to_annex_b(&[1, 0x41], 3 + 2, &[], &mut out).is_err(), "bad prefix size");
        assert!(to_annex_b(&[1, 0x41], 0, &[], &mut out).is_err(), "zero prefix size");
        // an empty sample is just the parameter sets
        let mut out = Vec::new();
        to_annex_b(&[], 4, &[vec![0x67]], &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x67]);
        // seeded random bytes never panic
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..2000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let len = (seed % 40) as usize;
            let bytes: Vec<u8> = (0..len).map(|i| (seed >> (i % 8 * 8)) as u8).collect();
            let _ = to_annex_b(&bytes, 1 + (seed % 4) as usize, &[], &mut Vec::new());
        }
    }

    fn frame(pts: i64) -> DecodedFrame {
        let data = PixelData::Yuv8 { planes: [Arc::new(vec![0; 4]), Arc::new(vec![0]), Arc::new(vec![0])], chroma: Chroma::C420, alpha: None };
        let frame = VideoFrame { width: 2, height: 2, data, color: assembly_color::ColorInfo::default(), par: (1, 1), pts: assembly_time::Tick::ZERO };
        DecodedFrame { pts, frame, draft: false }
    }

    fn pts(v: &[DecodedFrame]) -> Vec<i64> {
        v.iter().map(|f| f.pts).collect()
    }

    #[test]
    fn reorder_buffer_restores_presentation_order() {
        // decoding order of an IBBP stream (pts): I0 P3 B1 B2 P6 B4 B5, depth 2
        let mut rb = ReorderBuffer::new(2);
        let mut out = Vec::new();
        for p in [0, 3, 1, 2, 6, 4, 5] {
            rb.push(frame(p));
            out.extend(rb.due());
            assert!(rb.len() <= 2);
        }
        out.extend(rb.flush());
        assert_eq!(pts(&out), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(rb.len(), 0);
        // already in presentation order: same output, held back by the depth only
        let mut rb = ReorderBuffer::new(2);
        let mut out = Vec::new();
        for p in 0..5 {
            rb.push(frame(p));
            let due = rb.due();
            assert_eq!(due.len(), usize::from(p >= 2));
            out.extend(due);
        }
        out.extend(rb.flush());
        assert_eq!(pts(&out), [0, 1, 2, 3, 4]);
        // depth 0: everything at once
        let mut rb = ReorderBuffer::new(0);
        rb.push(frame(5));
        assert_eq!(pts(&rb.due()), [5]);
        // clear drops everything
        let mut rb = ReorderBuffer::new(4);
        rb.push(frame(1));
        rb.clear();
        assert!(rb.flush().is_empty());
    }

    /// A length-prefixed HEVC sample of one NAL unit of `t`.
    fn hevc_sample(t: u8) -> Vec<u8> {
        vec![0, 0, 0, 3, t << 1, 1, 0xaf]
    }

    #[test]
    fn rasl_gate_drops_leading_pictures_of_a_cra_run_only() {
        let info = info(NalCodec::Hevc);
        // CRA (21) then RASL (8, 9), RADL (6), trail (1), a later CRA and its RASL
        let run = [21u8, 8, 9, 6, 1, 21, 8];
        let mut g = RaslGate::default();
        assert!(g.at_start());
        let skipped: Vec<bool> = run.iter().map(|&t| g.skip(&info, &hevc_sample(t))).collect();
        assert_eq!(skipped, [false, true, true, false, false, false, false]);
        assert!(!g.at_start());
        // a run starting at an IDR (19) drops nothing
        g.reset();
        assert!(g.at_start());
        assert!(![19u8, 8, 1].iter().any(|&t| g.skip(&info, &hevc_sample(t))));
        // BLA (16) starts a run like a CRA
        g.reset();
        assert_eq!([16u8, 9].iter().map(|&t| g.skip(&info, &hevc_sample(t))).collect::<Vec<_>>(), [false, true]);
        // H.264 never skips
        let h = super::tests::info(NalCodec::H264);
        let mut g = RaslGate::default();
        assert!(!g.skip(&h, &[0, 0, 0, 1, 0x65]));
        assert!(!g.skip(&h, &[0, 0, 0, 1, 0x08]));
    }

    fn pic(crop: (u32, u32, u32, u32), bits: u32) -> PictureInfo {
        PictureInfo { crop, bits, color: assembly_color::ColorInfo::default(), par: (1, 1) }
    }

    #[test]
    fn nv12_to_planar_with_crop_and_padding() {
        // 6x4 surface, stride 8 (2 bytes of padding), picture = 4x2 at (2, 2)
        let (stride, rows) = (8usize, 4usize);
        let mut surface = vec![0u8; stride * rows + stride * rows / 2];
        for y in 0..rows {
            for x in 0..6 {
                surface[y * stride + x] = (y * 10 + x) as u8;
            }
        }
        for y in 0..rows / 2 {
            for x in 0..3 {
                surface[stride * rows + y * stride + 2 * x] = 100 + (y * 10 + x) as u8; // Cb
                surface[stride * rows + y * stride + 2 * x + 1] = 200 + (y * 10 + x) as u8; // Cr
            }
        }
        let (luma, chroma) = split_biplanar(&surface, 0, stride, rows).unwrap();
        let f = copy_biplanar(luma, chroma, stride, &pic((2, 2, 4, 2), 8)).unwrap();
        assert_eq!((f.width, f.height), (4, 2));
        let PixelData::Yuv8 { planes, chroma: c, .. } = &f.data else { panic!("not Yuv8") };
        assert_eq!(*c, Chroma::C420);
        assert_eq!(*planes[0], [22, 23, 24, 25, 32, 33, 34, 35]);
        assert_eq!(*planes[1], [111, 112]);
        assert_eq!(*planes[2], [211, 212]);
    }

    #[test]
    fn p010_to_planar_shifts_down_from_the_high_bits() {
        // 4x2 surface, stride 8 bytes (no padding), 10-bit values v << 6, little-endian
        let (stride, rows) = (8usize, 2usize);
        let mut surface = Vec::new();
        for v in [0u16, 1, 512, 1023, 4, 5, 6, 7] {
            surface.extend_from_slice(&(v << 6).to_le_bytes());
        }
        for v in [64u16, 960, 100, 900] {
            surface.extend_from_slice(&(v << 6).to_le_bytes());
        }
        let (luma, chroma) = split_biplanar(&surface, 0, stride, rows).unwrap();
        let f = copy_biplanar(luma, chroma, stride, &pic((0, 0, 4, 2), 10)).unwrap();
        let PixelData::Yuv16 { planes, bits, .. } = &f.data else { panic!("not Yuv16") };
        assert_eq!(*bits, 10);
        assert_eq!(*planes[0], [0, 1, 512, 1023, 4, 5, 6, 7]);
        assert_eq!(*planes[1], [64, 100]);
        assert_eq!(*planes[2], [960, 900]);
    }

    #[test]
    fn odd_sizes_round_chroma_up() {
        // 3x3 picture in a 4x4 NV12 surface: chroma 2x2
        let (stride, rows) = (4usize, 4usize);
        let surface: Vec<u8> = (0..(stride * rows + stride * 2) as u8).collect();
        let (luma, chroma) = split_biplanar(&surface, 0, stride, rows).unwrap();
        let f = copy_biplanar(luma, chroma, stride, &pic((0, 0, 3, 3), 8)).unwrap();
        let PixelData::Yuv8 { planes, .. } = &f.data else { panic!("not Yuv8") };
        assert_eq!(*planes[0], [0, 1, 2, 4, 5, 6, 8, 9, 10]);
        assert_eq!(*planes[1], [16, 18, 20, 22]);
        assert_eq!(*planes[2], [17, 19, 21, 23]);
    }

    #[test]
    fn short_or_narrow_surfaces_are_errors() {
        let surface = vec![0u8; 8 * 4 + 8 * 2];
        // an offset into the mapping
        let (l, c) = split_biplanar(&surface, 8, 8, 3).unwrap();
        assert_eq!((l.len(), c.len()), (24, 16));
        assert!(split_biplanar(&surface, 0, 8, 5).is_err(), "rows past the end");
        assert!(split_biplanar(&surface, 1, 8, 4).is_err(), "offset pushes chroma past the end");
        assert!(split_biplanar(&surface, 0, usize::MAX, 4).is_err(), "overflow");
        let (l, c) = split_biplanar(&surface, 0, 8, 4).unwrap();
        assert!(copy_biplanar(l, c, 8, &pic((0, 0, 9, 2), 8)).is_err(), "wider than a row");
        assert!(copy_biplanar(l, c, 8, &pic((0, 0, 4, 2), 10)).is_ok());
        assert!(copy_biplanar(l, c, 8, &pic((0, 0, 5, 2), 10)).is_err(), "10-bit wider than a row");
        assert!(copy_biplanar(l, c, 8, &pic((0, 3, 8, 2), 8)).is_err(), "rows past the plane");
    }
}
