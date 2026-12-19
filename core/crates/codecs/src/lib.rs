//! The container + codec hub.
//!
//! - [`VideoDecoder`]: the trait every video codec implements (our own H.264/HEVC/VP9/ProRes/…, MJPEG, and
//!   OS hardware decoders registered by the platform layer). Factories are tried in registration
//!   order, so a hardware decoder can take precedence over the pure-Rust one.
//! - [`Mp4Source`]: a [`MediaSource`](assembly_media::MediaSource) over MP4/MOV using
//!   `assembly-isobmff`: GOP-aware random access (seek to the preceding sync sample and decode
//!   forward, caching every decoded frame of the GOP), sequential fast path for playback, and
//!   packet-cached audio decoding.
//! - [`MkvSource`], [`MxfSource`] (OP1a / OP-Atom: AVC, MPEG-2 incl. D-10 / XDCAM, VC-3, ProRes,
//!   PCM) and [`OggSource`] (Ogg Opus with granule-position seeking, Ogg Vorbis): the same
//!   GOP-aware video access and packet-cached audio.
//! - [`MpegSource`]: MPEG-2 transport streams (`.ts`, `.m2ts`, `.mts`), program streams (`.mpg`,
//!   `.vob`, `.mod`) and MPEG-1/2 video elementary streams: MPEG-1/2, H.264 and HEVC video; MPEG
//!   audio, AAC (ADTS / LATM), AC-3 and LPCM.
//! - [`AviSource`]: AVI / OpenDML (H.264, Motion JPEG; PCM, MP3, AC-3).
//! - [`y4m::Y4mSource`]: YUV4MPEG2 raw video (`.y4m`).
//! - [`AudioFileSource`]: standalone compressed audio files (MP3, FLAC, AIFF, …).
//! - [`openers`]: the openers to register with the engine's media pool.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod audio;
pub mod avi;
pub mod avif;
pub mod gop;
pub mod heif;
pub mod hw;
pub mod mkv;
pub mod mp4;
pub mod mpeg;
pub mod mxf;
pub mod ogg;
pub mod video;
pub mod y4m;

use std::sync::{Arc, RwLock};

pub use audio::AudioFileSource;
pub use avi::AviSource;
pub use gop::{GopStats, gop_stats};
pub use mkv::MkvSource;
pub use mp4::Mp4Source;
pub use mpeg::MpegSource;
pub use mxf::MxfSource;
pub use ogg::OggSource;
pub use video::{DecodedFrame, VideoDecoder, VideoDecoderFactory};

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("unsupported codec: {0}")]
    Unsupported(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("container: {0}")]
    Container(String),
    /// The frame is no longer wanted (`assembly_media::cancel`).
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, CodecError>;

impl From<CodecError> for assembly_media::MediaError {
    fn from(e: CodecError) -> Self {
        match e {
            CodecError::Unsupported(s) => assembly_media::MediaError::Unsupported(s),
            CodecError::Cancelled => assembly_media::MediaError::Cancelled,
            other => assembly_media::MediaError::Decode(other.to_string()),
        }
    }
}

/// Our own (pure-Rust) decoders, in the order they are tried.
const BUILTIN_FACTORIES: [VideoDecoderFactory; 10] = [
    video::h264_factory,
    video::hevc_factory,
    video::vp9_factory,
    video::av1_factory,
    video::prores_factory,
    video::dnx_factory,
    video::mjpeg_factory,
    video::png_factory,
    video::mpeg2_factory,
    video::uncompressed_factory,
];

fn factories() -> &'static RwLock<Vec<VideoDecoderFactory>> {
    static F: std::sync::OnceLock<RwLock<Vec<VideoDecoderFactory>>> = std::sync::OnceLock::new();
    F.get_or_init(|| RwLock::new(BUILTIN_FACTORIES.to_vec()))
}

/// Register a video decoder factory (tried before previously registered ones).
pub fn register_video_decoder(f: VideoDecoderFactory) {
    let mut g = factories().write().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|x| std::ptr::fn_addr_eq(*x, f)) {
        g.insert(0, f);
    }
}

