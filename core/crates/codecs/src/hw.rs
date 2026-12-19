//! Support for hardware (OS) video decoders registered by `assembly-platform`: the
//! Settings ▸ Playback ▸ Hardware decoding switch, the hardware counters `perf.stats` reports, and
//! what such a decoder needs from an `avcC` / `hvcC` / `av1C` sample entry to behave exactly like our
//! software decoder for the same stream (parameter sets, cropping, colour, pixel aspect, reorder
//! depth, random-access and disposable samples).
//!
//! The software decoders stay the reference: a hardware factory declines streams it cannot
//! decode, and a hardware decoder that fails mid-stream switches to
//! [`crate::software_video_decoder`], so registering one never makes a file undecodable.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use assembly_isobmff::{CodecConfig, SampleEntry};

use crate::video::{avcc_length_size, h264_disposable, hevc_disposable, hvcc_length_size_and_tid, sar_par, vui_color};
use crate::{CodecError, Result};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Settings ▸ Playback ▸ Hardware decoding: `Auto` (true, the default) lets registered hardware
/// decoders take streams they support; `Off` (false) makes every new decoder a software one.
/// Decoders already created keep running: a source picks the change up when it is reopened.
pub fn set_hardware_decoding(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// Whether hardware decoders may be used for new decoders ([`set_hardware_decoding`]).
pub fn hardware_decoding() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Process-wide hardware decoding counters (they only grow; subtract two snapshots to measure an
/// interval). Frames decoded in software are `GopStats::frames - frames`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HwStats {
    /// Pictures output by hardware decoders.
    pub frames: u64,
    /// Hardware decoders created (one per decoder instance; a seek reuses it).
    pub sessions: u64,
    /// Streams a hardware factory handed to the software decoder (unsupported profile, size,
    /// chroma format or bit depth, no hardware, or the switch is Off).
    pub declined: u64,
    /// Hardware decoders that failed mid-stream and continued in software.
    pub fallbacks: u64,
}

static FRAMES: AtomicU64 = AtomicU64::new(0);
static SESSIONS: AtomicU64 = AtomicU64::new(0);
static DECLINED: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// The counters so far.
pub fn hw_stats() -> HwStats {
    HwStats {
        frames: FRAMES.load(Ordering::Relaxed),
        sessions: SESSIONS.load(Ordering::Relaxed),
        declined: DECLINED.load(Ordering::Relaxed),
        fallbacks: FALLBACKS.load(Ordering::Relaxed),
    }
}

/// A hardware decoder output `n` pictures.
pub fn note_hw_frames(n: usize) {
    FRAMES.fetch_add(n as u64, Ordering::Relaxed);
}

/// A hardware decoder was created.
pub fn note_hw_session() {
    SESSIONS.fetch_add(1, Ordering::Relaxed);
}

/// A hardware factory declined a stream it is responsible for.
pub fn note_hw_declined() {
    DECLINED.fetch_add(1, Ordering::Relaxed);
}

/// A hardware decoder switched to software mid-stream.
pub fn note_hw_fallback() {
    FALLBACKS.fetch_add(1, Ordering::Relaxed);
}

/// The codecs whose `avcC` / `hvcC` / `av1C` / `vpcC` / `esds` streams hardware (OS) decoders take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NalCodec {
    H264,
    Hevc,
    /// AV1 (`av1C`): samples are temporal units of OBUs, not NAL units. `length_size` is 0 (so
    /// [`NalStreamInfo::nals`] finds none) and `parameter_sets` holds the `av1C` payload.
    Av1,
    /// VP9 (`vpcC`): one frame or superframe per sample; `parameter_sets` holds the `vpcC` payload.
    /// The stream parameters are refined from each key frame ([`NalStreamInfo::refine_at_key_frame`]).
    Vp9,
    /// MPEG-4 Part 2 visual (`mp4v` + `esds`): one VOP per sample; `parameter_sets` holds the
    /// `esds` payload. Assembly Pro Engine has no decoder of its own for it.
    Mpeg4,
}

