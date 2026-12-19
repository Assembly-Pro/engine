//! YUV4MPEG2 (`.y4m`): a text header, then `FRAME` + planar Y'CbCr per picture. 8-16 bit, 4:2:0 /
//! 4:2:2 / 4:4:4 / mono. Frames are read on demand through the reader (raw video files are big).

use std::sync::Arc;

use assembly_color::{ColorInfo, Range};
use assembly_frame::{AudioBuffer, Chroma, PixelData, VideoFrame};
use assembly_media::{FrameRequest, MediaError, MediaInfo, MediaKind, MediaSource, SharedReader, SharedSource, VideoStreamInfo};
use assembly_time::{FrameRate, Tick};

use crate::CodecError;

const MAGIC: &[u8] = b"YUV4MPEG2 ";

pub fn sniff(b: &[u8]) -> bool {
    b.starts_with(MAGIC)
}

pub struct Y4mSource {
    reader: SharedReader,
    info: MediaInfo,
    /// Byte offset of each frame's pixel data.
    frames: Vec<u64>,
    width: usize,
    height: usize,
    /// None = monochrome.
    chroma: Option<Chroma>,
    bits: u32,
    color: ColorInfo,
}

/// One header line from `at` (without the newline) and the offset after it.
fn line(r: &SharedReader, at: u64) -> crate::Result<(String, u64)> {
    let mut out = Vec::new();
    let mut pos = at;
    loop {
        let n = (r.len().saturating_sub(pos)).min(256) as usize;
        if n == 0 {
            return Err(CodecError::Container("y4m: header line without end".into()));
        }
        let mut buf = vec![0u8; n];
        r.read_at(pos, &mut buf).map_err(|e| CodecError::Container(e.to_string()))?;
        if let Some(i) = buf.iter().position(|&b| b == b'\n') {
            out.extend_from_slice(&buf[..i]);
            return Ok((String::from_utf8_lossy(&out).into_owned(), pos + i as u64 + 1));
        }
        out.extend_from_slice(&buf);
        pos += n as u64;
        if out.len() > 64 << 10 {
            return Err(CodecError::Container("y4m: header line too long".into()));
        }
    }
}