/// Create a decoder for a sample entry.
pub fn make_video_decoder(entry: &assembly_isobmff::SampleEntry) -> Result<Box<dyn VideoDecoder>> {
    if let Some(why) = video::dovi_unsupported(entry) {
        return Err(CodecError::Unsupported(why));
    }
    let g = factories().read().unwrap_or_else(|e| e.into_inner());
    for f in g.iter() {
        if let Some(r) = f(entry) {
            return r;
        }
    }
    Err(CodecError::Unsupported(no_decoder(entry)))
}

/// Create one of our own (software) decoders for a sample entry, skipping registered factories:
/// what a hardware decoder falls back to when it fails mid-stream.
pub fn software_video_decoder(entry: &assembly_isobmff::SampleEntry) -> Result<Box<dyn VideoDecoder>> {
    if let Some(why) = video::dovi_unsupported(entry) {
        return Err(CodecError::Unsupported(why));
    }
    for f in BUILTIN_FACTORIES {
        if let Some(r) = f(entry) {
            return r;
        }
    }
    Err(CodecError::Unsupported(no_decoder(entry)))
}

/// Why there is no decoder for `entry`, naming the format (VP8 and MPEG-4 Part 2 / DivX / Xvid
/// have no software decoder; Part 2 decodes through the OS decoder on macOS).
fn no_decoder(entry: &assembly_isobmff::SampleEntry) -> String {
    let name = match &entry.codec {
        assembly_isobmff::CodecConfig::Unknown { fourcc, .. } => match &fourcc.0 {
            b"mp4v" | b"XVID" | b"xvid" | b"DIVX" | b"divx" | b"DX50" | b"FMP4" => "MPEG-4 Part 2 (DivX / Xvid)".to_string(),
            b"vp08" => "VP8".to_string(),
            f => format!("'{}'", String::from_utf8_lossy(f).trim()),
        },
        c => c.name().to_string(),
    };
    no_decoder_for(&name)
}

/// The "no decoder" reason for a named video format, with the way out.
pub(crate) fn no_decoder_for(name: &str) -> String {
    format!("no decoder for {name} video yet; convert it to H.264, HEVC or ProRes to edit it")
}

/// Openers for the engine's media pool (AVIF stills, MP4/MOV, Matroska/WebM, MXF, Ogg Opus/Vorbis,
/// MPEG TS/PS and MPEG-1/2 video elementary streams, standalone audio).
pub fn openers() -> Vec<assembly_media::Opener> {
    vec![avif::opener, mp4::opener, mkv::opener, mxf::opener, ogg::opener, mpeg::opener, avi::opener, y4m::opener, audio::opener]
}

fn reader_registry() -> &'static RwLock<Vec<assembly_media::ReaderOpener>> {
    static R: std::sync::OnceLock<RwLock<Vec<assembly_media::ReaderOpener>>> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        RwLock::new(vec![
            avif::reader_opener,
            mp4::reader_opener,
            mkv::reader_opener,
            mxf::reader_opener,
            ogg::reader_opener,
            mpeg::reader_opener,
            avi::reader_opener,
            y4m::reader_opener,
        ])
    })
}

/// Openers that read containers through a [`assembly_media::ByteReader`] (index now, samples on
/// demand) instead of the whole file, in the order they are tried.
pub fn reader_openers() -> Vec<assembly_media::ReaderOpener> {
    reader_registry().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Register a reader opener tried before the built-in ones (platform media sources such as the
/// web app's WebCodecs-decoded MP4).
pub fn register_reader_opener(f: assembly_media::ReaderOpener) {
    let mut g = reader_registry().write().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|x| std::ptr::fn_addr_eq(*x, f)) {
        g.insert(0, f);
    }
}

/// A media reader as the demuxers' byte source.
#[derive(Clone)]
pub(crate) struct Src(pub assembly_media::SharedReader);

impl assembly_isobmff::ByteSource for Src {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.0.read_at(offset, buf)
    }
}

impl assembly_matroska::ByteSource for Src {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.0.read_at(offset, buf)
    }
}

/// Convenience: an `Arc` media source from bytes (tries MP4/MOV then audio files).
pub fn open_bytes(name: &str, bytes: Arc<[u8]>) -> std::result::Result<assembly_media::SharedSource, assembly_media::MediaError> {
    assembly_media::open_bytes(name, bytes, &openers())
}

#[cfg(test)]
mod tests;
