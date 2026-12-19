//! AVI media source (RIFF `AVI `, with OpenDML `AVIX` continuation RIFFs), GOP-aware video via
//! [`crate::gop`].
//!
//! Written from the Microsoft AVI RIFF reference (`avih` / `strh` / `strf` / `movi` / `idx1`) and
//! the OpenDML AVI File Format Extensions 1.02 (`AVIX`).
//!
//! - Video: H.264 (Annex B, presentation order from the slice headers' picture order counts, as
//!   AVI stores frames in decode order without timestamps) and Motion JPEG. Other codings (MPEG-4
//!   Part 2 / DivX / Xvid…) open with their audio and report the video as unsupported. An empty
//!   video chunk is a dropped frame: the previous picture is held.
//! - Audio: PCM (integer / float), MPEG audio (MP3 / MP2) and AC-3, one packet per chunk, timed by
//!   the stream header (`dwSampleSize` 0: `dwScale / dwRate` per chunk; else by byte count).
//! - Keyframes from `idx1` flags; without an index, from the samples (every MJPEG frame; H.264
//!   IDR pictures).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_isobmff::{CodecConfig, FourCc, PcmConfig, SampleEntry};
use assembly_media::{AudioStreamInfo, FrameRequest, MediaError, MediaInfo, MediaKind, MediaSource, SharedSource, VideoStreamInfo};
use assembly_time::{FrameRate, Tick};

use crate::audio::{PacketDecoder, decode_pcm};
use crate::gop::{GopCache, VideoSamples};
use crate::video::VideoDecoder;
use crate::{CodecError, make_video_decoder};

pub fn sniff(b: &[u8]) -> bool {
    b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"AVI "
}

/// Chunks indexed per stream; caps a hostile file's tables.
const MAX_CHUNKS: usize = 20_000_000;

#[derive(Clone, Copy, Debug, Default)]
struct Chunk {
    offset: u64,
    size: u32,
}

#[derive(Clone, Debug, Default)]
struct Stream {
    kind: [u8; 4],
    handler: [u8; 4],
    scale: u32,
    rate: u32,
    sample_size: u32,
    /// `strf` payload (BITMAPINFOHEADER / WAVEFORMATEX).
    format: Vec<u8>,
    chunks: Vec<Chunk>,
}