impl Y4mSource {
    pub fn open_reader(name: &str, reader: SharedReader) -> crate::Result<Self> {
        let (header, mut pos) = line(&reader, 0)?;
        let (mut w, mut h, mut rate, mut par, mut cs, mut interlace, mut full) =
            (0usize, 0usize, FrameRate::FPS_25, (1u32, 1u32), "420jpeg".to_string(), 'p', false);
        let ratio = |v: &str| v.split_once(':').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)));
        for tok in header.split_ascii_whitespace().skip(1) {
            let (k, v) = tok.split_at(1);
            match k {
                "W" => w = v.parse().unwrap_or(0),
                "H" => h = v.parse().unwrap_or(0),
                "F" => {
                    if let Some((n, d)) = ratio(v).filter(|r| r.0 > 0 && r.1 > 0) {
                        rate = FrameRate::new(n as i64, d as i64);
                    }
                }
                "A" => {
                    if let Some(r) = ratio(v).filter(|r| r.0 > 0 && r.1 > 0) {
                        par = r;
                    }
                }
                "C" => cs = v.to_string(),
                "I" => interlace = v.chars().next().unwrap_or('p'),
                "X" => full |= v.eq_ignore_ascii_case("COLORRANGE=FULL"),
                _ => {}
            }
        }
        if w == 0 || h == 0 || w > 1 << 15 || h > 1 << 15 {
            return Err(CodecError::Container(format!("y4m: bad frame size {w}x{h}")));
        }
        let (chroma, bits) = match cs.as_str() {
            "420jpeg" | "420paldv" | "420mpeg2" | "420" => (Some(Chroma::C420), 8),
            "422" => (Some(Chroma::C422), 8),
            "444" => (Some(Chroma::C444), 8),
            "mono" => (None, 8),
            other => {
                let (sub, depth) = other.split_once('p').ok_or_else(|| CodecError::Unsupported(format!("y4m colour space {other}")))?;
                let bits: u32 = depth.parse().map_err(|_| CodecError::Unsupported(format!("y4m colour space {other}")))?;
                let c = match sub {
                    "420" => Some(Chroma::C420),
                    "422" => Some(Chroma::C422),
                    "444" => Some(Chroma::C444),
                    "mono" => None,
                    _ => return Err(CodecError::Unsupported(format!("y4m colour space {other}"))),
                };
                if !(9..=16).contains(&bits) {
                    return Err(CodecError::Unsupported(format!("y4m colour space {other}")));
                }
                (c, bits)
            }
        };
        let bps = if bits > 8 { 2 } else { 1 };
        let (cw, ch) = match chroma {
            Some(c) => {
                let (sx, sy) = c.shifts();
                (w.div_ceil(1 << sx), h.div_ceil(1 << sy))
            }
            None => (0, 0),
        };
        let frame_size = ((w * h + 2 * cw * ch) * bps) as u64;
        let mut frames = Vec::new();
        while pos + 5 < reader.len() {
            let (fh, data) = line(&reader, pos)?;
            if !fh.starts_with("FRAME") || data + frame_size > reader.len() {
                break;
            }
            frames.push(data);
            pos = data + frame_size;
        }
        if frames.is_empty() {
            return Err(CodecError::Container("y4m: no frames".into()));
        }
        let mut color = crate::video::vui_color(w as u32, h as u32, 2, 2, 2, full);
        if full {
            color.range = Range::Full;
        }
        let sub = match chroma {
            Some(Chroma::C420) => "4:2:0",
            Some(Chroma::C422) => "4:2:2",
            Some(Chroma::C444) => "4:4:4",
            None => "mono",
        };
        let field = match interlace {
            't' => ", interlaced (upper field first)",
            'b' => ", interlaced (lower field first)",
            _ => "",
        };
        let info = MediaInfo {
            name: name.to_string(),
            kind: MediaKind::Movie,
            duration: rate.tick_of(frames.len() as i64),
            video: Some(VideoStreamInfo {
                width: w as u32,
                height: h as u32,
                frame_rate: rate,
                par,
                codec: "Uncompressed (YUV4MPEG2)".into(),
                pixel_format: format!("YUV {sub} {bits}-bit{field}"),
                color,
                has_alpha: false,
                bitrate: None,
                hdr: None,
            }),
            audio: None,
            container: "YUV4MPEG2".into(),
            start_timecode: None,
            file_size: Some(reader.len()),
        };
        Ok(Self { reader, info, frames, width: w, height: h, chroma, bits, color })
    }

    fn frame(&self, i: usize) -> crate::Result<VideoFrame> {
        let (w, h) = (self.width, self.height);
        let (cw, ch, chroma) = match self.chroma {
            Some(c) => {
                let (sx, sy) = c.shifts();
                (w.div_ceil(1 << sx), h.div_ceil(1 << sy), c)
            }
            // mono: neutral 4:2:0 chroma
            None => (w.div_ceil(2), h.div_ceil(2), Chroma::C420),
        };
        let bps = if self.bits > 8 { 2 } else { 1 };
        let csize = if self.chroma.is_some() { cw * ch } else { 0 };
        let mut buf = vec![0u8; (w * h + 2 * csize) * bps];
        self.reader.read_at(self.frames[i], &mut buf).map_err(|e| CodecError::Decode(e.to_string()))?;
        let (ys, us) = (w * h * bps, csize * bps);
        let data = if bps == 1 {
            let plane = |a: usize, n: usize| if n == 0 { Arc::new(vec![128u8; cw * ch]) } else { Arc::new(buf[a..a + n].to_vec()) };
            PixelData::Yuv8 { planes: [plane(0, ys), plane(ys, us), plane(ys + us, us)], chroma, alpha: None }
        } else {
            let mid = 1u16 << (self.bits - 1);
            let plane = |a: usize, n: usize| {
                if n == 0 { Arc::new(vec![mid; cw * ch]) } else { Arc::new(buf[a..a + n].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()) }
            };
            PixelData::Yuv16 { planes: [plane(0, ys), plane(ys, us), plane(ys + us, us)], chroma, bits: self.bits, alpha: None }
        };
        let par = self.info.video.as_ref().map_or((1, 1), |v| v.par);
        Ok(VideoFrame { width: w as u32, height: h as u32, data, color: self.color, par, pts: Tick::ZERO })
    }
}

impl MediaSource for Y4mSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> Result<Arc<VideoFrame>, MediaError> {
        let i = self.info.frame_rate().frame_at(req.time.max(Tick::ZERO)).clamp(0, self.frames.len() as i64 - 1) as usize;
        Ok(Arc::new(self.frame(i)?.with_pts(self.info.frame_rate().tick_of(i as i64))))
    }
    fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> Result<AudioBuffer, MediaError> {
        Err(MediaError::NoStream("audio"))
    }
}

pub fn opener(name: &str, bytes: Arc<[u8]>) -> Option<Result<SharedSource, MediaError>> {
    if !sniff(&bytes) {
        return None;
    }
    let reader: SharedReader = Arc::new(assembly_media::reader::MemReader(bytes));
    Some(Y4mSource::open_reader(name, reader).map(|s| Arc::new(s) as SharedSource).map_err(Into::into))
}

/// [`assembly_media::ReaderOpener`] for `.y4m`.
pub fn reader_opener(name: &str, head: &[u8], reader: &SharedReader) -> Option<Result<SharedSource, MediaError>> {
    if !sniff(head) {
        return None;
    }
    Some(Y4mSource::open_reader(name, reader.clone()).map(|s| Arc::new(s) as SharedSource).map_err(Into::into))
}