/// What a decoder needs to know about a length-prefixed H.264 / HEVC stream, from its sample
/// entry's configuration record and active sequence parameter set (parsed with the software
/// decoders' own parsers, so both decoders derive the same values).
#[derive(Clone, Debug)]
pub struct NalStreamInfo {
    pub codec: NalCodec,
    /// NAL unit length-prefix size of the samples (1, 2 or 4).
    pub length_size: usize,
    /// HEVC: highest TemporalId (numTemporalLayers - 1), when signalled.
    pub highest_tid: Option<u8>,
    /// The parameter-set NAL units of the record (header included, emulation prevention kept),
    /// in record order: H.264 SPS then PPS; HEVC VPS, SPS, PPS. SEI arrays are left out.
    pub parameter_sets: Vec<Vec<u8>>,
    /// Coded (decoded) picture size in luma samples.
    pub coded: (u32, u32),
    /// Output (cropped) rectangle in luma samples: x, y, width, height.
    pub crop: (u32, u32, u32, u32),
    /// 0 monochrome, 1 4:2:0, 2 4:2:2, 3 4:4:4.
    pub chroma_format_idc: u32,
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    /// Field (PAFF / MBAFF) coding (H.264 `frame_mbs_only_flag` 0).
    pub interlaced: bool,
    /// H.264 `profile_idc` / HEVC `general_profile_idc`.
    pub profile_idc: u8,
    /// Colour of every output picture, as the software decoder reports it.
    pub color: assembly_color::ColorInfo,
    /// Pixel aspect ratio, as the software decoder reports it.
    pub par: (u32, u32),
    /// Pictures that may precede a picture in decoding order and follow it in output order
    /// (H.264 `max_num_reorder_frames`, HEVC `sps_max_num_reorder_pics`).
    pub reorder: usize,
}

/// A video sample entry's size (nonzero).
fn entry_size(e: &SampleEntry) -> Result<(u32, u32)> {
    let v = e.video.as_ref().filter(|v| v.width > 0 && v.height > 0).ok_or_else(|| CodecError::Decode("sample entry has no picture size".into()))?;
    Ok((v.width as u32, v.height as u32))
}