impl Stream {
    fn u16_at(&self, at: usize) -> u32 {
        self.format.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32)
    }
    fn u32_at(&self, at: usize) -> u32 {
        self.format.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// BITMAPINFOHEADER biCompression.
    fn compression(&self) -> [u8; 4] {
        self.format.get(16..20).and_then(|b| b.try_into().ok()).unwrap_or(self.handler)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VCodec {
    H264,
    Mjpeg,
    Other,
}

fn vcodec(fourcc: [u8; 4]) -> VCodec {
    match &fourcc.to_ascii_uppercase()[..] {
        b"H264" | b"X264" | b"AVC1" | b"DAVC" | b"VSSH" => VCodec::H264,
        b"MJPG" | b"AVRN" | b"JPEG" | b"DMB1" | b"LJPG" => VCodec::Mjpeg,
        _ => VCodec::Other,
    }
}

/// DivX / Xvid and other MPEG-4 Part 2 visual fourccs.
fn is_mpeg4_part2(fourcc: [u8; 4]) -> bool {
    matches!(&fourcc.to_ascii_uppercase()[..], b"XVID" | b"DIVX" | b"DX50" | b"FMP4" | b"MP4V")
}

/// An MP4 `mp4v` sample entry for MPEG-4 Part 2 video stored in AVI, as the platform decoders take
/// it: the decoder configuration (`esds` DecoderSpecificInfo) is the stream's headers (VOS / VO /
/// VOL), which AVI carries in-band at the start of the first frame, up to its first VOP.
fn mp4v_entry(first: &[u8], w: u16, h: u16) -> SampleEntry {
    let vop = first.windows(4).position(|x| x == [0, 0, 1, 0xb6]).unwrap_or(first.len());
    let dsi = first.get(..vop).unwrap_or_default();
    // descriptors with the 4-byte length form
    let desc = |tag: u8, body: &[u8]| {
        let n = u32::try_from(body.len()).unwrap_or(0);
        let mut d = vec![tag, 0x80 | ((n >> 21) & 0x7f) as u8, 0x80 | ((n >> 14) & 0x7f) as u8, 0x80 | ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8];
        d.extend_from_slice(body);
        d
    };
    // DecoderConfigDescriptor: objectTypeIndication 0x20 (MPEG-4 visual), streamType 4 (visual)
    let mut dcd = vec![0x20, (4 << 2) | 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    dcd.extend(desc(5, dsi));
    let mut es = vec![0, 1, 0]; // ES_ID 1, no flags
    es.extend(desc(4, &dcd));
    es.extend(desc(6, &[2])); // SLConfigDescriptor (MP4)
    let mut esds = vec![0, 0, 0, 0]; // version, flags
    esds.extend(desc(3, &es));
    // the 78 bytes of visual sample entry fields, then the `esds` child box
    let mut raw = vec![0u8; 78];
    raw.extend_from_slice(&u32::try_from(esds.len() + 8).unwrap_or(0).to_be_bytes());
    raw.extend_from_slice(b"esds");
    raw.extend_from_slice(&esds);
    let fourcc = FourCc(*b"mp4v");
    SampleEntry::video(fourcc, CodecConfig::Unknown { fourcc, raw }, w, h)
}

fn vcodec_name(fourcc: [u8; 4]) -> String {
    match vcodec(fourcc) {
        VCodec::H264 => "H.264".into(),
        VCodec::Mjpeg => "Motion JPEG".into(),
        VCodec::Other => match &fourcc.to_ascii_uppercase()[..] {
            _ if is_mpeg4_part2(fourcc) => "MPEG-4 Part 2".into(),
            _ => String::from_utf8_lossy(&fourcc).trim().to_string(),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ACodec {
    Pcm { bits: u16, float: bool },
    Mpeg { layer: u8 },
    Ac3,
}

/// WAVEFORMATEX(TENSIBLE) → codec (`wFormatTag`; the extensible sub-format's first two bytes).
/// Largest audio sample rate and channel count an AVI's WAVEFORMATEX may declare.
const MAX_AUDIO_RATE: u32 = 768_000;
const MAX_AUDIO_CHANNELS: u32 = 64;
/// Most source samples (all channels) one `audio` request decodes.
const MAX_AUDIO_REQUEST: u128 = 1 << 26;

fn acodec(s: &Stream) -> Option<ACodec> {
    let tag = match s.u16_at(0) {
        0xFFFE => s.u16_at(24),
        t => t,
    };
    let bits = s.u16_at(14) as u16;
    Some(match tag {
        1 if matches!(bits, 8 | 16 | 24 | 32) => ACodec::Pcm { bits, float: false },
        3 if matches!(bits, 32 | 64) => ACodec::Pcm { bits, float: true },
        0x50 => ACodec::Mpeg { layer: 2 },
        0x55 => ACodec::Mpeg { layer: 3 },
        0x2000 => ACodec::Ac3,
        _ => return None,
    })
}

fn rd(r: &crate::Src, offset: u64, len: usize) -> crate::Result<Vec<u8>> {
    let v = assembly_media::reader::read_range(&*r.0, offset, len).map_err(|e| CodecError::Container(e.to_string()))?;
    if v.len() < len {
        return Err(CodecError::Container("AVI: truncated".into()));
    }
    Ok(v)
}

fn le32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Stream number of a `movi` chunk id (`##dc`, `##db`, `##wb`, …).
fn chunk_stream(id: &[u8]) -> Option<usize> {
    let d = |c: u8| (c as char).to_digit(10);
    Some((d(*id.first()?)? * 10 + d(*id.get(1)?)?) as usize)
}

struct Parsed {
    streams: Vec<Stream>,
    /// Keyframe flags per stream from `idx1` (in chunk order), when the file has one.
    key_flags: Vec<Option<Vec<bool>>>,
}

/// Walk the RIFF tree: headers into streams, `movi` chunks into their stream's chunk list.
fn parse(r: &crate::Src) -> crate::Result<Parsed> {
    let len = r.0.len();
    let mut streams: Vec<Stream> = Vec::new();
    let mut idx1: Option<(u64, u32)> = None;
    let mut first_movi: Option<u64> = None;
    let mut total = 0usize;
    // (list start, list end) stack, iteratively: the RIFFs at the top level, LISTs inside them
    let mut stack: Vec<(u64, u64)> = vec![(0, len)];
    let mut steps = 0usize;
    while let Some((mut pos, end)) = stack.pop() {
        while pos.saturating_add(8) <= end {
            steps += 1;
            if steps > MAX_CHUNKS.saturating_mul(2) {
                return Err(CodecError::Container("AVI: too many chunks".into()));
            }
            let h = rd(r, pos, 8)?;
            let id: [u8; 4] = [h[0], h[1], h[2], h[3]];
            let size = le32(&h, 4) as u64;
            let body = pos + 8;
            let next = body.saturating_add(size).saturating_add(size & 1);
            match &id {
                b"RIFF" | b"LIST" => {
                    let kind = rd(r, body, 4)?;
                    let list_end = body.saturating_add(size).min(end);
                    if kind == b"movi" && first_movi.is_none() {
                        first_movi = Some(body);
                    }
                    if kind == b"strl" {
                        streams.push(Stream::default());
                    }
                    // descend after this list (stack: resume here later)
                    stack.push((next, end));
                    stack.push((body + 4, list_end));
                    break;
                }
                b"strh" => {
                    let b = rd(r, body, (size as usize).min(64))?;
                    if let Some(s) = streams.last_mut() {
                        s.kind = b.get(0..4).and_then(|x| x.try_into().ok()).unwrap_or_default();
                        s.handler = b.get(4..8).and_then(|x| x.try_into().ok()).unwrap_or_default();
                        s.scale = le32(&b, 20);
                        s.rate = le32(&b, 24);
                        s.sample_size = le32(&b, 44);
                    }
                }
                b"strf" => {
                    let b = rd(r, body, (size as usize).min(4096))?;
                    if let Some(s) = streams.last_mut() {
                        s.format = b;
                    }
                }
                b"idx1" => idx1 = Some((body, size.min(u32::MAX as u64) as u32)),
                _ => {
                    if let Some(si) = chunk_stream(&id)
                        && first_movi.is_some()
                        && let Some(s) = streams.get_mut(si)
                    {
                        total += 1;
                        if total > MAX_CHUNKS {
                            return Err(CodecError::Container("AVI: too many chunks".into()));
                        }
                        s.chunks.push(Chunk { offset: body, size: size.min(u32::MAX as u64) as u32 });
                    }
                }
            }
            pos = next;
        }
    }
    // idx1 keyframe flags (AVIIF_KEYFRAME), entries in the same order as the first RIFF's chunks
    let mut key_flags = vec![None; streams.len()];
    if let Some((at, size)) = idx1 {
        let b = rd(r, at, (size as usize).min(MAX_CHUNKS * 16))?;
        let mut flags: Vec<Vec<bool>> = vec![Vec::new(); streams.len()];
        for e in b.chunks_exact(16) {
            if let Some(f) = chunk_stream(&e[..2]).and_then(|s| flags.get_mut(s)) {
                f.push(le32(e, 4) & 0x10 != 0);
            }
        }
        for (k, f) in key_flags.iter_mut().zip(flags) {
            *k = Some(f);
        }
    }
    Ok(Parsed { streams, key_flags })
}

struct AudioState {
    decoder: Option<PacketDecoder>,
    packets: HashMap<usize, Arc<Vec<Vec<f32>>>>,
    order: Vec<usize>,
    last_decoded: Option<usize>,
}

pub struct AviSource {
    info: MediaInfo,
    bytes: crate::Src,
    video_stream: Option<Stream>,
    vcodec: VCodec,
    /// Non-empty video chunks (decode order) and their presentation positions.
    vsamples: Vec<Chunk>,
    vpts: Vec<i64>,
    vsync: Vec<bool>,
    /// Display slot → sample (empty chunks hold the previous picture).
    vorder: Vec<usize>,
    video: GopCache,
    audio_stream: Option<(Stream, ACodec)>,
    /// Audio packet start positions in source sample frames.
    audio_starts: Vec<i64>,
    audio: Mutex<AudioState>,
}

impl AviSource {
    pub fn open(name: &str, bytes: Arc<[u8]>) -> crate::Result<Self> {
        Self::open_reader(name, Arc::new(assembly_media::reader::MemReader(bytes)))
    }

    /// Open from a random-access reader: chunk headers and the index are read now, samples on demand.
    pub fn open_reader(name: &str, reader: assembly_media::SharedReader) -> crate::Result<Self> {
        let bytes = crate::Src(reader);
        let Parsed { streams, key_flags } = parse(&bytes)?;
        let vi = streams.iter().position(|s| &s.kind == b"vids" && !s.chunks.is_empty());
        let ai = streams.iter().position(|s| &s.kind == b"auds" && !s.chunks.is_empty() && acodec(s).is_some());
        if vi.is_none() && ai.is_none() {
            return Err(CodecError::Unsupported("AVI: no playable video or audio stream".into()));
        }
        let mut info_video = None;
        let (mut vsamples, mut vpts, mut vsync, mut vorder) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut vc = VCodec::Other;
        let mut duration = Tick::ZERO;
        if let Some(vi) = vi {
            let s = &streams[vi];
            vc = vcodec(s.compression());
            let flags = key_flags.get(vi).cloned().flatten();
            for (k, c) in s.chunks.iter().enumerate() {
                if c.size > 0 {
                    vsamples.push(*c);
                    vsync.push(flags.as_ref().and_then(|f| f.get(k).copied()));
                }
                vorder.push(vsamples.len().saturating_sub(1));
            }
            // the start of each picture (parameter sets, slice header): 4 KB of every chunk when the
            // index has no keyframe flags (key pictures are found by NAL type), else 4 KB of key
            // chunks (SPS / PPS / SEI ahead of the slice) and 512 bytes of the others (slice header)
            // ponytail: still one small read per chunk for H.264 picture order; read the index'd
            // chunk ranges in batches if long AVIs open slowly
            let heads = |all: bool| -> Vec<Vec<u8>> {
                vsamples
                    .iter()
                    .zip(&vsync)
                    .map(|(c, k)| {
                        let n = if all || k.unwrap_or(true) { 4096 } else { 512 };
                        rd(&bytes, c.offset, (c.size as usize).min(n)).unwrap_or_default()
                    })
                    .collect()
            };
            let mut sync: Vec<bool> = match vc {
                VCodec::Mjpeg => vec![true; vsamples.len()],
                _ => vsync.iter().map(|f| f.unwrap_or(false)).collect(),
            };
            if vc == VCodec::H264 {
                let h = heads(vsync.iter().any(Option::is_none));
                if vsync.iter().any(Option::is_none) {
                    sync = h.iter().map(|x| assembly_bitstream::annexb_nals(x).iter().any(|n| n.first().is_some_and(|b| b & 0x1f == 5))).collect();
                }
                match crate::mxf::avc_presentation_order(&h) {
                    Some(p) => {
                        // dropped-frame chunks can't be placed among reordered pictures: one slot each
                        let mut order = vec![0usize; p.len()];
                        for (s, &d) in p.iter().enumerate() {
                            if let Some(o) = usize::try_from(d).ok().and_then(|d| order.get_mut(d)) {
                                *o = s;
                            }
                        }
                        vorder = order;
                        vpts = p;
                    }
                    None => log::warn!("{name}: unreadable H.264 picture order, using stored order"),
                }
            }
            if vpts.len() != vsamples.len() {
                vpts = (0..vsamples.len() as i64).collect();
            }
            if let Some(first) = sync.first_mut() {
                *first = true;
            }
            vsync = sync.into_iter().map(Some).collect();
            let rate = if s.scale > 0 && s.rate > 0 { FrameRate::new(s.rate as i64, s.scale as i64) } else { FrameRate::FPS_25 };
            let (w, h) = (s.u32_at(4), (s.u32_at(8) as i32).unsigned_abs());
            let fourcc = s.compression();
            let color = assembly_color::ColorInfo { matrix: assembly_frame::default_matrix(w, h), ..assembly_color::ColorInfo::REC709 };
            let secs = vorder.len() as f64 / rate.as_f64().max(1e-9);
            let bytes_total: u64 = vsamples.iter().map(|c| c.size as u64).sum();
            info_video = Some(VideoStreamInfo {
                width: w,
                height: h,
                frame_rate: rate,
                par: (1, 1),
                // MPEG-4 Part 2: a platform decoder may take it (`video_unsupported` says)
                codec: if vc == VCodec::Other && !is_mpeg4_part2(fourcc) { format!("{} (unsupported)", vcodec_name(fourcc)) } else { vcodec_name(fourcc) },
                pixel_format: String::new(),
                color,
                has_alpha: false,
                bitrate: (secs > 0.0).then(|| (bytes_total as f64 * 8.0 / secs) as u64),
                hdr: None,
            });
            duration = rate.tick_of(vorder.len() as i64);
        }
        let mut info_audio = None;
        let mut audio_starts = Vec::new();
        let mut audio_stream = None;
        // WAVEFORMATEX values are hostile: an absurd rate / channel count would size huge buffers
        let ai = ai.filter(|&ai| {
            let (rate, channels) = (streams[ai].u32_at(4), streams[ai].u16_at(2));
            let ok = (1..=MAX_AUDIO_RATE).contains(&rate) && (1..=MAX_AUDIO_CHANNELS).contains(&channels);
            if !ok {
                log::warn!("{name}: AVI audio left out ({rate} Hz, {channels} channels)");
            }
            ok
        });
        if let Some(ai) = ai {
            let s = streams[ai].clone();
            let codec = acodec(&s).ok_or_else(|| CodecError::Unsupported("AVI audio".into()))?;
            let rate = s.u32_at(4).max(1);
            let channels = s.u16_at(2).max(1);
            let (scale, srate) = (s.scale.max(1) as i128, s.rate.max(1) as i128);
            let mut units = 0i128;
            for c in &s.chunks {
                audio_starts.push((units * scale * rate as i128 / srate) as i64);
                units += c.size.checked_div(s.sample_size).map_or(1, |n| n as i128);
            }
            let total = (units * scale * rate as i128 / srate) as i64;
            if info_video.is_none() {
                duration = Tick::from_units(total, rate as i64);
            }
            let (name, bits) = match codec {
                ACodec::Pcm { bits, float } => (format!("PCM {bits}-bit{}", if float { " float" } else { "" }), Some(bits as u32)),
                ACodec::Mpeg { layer: 3 } => ("MP3".into(), None),
                ACodec::Mpeg { .. } => ("MPEG Audio".into(), None),
                ACodec::Ac3 => ("AC-3".into(), None),
            };
            info_audio = Some(AudioStreamInfo { sample_rate: rate, channels, codec: name, bits_per_sample: bits });
            audio_stream = Some((s, codec));
        }
        let info = MediaInfo {
            name: name.to_string(),
            kind: if info_video.is_some() { MediaKind::Movie } else { MediaKind::AudioOnly },
            duration,
            video: info_video,
            audio: info_audio,
            container: "AVI".into(),
            start_timecode: None,
            file_size: Some(bytes.0.len()),
        };
        Ok(Self {
            info,
            bytes,
            video_stream: vi.map(|i| streams[i].clone()),
            vcodec: vc,
            vsamples,
            vpts,
            vsync: vsync.into_iter().map(|s| s.unwrap_or(false)).collect(),
            vorder,
            video: GopCache::new(None),
            audio_stream,
            audio_starts,
            audio: Mutex::new(AudioState { decoder: None, packets: HashMap::new(), order: Vec::new(), last_decoded: None }),
        })
    }

    fn audio_packet(&self, st: &mut AudioState, i: usize) -> crate::Result<Arc<Vec<Vec<f32>>>> {
        if let Some(p) = st.packets.get(&i) {
            return Ok(p.clone());
        }
        let (s, codec) = self.audio_stream.as_ref().ok_or_else(|| CodecError::Unsupported("no audio".into()))?;
        let read = |k: usize| -> crate::Result<Vec<u8>> {
            let c = s.chunks.get(k).ok_or_else(|| CodecError::Container("AVI: no such audio chunk".into()))?;
            rd(&self.bytes, c.offset, c.size as usize)
        };
        let ch = self.info.audio.as_ref().map_or(2, |a| a.channels as usize);
        let data = read(i)?;
        let decoded = match *codec {
            ACodec::Pcm { bits, float } => {
                let cfg = PcmConfig { bits, float, big_endian: false, signed: bits > 8, channels: ch as u32, sample_rate: 0.0 };
                decode_pcm(&data, &cfg)
            }
            _ => {
                if st.decoder.is_none() {
                    let rate = self.info.audio.as_ref().map_or(48_000, |a| a.sample_rate);
                    st.decoder = Some(match *codec {
                        ACodec::Mpeg { layer } => PacketDecoder::mpeg_audio(layer, rate)?,
                        _ => PacketDecoder::ac3()?,
                    });
                }
                let d = st.decoder.as_mut().ok_or_else(|| CodecError::Decode("no audio decoder".into()))?;
                // non-sequential access: reset and prime with the previous packet (MP3 bit reservoir)
                if st.last_decoded.is_none_or(|l| l + 1 != i) {
                    d.reset();
                    if let Some(prev) = i.checked_sub(1).and_then(|k| read(k).ok()) {
                        let _ = d.decode(&prev, 0);
                    }
                }
                st.last_decoded = Some(i);
                d.decode(&data, self.audio_starts.get(i).copied().unwrap_or(0).max(0) as u64).unwrap_or_else(|_| vec![Vec::new(); ch])
            }
        };
        let p = Arc::new(decoded);
        st.packets.insert(i, p.clone());
        st.order.push(i);
        if st.order.len() > 4096 {
            let old = st.order.remove(0);
            st.packets.remove(&old);
        }
        Ok(p)
    }
}

/// The AVI video stream as a [`VideoSamples`] table (pts in display positions).
struct AviVideo<'a> {
    src: &'a AviSource,
}

impl VideoSamples for AviVideo<'_> {
    fn count(&self) -> usize {
        self.src.vsamples.len()
    }
    fn pts(&self, i: usize) -> i64 {
        self.src.vpts.get(i).copied().unwrap_or(0)
    }
    fn sync_before(&self, i: usize) -> usize {
        let mut k = i.min(self.src.vsync.len().saturating_sub(1));
        while k > 0 && !self.src.vsync.get(k).copied().unwrap_or(false) {
            k -= 1;
        }
        // a leading picture of an open GOP (stored after its random-access picture, shown before
        // it) is predicted from the previous GOP too
        if k > 0 && self.pts(i) < self.pts(k) { self.sync_before(k - 1) } else { k }
    }
    fn sample_at(&self, t: i64) -> Option<usize> {
        let slots = &self.src.vorder;
        usize::try_from(t).ok().map(|t| t.min(slots.len().saturating_sub(1))).and_then(|t| slots.get(t).copied())
    }
    fn read(&self, i: usize) -> crate::Result<Vec<u8>> {
        let c = self.src.vsamples.get(i).ok_or_else(|| CodecError::Container("AVI: no such video chunk".into()))?;
        rd(&self.src.bytes, c.offset, c.size as usize)
    }
    fn make_decoder(&self) -> crate::Result<Box<dyn VideoDecoder>> {
        let v = self.src.info.video.as_ref().ok_or_else(|| CodecError::Unsupported("no video".into()))?;
        let (w, h) = (v.width.min(u16::MAX as u32) as u16, v.height.min(u16::MAX as u32) as u16);
        match self.src.vcodec {
            VCodec::H264 => Ok(Box::new(crate::video::H264Decoder::annexb())),
            VCodec::Mjpeg => make_video_decoder(&SampleEntry::jpeg(w, h)),
            VCodec::Other => {
                // a registered (platform) decoder may take it; otherwise "no decoder"
                let fourcc = FourCc(self.src.video_stream.as_ref().map_or(*b"    ", Stream::compression));
                if is_mpeg4_part2(fourcc.0) {
                    let first = if self.count() > 0 { self.read(0)? } else { Vec::new() };
                    return make_video_decoder(&mp4v_entry(&first, w, h));
                }
                make_video_decoder(&SampleEntry::video(fourcc, CodecConfig::Unknown { fourcc, raw: Vec::new() }, w, h))
            }
        }
    }
}

impl MediaSource for AviSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn video_unsupported(&self) -> Option<String> {
        self.info.video.as_ref()?;
        match (AviVideo { src: self }).make_decoder() {
            Err(CodecError::Unsupported(why)) => Some(why),
            _ => None,
        }
    }

    fn video_frame(&self, req: FrameRequest) -> Result<Arc<VideoFrame>, MediaError> {
        let v = self.info.video.as_ref().ok_or(MediaError::NoStream("video"))?;
        if self.vorder.is_empty() {
            return Err(MediaError::Decode("AVI: no pictures".into()));
        }
        let f = v.frame_rate.frame_at(req.time.max(Tick::ZERO));
        let late = assembly_media::cancel::catch_up().map(|m| v.frame_rate.frame_at(req.time - m));
        let frame = self.video.frame_late(&AviVideo { src: self }, f, late)?;
        Ok(frame)
    }

    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> Result<AudioBuffer, MediaError> {
        let ainfo = self.info.audio.as_ref().ok_or(MediaError::NoStream("audio"))?;
        let src_rate = ainfo.sample_rate;
        let ch = ainfo.channels.max(1) as usize;
        let ratio = src_rate as f64 / sample_rate.max(1) as f64;
        let s0 = (start as f64 * ratio).floor() as i64;
        let need = ((frames as f64 * ratio).ceil() as i64).saturating_add(2);
        if need.max(0) as u128 * ch as u128 > MAX_AUDIO_REQUEST {
            return Err(MediaError::Decode(format!("AVI audio: {frames} frames at {sample_rate} Hz is too large a request")));
        }
        let mut src: Vec<Vec<f32>> = vec![vec![0.0; need.max(0) as usize]; ch];
        let mut st = self.audio.lock().unwrap_or_else(|e| e.into_inner());
        let mut i = self.audio_starts.partition_point(|&x| x <= s0).saturating_sub(1);
        while let Some(&pk_start) = self.audio_starts.get(i) {
            if pk_start >= s0.saturating_add(need) {
                break;
            }
            let pk = self.audio_packet(&mut st, i)?;
            for (c, dst) in src.iter_mut().enumerate() {
                let Some(chan) = pk.get(c.min(pk.len().saturating_sub(1))) else { continue };
                for (k, v) in chan.iter().enumerate() {
                    let pos = pk_start + k as i64 - s0;
                    if pos >= 0 && (pos as usize) < dst.len() {
                        dst[pos as usize] = *v;
                    }
                }
            }
            i += 1;
        }
        drop(st);
        let frac = s0 as f64 - start as f64 * ratio;
        let mut out = AudioBuffer::silence(sample_rate, ch, frames);
        for k in 0..frames {
            let pos = k as f64 * ratio - frac;
            let i0 = pos.floor().max(0.0) as usize;
            let f = (pos - i0 as f64) as f32;
            for c in 0..ch {
                let a = src[c].get(i0).copied().unwrap_or(0.0);
                let b = src[c].get(i0 + 1).copied().unwrap_or(a);
                out.channels[c][k] = a + (b - a) * f;
            }
        }
        Ok(out)
    }
}

pub fn opener(name: &str, bytes: Arc<[u8]>) -> Option<Result<SharedSource, MediaError>> {
    if !sniff(&bytes) {
        return None;
    }
    Some(AviSource::open(name, bytes).map(|s| Arc::new(s) as SharedSource).map_err(Into::into))
}

/// [`assembly_media::ReaderOpener`] for AVI.
pub fn reader_opener(name: &str, head: &[u8], reader: &assembly_media::SharedReader) -> Option<Result<SharedSource, MediaError>> {
    if !sniff(head) {
        return None;
    }
    Some(AviSource::open_reader(name, reader.clone()).map(|s| Arc::new(s) as SharedSource).map_err(Into::into))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.extend((body.len() as u32).to_le_bytes());
        v.extend(body);
        if body.len() % 2 == 1 {
            v.push(0);
        }
        v
    }
    fn list(kind: &[u8; 4], items: &[Vec<u8>]) -> Vec<u8> {
        let mut body = kind.to_vec();
        items.iter().for_each(|i| body.extend(i));
        chunk(b"LIST", &body)
    }
    fn strh(kind: &[u8; 4], handler: &[u8; 4], scale: u32, rate: u32, sample_size: u32) -> Vec<u8> {
        let mut b = vec![0u8; 56];
        b[0..4].copy_from_slice(kind);
        b[4..8].copy_from_slice(handler);
        b[20..24].copy_from_slice(&scale.to_le_bytes());
        b[24..28].copy_from_slice(&rate.to_le_bytes());
        b[44..48].copy_from_slice(&sample_size.to_le_bytes());
        chunk(b"strh", &b)
    }

    /// A 25 fps "XVID" video stream (3 frames, the middle one dropped) + 16-bit stereo PCM at 8 kHz.
    fn avi() -> Vec<u8> {
        let mut bih = vec![0u8; 40];
        bih[4..8].copy_from_slice(&64u32.to_le_bytes());
        bih[8..12].copy_from_slice(&(-32i32).to_le_bytes());
        bih[16..20].copy_from_slice(b"XVID");
        // WAVEFORMATEX: PCM, 2 ch, 8000 Hz, 32000 B/s, align 4, 16 bits
        let mut wfx = vec![0u8; 16];
        wfx[0..2].copy_from_slice(&1u16.to_le_bytes());
        wfx[2..4].copy_from_slice(&2u16.to_le_bytes());
        wfx[4..8].copy_from_slice(&8000u32.to_le_bytes());
        wfx[8..12].copy_from_slice(&32000u32.to_le_bytes());
        wfx[12..14].copy_from_slice(&4u16.to_le_bytes());
        wfx[14..16].copy_from_slice(&16u16.to_le_bytes());
        let hdrl = list(
            b"hdrl",
            &[
                chunk(b"avih", &[0; 56]),
                list(b"strl", &[strh(b"vids", b"XVID", 1, 25, 0), chunk(b"strf", &bih)]),
                list(b"strl", &[strh(b"auds", &[0; 4], 1, 8000, 4), chunk(b"strf", &wfx)]),
            ],
        );
        // 320 frames (40 ms) of PCM per chunk: left = +0.5, right = -0.5
        let pcm: Vec<u8> = (0..320).flat_map(|_| [16384i16.to_le_bytes(), (-16384i16).to_le_bytes()].concat()).collect();
        let movi = list(b"movi", &[chunk(b"00dc", &[1, 2, 3]), chunk(b"01wb", &pcm), chunk(b"00dc", &[]), chunk(b"01wb", &pcm), chunk(b"00dc", &[4, 5])]);
        let mut riff = b"AVI ".to_vec();
        riff.extend(hdrl);
        riff.extend(movi);
        chunk(b"RIFF", &riff)
    }

    /// Hostile WAVEFORMATEX (4 GHz, 65535 channels) used to size a terabyte buffer and abort on
    /// the first audio request: the audio stream is left out and the video still opens; requests
    /// too large for any real rate are refused instead of allocated.
    #[test]
    fn absurd_audio_parameters_are_refused_not_allocated() {
        let good = avi();
        let at = good.windows(8).position(|w| w == [1, 0, 2, 0, 0x40, 0x1f, 0, 0]).expect("WAVEFORMATEX");
        let mut bad = good.clone();
        bad[at + 2..at + 4].copy_from_slice(&u16::MAX.to_le_bytes());
        bad[at + 4..at + 8].copy_from_slice(&4_000_000_000u32.to_le_bytes());
        let s = AviSource::open("bad.avi", bad.into()).expect("the video still opens");
        assert!(s.info().audio.is_none() && s.info().video.is_some());
        assert!(s.audio(0, 1 << 20, 48_000).is_err());
        let s = AviSource::open("t.avi", good.into()).unwrap();
        assert!(s.audio(0, usize::MAX >> 8, 1).is_err(), "a request beyond any real buffer is refused");
        assert!(s.audio(0, 640, 8000).is_ok());
    }

    #[test]
    fn opens_streams_timing_and_pcm() {
        let s = AviSource::open("t.avi", avi().into()).expect("open");
        let v = s.info().video.clone().expect("video");
        assert_eq!((v.width, v.height, v.frame_rate), (64, 32, FrameRate::new(25, 1)));
        assert_eq!(v.codec, "MPEG-4 Part 2");
        // no decoder for it in this crate's tests: the "unsupported format" slate
        let why = s.video_unsupported().expect("no decoder");
        assert!(why.contains("MPEG-4 Part 2 (DivX / Xvid)"), "{why}");
        assert_eq!(s.info().duration, FrameRate::new(25, 1).tick_of(3));
        // the dropped frame holds the first picture
        assert_eq!(s.vorder, vec![0, 0, 1]);
        let a = s.audio(0, 640, 8000).expect("audio");
        assert_eq!(a.channels.len(), 2);
        assert!(a.channels[0].iter().all(|&x| (x - 0.5).abs() < 1e-6) && a.channels[1].iter().all(|&x| (x + 0.5).abs() < 1e-6));
    }

    #[test]
    fn hostile_files_never_panic() {
        let b = avi();
        for cut in (0..b.len()).step_by(7) {
            if let Ok(s) = AviSource::open("t.avi", b[..cut].to_vec().into()) {
                let _ = s.audio(0, 100, 48_000);
                let _ = s.video_frame(FrameRequest::full(Tick::ZERO));
            }
        }
        for i in 0..b.len() {
            let mut m = b.clone();
            m[i] ^= 0xA5;
            if let Ok(s) = AviSource::open("t.avi", m.into()) {
                let _ = s.audio(0, 100, 48_000);
                let _ = s.video_frame(FrameRequest::full(Tick::ZERO));
            }
        }
    }
}