/// Length-prefixed parameter-set entries (`u16` length + bytes) starting at `pos`.
fn read_sets(rec: &[u8], pos: &mut usize, count: usize, out: &mut Vec<Vec<u8>>) -> Result<()> {
    for _ in 0..count {
        let len = rec
            .get(*pos..*pos + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
            .ok_or_else(|| CodecError::Decode("configuration record truncated".into()))?;
        *pos += 2;
        let nal = rec.get(*pos..*pos + len).ok_or_else(|| CodecError::Decode("configuration record truncated".into()))?;
        *pos += len;
        if !nal.is_empty() {
            out.push(nal.to_vec());
        }
    }
    Ok(())
}

/// Colour an H.264 / HEVC sample entry's SPS signals (VUI), as the decoders report it: what the
/// stream info shows when the container carries no colour of its own.
pub(crate) fn sps_color(e: &SampleEntry) -> Option<assembly_color::ColorInfo> {
    match &e.codec {
        CodecConfig::Avc(_) | CodecConfig::Hevc(_) => NalStreamInfo::from_entry(e)?.ok().map(|n| n.color),
        _ => None,
    }
}

impl NalStreamInfo {
    /// The stream info of an `avcC` / `hvcC` sample entry (`None` for other codecs).
    pub fn from_entry(e: &SampleEntry) -> Option<Result<Self>> {
        match &e.codec {
            CodecConfig::Avc(a) => Some(Self::from_avcc(&a.to_bytes())),
            CodecConfig::Hevc(c) => Some(Self::from_hvcc(&c.to_bytes())),
            CodecConfig::Av1(c) => Some(Self::from_av1c(c)),
            CodecConfig::Vp9(c) => Some(Self::from_vpcc(e, c)),
            CodecConfig::Unknown { fourcc, raw } if fourcc.0 == *b"mp4v" => Some(Self::from_mp4v(e, raw)),
            _ => None,
        }
    }

    /// From an `avcC` (AVCDecoderConfigurationRecord) payload.
    pub fn from_avcc(avcc: &[u8]) -> Result<Self> {
        if avcc.len() < 7 || avcc[0] != 1 {
            return Err(CodecError::Decode("bad avcC record".into()));
        }
        let mut sets = Vec::new();
        let mut pos = 6;
        read_sets(avcc, &mut pos, (avcc[5] & 0x1f) as usize, &mut sets)?;
        let nsps = sets.len();
        let npps = *avcc.get(pos).ok_or_else(|| CodecError::Decode("avcC truncated".into()))? as usize;
        pos += 1;
        read_sets(avcc, &mut pos, npps, &mut sets)?;
        let sps_nal = sets.iter().take(nsps).find(|n| n.first().is_some_and(|h| h & 0x1f == 7)).ok_or_else(|| CodecError::Decode("avcC has no SPS".into()))?;
        if sets.len() == nsps {
            return Err(CodecError::Decode("avcC has no PPS".into()));
        }
        let sps = assembly_h264::params::Sps::parse(&assembly_bitstream::unescape_rbsp(sps_nal.get(1..).unwrap_or_default()))
            .map_err(|e| CodecError::Decode(e.to_string()))?;
        let crop = sps.crop_rect();
        let vui = sps.vui.clone().unwrap_or_default();
        Ok(Self {
            codec: NalCodec::H264,
            length_size: avcc_length_size(avcc),
            highest_tid: None,
            parameter_sets: sets,
            coded: (sps.width(), sps.height()),
            crop,
            chroma_format_idc: sps.chroma_format_idc,
            bit_depth_luma: sps.bit_depth_luma,
            bit_depth_chroma: sps.bit_depth_chroma,
            interlaced: !sps.frame_mbs_only,
            profile_idc: sps.profile_idc,
            color: vui_color(crop.2, crop.3, vui.colour_primaries, vui.matrix_coefficients, vui.transfer_characteristics, vui.full_range),
            par: sar_par(vui.sar),
            // as the software decoder's DPB (`max_reorder`)
            reorder: sps.max_num_reorder_frames().min(sps.max_dpb_frames()),
        })
    }

    /// From an `hvcC` (HEVCDecoderConfigurationRecord) payload.
    pub fn from_hvcc(hvcc: &[u8]) -> Result<Self> {
        if hvcc.len() < 23 || hvcc[0] != 1 {
            return Err(CodecError::Decode("bad hvcC record".into()));
        }
        let (length_size, highest_tid) = hvcc_length_size_and_tid(hvcc);
        let mut sets = Vec::new();
        let mut pos = 23;
        for _ in 0..hvcc[22] {
            let hdr = hvcc.get(pos..pos + 3).ok_or_else(|| CodecError::Decode("hvcC truncated".into()))?;
            let (kind, n) = (hdr[0] & 0x3f, u16::from_be_bytes([hdr[1], hdr[2]]) as usize);
            pos += 3;
            let mut arr = Vec::new();
            read_sets(hvcc, &mut pos, n, &mut arr)?;
            if (32..=34).contains(&kind) {
                sets.extend(arr);
            }
        }
        let nal_type = |n: &[u8]| n.first().map(|h| (h >> 1) & 0x3f);
        let sps_nal = sets.iter().find(|n| nal_type(n) == Some(33)).ok_or_else(|| CodecError::Decode("hvcC has no SPS".into()))?;
        if !sets.iter().any(|n| nal_type(n) == Some(32)) || !sets.iter().any(|n| nal_type(n) == Some(34)) {
            return Err(CodecError::Decode("hvcC lacks a VPS or PPS".into()));
        }
        let sps = assembly_hevc::params::Sps::parse(&assembly_bitstream::unescape_rbsp(sps_nal.get(2..).unwrap_or_default()))
            .map_err(|e| CodecError::Decode(e.to_string()))?;
        let crop = sps.crop_rect();
        let vui = sps.vui.clone().unwrap_or_default();
        Ok(Self {
            codec: NalCodec::Hevc,
            length_size,
            highest_tid,
            parameter_sets: sets,
            coded: (sps.width, sps.height),
            crop,
            chroma_format_idc: sps.chroma_format_idc,
            bit_depth_luma: sps.bit_depth_luma,
            bit_depth_chroma: sps.bit_depth_chroma,
            interlaced: false,
            profile_idc: sps.ptl.profile_idc,
            color: vui_color(crop.2, crop.3, vui.colour_primaries, vui.matrix_coefficients, vui.transfer_characteristics, vui.full_range),
            par: sar_par(vui.sar),
            reorder: sps.max_num_reorder as usize,
        })
    }

    /// From an `av1C` record: its configuration OBUs must carry the sequence header.
    pub fn from_av1c(c: &assembly_isobmff::Av1Config) -> Result<Self> {
        let mut dec = assembly_av1::Decoder::with_threads(1);
        dec.decode(&c.config_obus).map_err(|e| CodecError::Decode(e.to_string()))?;
        let seq = dec.sequence_header().ok_or_else(|| CodecError::Decode("av1C has no sequence header".into()))?;
        let cc = &seq.color;
        let (w, h) = (seq.max_frame_width, seq.max_frame_height);
        let chroma_format_idc = match (cc.mono_chrome, cc.subsampling_x, cc.subsampling_y) {
            (true, ..) => 0,
            (false, 1, 1) => 1,
            (false, 1, 0) => 2,
            _ => 3,
        };
        Ok(Self {
            codec: NalCodec::Av1,
            length_size: 0,
            highest_tid: None,
            parameter_sets: vec![c.to_bytes()],
            coded: (w, h),
            crop: (0, 0, w, h),
            chroma_format_idc,
            bit_depth_luma: cc.bit_depth as u32,
            bit_depth_chroma: cc.bit_depth as u32,
            interlaced: false,
            profile_idc: seq.profile,
            color: crate::video::av1_color(w, h, cc.color_primaries, cc.transfer_characteristics, cc.matrix_coefficients, cc.color_range),
            par: (1, 1),
            // pictures come out in presentation order (one shown frame per temporal unit)
            reorder: 0,
        })
    }

    /// From a `vp09` sample entry: size from the entry, format and colour from `vpcC` until the
    /// first key frame says otherwise ([`Self::refine_at_key_frame`]).
    pub fn from_vpcc(e: &SampleEntry, c: &assembly_isobmff::VpcConfig) -> Result<Self> {
        let (w, h) = entry_size(e)?;
        let transfer = assembly_color::Transfer::from_code(c.transfer_characteristics);
        let primaries = crate::video::primaries_from_code(c.colour_primaries);
        // vpcC matrix_coefficients as the bitstream's color_space (refined at the first key frame)
        let color_space = match c.matrix_coefficients {
            1 => 2,
            5 | 6 => 1,
            9 => 5,
            _ => 0,
        };
        let color = crate::video::vp9_color(w, h, assembly_vp9::ColorInfo { color_space, full_range: c.full_range }, transfer, primaries);
        Ok(Self {
            codec: NalCodec::Vp9,
            length_size: 0,
            highest_tid: None,
            parameter_sets: vec![c.to_bytes()],
            coded: (w, h),
            crop: (0, 0, w, h),
            chroma_format_idc: match c.chroma_subsampling {
                0 | 1 => 1,
                2 => 2,
                _ => 3,
            },
            bit_depth_luma: c.bit_depth as u32,
            bit_depth_chroma: c.bit_depth as u32,
            interlaced: false,
            profile_idc: c.profile,
            color,
            par: (1, 1),
            reorder: 0,
        })
    }

    /// VP9: the stream parameters of a key frame sample (size, bit depth, chroma, colour as the
    /// software decoder reports them), `None` for other samples and other codecs.
    pub fn refine_at_key_frame(&self, sample: &[u8]) -> Option<Self> {
        if self.codec != NalCodec::Vp9 {
            return None;
        }
        let k = assembly_vp9::keyframe_info(sample)?;
        let mut info = self.clone();
        let cs = |c: assembly_vp9::ColorInfo| c.color_space;
        // transfer and primaries from the container, as the software decoder takes them
        let vpcc = self.parameter_sets.first().and_then(|p| assembly_isobmff::VpcConfig::parse(p).ok()).unwrap_or_default();
        let transfer = assembly_color::Transfer::from_code(vpcc.transfer_characteristics);
        let primaries = crate::video::primaries_from_code(vpcc.colour_primaries);
        info.coded = (k.width, k.height);
        info.crop = (0, 0, k.width, k.height);
        info.bit_depth_luma = k.bit_depth;
        info.bit_depth_chroma = k.bit_depth;
        info.chroma_format_idc = match (k.subsampling_x, k.subsampling_y, cs(k.color)) {
            (_, _, 7) => 3,
            (true, true, _) => 1,
            (true, false, _) => 2,
            _ => 3,
        };
        info.color = crate::video::vp9_color(k.width, k.height, k.color, transfer, primaries);
        // the record a hardware session is made from says what the key frame says (Matroska
        // files often carry no profile / bit depth at all)
        let mut rec = vpcc;
        rec.profile = k.profile;
        rec.bit_depth = k.bit_depth as u8;
        rec.full_range = k.color.full_range;
        rec.chroma_subsampling = match (k.subsampling_x, k.subsampling_y) {
            (true, true) if rec.chroma_subsampling <= 1 => rec.chroma_subsampling,
            (true, true) => 1,
            (true, false) => 2,
            _ => 3,
        };
        info.parameter_sets = vec![rec.to_bytes()];
        Some(info)
    }

    /// From an `mp4v` sample entry (its raw payload): the `esds` child box carries the decoder
    /// configuration (VOL header).
    pub fn from_mp4v(e: &SampleEntry, raw: &[u8]) -> Result<Self> {
        let (w, h) = entry_size(e)?;
        // children follow the 78-byte visual sample entry fields
        let mut pos = 78usize;
        let mut esds = None;
        while let Some(hdr) = raw.get(pos..pos.saturating_add(8)) {
            let size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            let Some(body) = raw.get(pos + 8..pos.saturating_add(size)) else { break };
            if size < 8 {
                break;
            }
            if &hdr[4..8] == b"esds" {
                esds = Some(body.to_vec());
                break;
            }
            pos += size;
        }
        let esds = esds.ok_or_else(|| CodecError::Decode("mp4v sample entry has no esds".into()))?;
        Ok(Self {
            codec: NalCodec::Mpeg4,
            length_size: 0,
            highest_tid: None,
            parameter_sets: vec![esds],
            coded: (w, h),
            crop: (0, 0, w, h),
            chroma_format_idc: 1,
            bit_depth_luma: 8,
            bit_depth_chroma: 8,
            interlaced: false,
            profile_idc: 0,
            color: vui_color(w, h, 2, 2, 2, false),
            par: (1, 1),
            // B-VOPs: an anchor picture waits for the B-pictures decoded after it
            reorder: 2,
        })
    }

    /// NAL unit types of a sample (stops at the first malformed length prefix).
    pub fn nal_types(&self, sample: &[u8]) -> Vec<u8> {
        self.nals(sample).into_iter().filter_map(|n| n.first().map(|&h| self.nal_type(h))).collect()
    }

    /// The NAL units of a length-prefixed sample (stops at the first malformed length prefix).
    pub fn nals<'a>(&self, sample: &'a [u8]) -> Vec<&'a [u8]> {
        let ls = self.length_size;
        let mut out = Vec::new();
        let mut pos = 0usize;
        while let Some(pre) = sample.get(pos..pos.saturating_add(ls)) {
            if !(1..=4).contains(&ls) {
                break;
            }
            let len = pre.iter().fold(0usize, |a, &b| (a << 8) | b as usize);
            pos += ls;
            let Some(n) = sample.get(pos..pos.saturating_add(len)) else { break };
            pos += len;
            out.push(n);
        }
        out
    }

    /// The NAL unit type in a NAL header byte.
    pub fn nal_type(&self, header: u8) -> u8 {
        match self.codec {
            NalCodec::H264 => header & 0x1f,
            NalCodec::Hevc => (header >> 1) & 0x3f,
            NalCodec::Av1 | NalCodec::Vp9 | NalCodec::Mpeg4 => 0,
        }
    }

    /// Whether `t` is a parameter-set NAL unit type (H.264 SPS / PPS / SPS extension, HEVC VPS /
    /// SPS / PPS).
    pub fn is_parameter_set(&self, t: u8) -> bool {
        match self.codec {
            NalCodec::H264 => matches!(t, 7 | 8 | 13 | 15),
            NalCodec::Hevc => (32..=34).contains(&t),
            NalCodec::Av1 | NalCodec::Vp9 | NalCodec::Mpeg4 => false,
        }
    }

    /// Whether decoding can restart at `sample` with no earlier state: an IDR access unit (H.264)
    /// or an IRAP one (HEVC IDR / CRA / BLA), or an AV1 temporal unit starting with a shown key frame.
    pub fn is_irap(&self, sample: &[u8]) -> bool {
        match self.codec {
            NalCodec::Av1 => return assembly_av1::is_key_frame_unit(sample),
            NalCodec::Vp9 => return assembly_vp9::is_keyframe(sample),
            // an I-VOP: vop_coding_type 0 after the VOP start code
            NalCodec::Mpeg4 => return sample.windows(5).any(|w| w[..4] == [0, 0, 1, 0xb6] && w[4] >> 6 == 0),
            _ => {}
        }
        self.nal_types(sample).iter().any(|&t| match self.codec {
            NalCodec::H264 => t == 5,
            NalCodec::Hevc => (16..=23).contains(&t),
            NalCodec::Av1 | NalCodec::Vp9 | NalCodec::Mpeg4 => false,
        })
    }

    /// As the software decoder's [`crate::VideoDecoder::is_random_access`] for this stream
    /// (length-prefixed samples: unknown, the container's sync flags are trusted).
    pub fn is_random_access(&self, sample: &[u8]) -> Option<bool> {
        match self.codec {
            NalCodec::Av1 => Some(assembly_av1::is_key_frame_unit(sample)),
            NalCodec::Vp9 => Some(assembly_vp9::is_keyframe(sample)),
            _ => None,
        }
    }

    /// As the software decoder's [`crate::VideoDecoder::is_disposable`] for this stream.
    pub fn is_disposable(&self, sample: &[u8]) -> bool {
        match self.codec {
            NalCodec::H264 => h264_disposable(sample, self.length_size),
            NalCodec::Hevc => hevc_disposable(sample, self.length_size, self.highest_tid),
            NalCodec::Av1 | NalCodec::Vp9 | NalCodec::Mpeg4 => false,
        }
    }

    /// Output picture size (cropped).
    pub fn size(&self) -> (u32, u32) {
        (self.crop.2, self.crop.3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_defaults_to_auto() {
        // other tests in this process may flip it; only check the round trip
        let was = hardware_decoding();
        set_hardware_decoding(false);
        assert!(!hardware_decoding());
        set_hardware_decoding(true);
        assert!(hardware_decoding());
        set_hardware_decoding(was);
    }

    #[test]
    fn hostile_records_are_errors() {
        for rec in [&[][..], &[1, 2, 3], &[1, 0x64, 0, 0x1f, 0xff, 0xe1, 0, 9, 0x67], &[0; 30]] {
            assert!(NalStreamInfo::from_avcc(rec).is_err());
            assert!(NalStreamInfo::from_hvcc(rec).is_err());
        }
    }

    #[test]
    fn nal_splitting_is_bounded() {
        let info = NalStreamInfo {
            codec: NalCodec::Hevc,
            length_size: 4,
            highest_tid: None,
            parameter_sets: Vec::new(),
            coded: (16, 16),
            crop: (0, 0, 16, 16),
            chroma_format_idc: 1,
            bit_depth_luma: 8,
            bit_depth_chroma: 8,
            interlaced: false,
            profile_idc: 1,
            color: assembly_color::ColorInfo::REC709,
            par: (1, 1),
            reorder: 0,
        };
        // CRA (21) then a length that runs past the end
        let s = [0, 0, 0, 2, 21 << 1, 1, 0xff, 0xff, 0xff, 0xff, 1];
        assert_eq!(info.nal_types(&s), vec![21]);
        assert!(info.is_irap(&s));
        assert!(!info.is_irap(&[0, 0, 0, 2, 1 << 1, 1]));
    }
}
