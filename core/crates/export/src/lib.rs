//! Export: render a sequence range and encode it to a file.
//!
//! Frames are rendered in parallel batches (one frame per core, each frame itself row-parallel),
//! then encoded and muxed in order; audio is mixed per batch and interleaved. Progress and cancel
//! are shared atomics so the UI (Export mode, header progress) and MCP can observe/cancel jobs.
//!
//! Video encoders implement [`VideoEncoder`]; codec crates register theirs with
//! [`register_encoder`] (H.264, ProRes …). Built in: Motion-JPEG (MOV), HEVC (the motion engine's
//! pure-Rust `assembly-motion-hevcenc`, the fallback when no hardware encoder takes the export), PNG /
//! TIFF / BMP sequences, GIF, WAV and AIFF.
//!
//! [`ExportSettings`] carries every Export-mode setting (frame size, rate, bitrate encoding, audio
//! format, multiplexer, captions, effects, metadata) as serde data; [`presets`] defines the
//! built-in presets.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

use std::io::Write;

mod ahead;
mod audio_out;
pub mod gpu;
mod job;
mod mxf_out;
mod pcm;
mod pipeline;
pub mod presets;
pub mod settings;
pub use ahead::AheadStats;
pub use audio_out::{LoudnessReport, ceiling_limiter};
pub use job::{Exporter, Step, stepped};
pub use mxf_out::opatom_audio_paths;
pub use pcm::{image_sequence_path, write_aiff, write_wav};
pub use pipeline::limit_rgba8;
pub use presets::{ExportPreset, builtin_presets};
pub use settings::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use assembly_isobmff::SampleEntry;
use assembly_project::{ItemId, Project};
use assembly_render::SourceProvider;
use assembly_time::{FrameRate, Tick, TimeRange};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("no such sequence")]
    NoSequence,
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("I/O: {0}")]
    Io(String),
    #[error("encode: {0}")]
    Encode(String),
    #[error("audio decode: {0}")]
    AudioDecode(String),
    #[error("media data is still loading; run the export as a stepped job")]
    MediaPending,
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, ExportError>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Format {
    /// MPEG-4 (or QuickTime, see [`Multiplexer`]), H.264 video + AAC audio.
    #[default]
    #[serde(rename = "h264", alias = "H264")]
    H264,
    /// MPEG-4 (or QuickTime, see [`Multiplexer`]), HEVC / H.265 video (`hvc1`, Main or Main 10,
    /// see [`HevcProfile`]) + AAC audio.
    #[serde(rename = "hevc", alias = "Hevc")]
    Hevc,
    /// QuickTime, Apple ProRes 422 (HQ unless the settings pick another flavour) + PCM.
    #[serde(rename = "prores", alias = "ProRes")]
    ProRes,
    /// QuickTime, Avid DNxHR (HQ unless the settings pick another profile) + PCM.
    #[serde(rename = "dnxhr", alias = "DnxHr")]
    DnxHr,
    /// QuickTime, Motion-JPEG + PCM.
    #[serde(rename = "mjpeg", alias = "Mjpeg")]
    Mjpeg,
    /// Numbered PNG stills ([`image_sequence_path`]).
    #[serde(rename = "png", alias = "PngSequence")]
    PngSequence,
    /// Numbered TIFF stills.
    #[serde(rename = "tiff", alias = "TiffSequence")]
    TiffSequence,
    /// Numbered BMP stills.
    #[serde(rename = "bmp", alias = "BmpSequence")]
    BmpSequence,
    /// Numbered JPEG stills (EXP-084).
    #[serde(rename = "jpg", alias = "JpegSequence")]
    JpegSequence,
    /// Numbered DPX stills, 10-bit RGB (SMPTE 268M, EXP-084).
    #[serde(rename = "dpx", alias = "DpxSequence")]
    DpxSequence,
    /// Numbered Targa stills, 32-bit RGBA (EXP-084).
    #[serde(rename = "tga", alias = "TargaSequence")]
    TargaSequence,
    #[serde(rename = "gif", alias = "Gif")]
    Gif,
    #[serde(rename = "wav", alias = "Wav")]
    Wav,
    #[serde(rename = "aiff", alias = "Aiff")]
    Aiff,
    /// AAC-LC audio only, in an MPEG-4 audio file (`.m4a`).
    #[serde(rename = "aac", alias = "Aac")]
    Aac,
    /// MXF OP1a (SMPTE ST 378): frame-wrapped DNxHR, ProRes or H.264 ([`MxfVideoCodec`]) + PCM.
    #[serde(rename = "mxf-op1a", alias = "MxfOp1a")]
    MxfOp1a,
    /// MXF OP-Atom (SMPTE ST 390, Avid style): the picture in one file, one mono PCM file per
    /// audio channel ([`opatom_audio_paths`]).
    #[serde(rename = "mxf-opatom", alias = "MxfOpAtom")]
    MxfOpAtom,
}

impl Format {
    pub fn from_name(s: &str) -> Option<Format> {
        Some(match s.to_ascii_lowercase().replace([' ', '-', '_', '.'], "").as_str() {
            "h264" | "mp4" | "avc" | "m4v" => Format::H264,
            "hevc" | "h265" | "hvc1" => Format::Hevc,
            "prores" | "mov" | "appleprores" => Format::ProRes,
            "dnxhr" | "dnxhd" | "dnx" | "avid" | "aviddnxhr" | "aviddnxhd" | "vc3" => Format::DnxHr,
            "mxf" | "mxfop1a" | "op1a" => Format::MxfOp1a,
            "mxfopatom" | "opatom" | "mxfatom" | "avidmxf" => Format::MxfOpAtom,
            "mjpeg" | "motionjpeg" | "jpeg" => Format::Mjpeg,
            "png" | "pngsequence" => Format::PngSequence,
            "tif" | "tiff" | "tiffsequence" => Format::TiffSequence,
            "bmp" | "bmpsequence" => Format::BmpSequence,
            "jpg" | "jpegsequence" | "jpgsequence" => Format::JpegSequence,
            "dpx" | "dpxsequence" => Format::DpxSequence,
            "tga" | "targa" | "targasequence" => Format::TargaSequence,
            "gif" | "animatedgif" => Format::Gif,
            "wav" | "waveform" | "waveformaudio" => Format::Wav,
            "aif" | "aiff" | "aifc" => Format::Aiff,
            "aac" | "aacaudio" | "m4a" => Format::Aac,
            _ => return None,
        })
    }
    /// Stable id, as accepted by [`Format::from_name`] and used in serialized settings.
    pub fn id(self) -> &'static str {
        match self {
            Format::H264 => "h264",
            Format::Hevc => "hevc",
            Format::ProRes => "prores",
            Format::DnxHr => "dnxhr",
            Format::Mjpeg => "mjpeg",
            Format::PngSequence => "png",
            Format::TiffSequence => "tiff",
            Format::BmpSequence => "bmp",
            Format::JpegSequence => "jpg",
            Format::DpxSequence => "dpx",
            Format::TargaSequence => "tga",
            Format::Gif => "gif",
            Format::Wav => "wav",
            Format::Aiff => "aiff",
            Format::Aac => "aac",
            Format::MxfOp1a => "mxf-op1a",
            Format::MxfOpAtom => "mxf-opatom",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Format::H264 | Format::Hevc => "mp4",
            Format::ProRes | Format::DnxHr | Format::Mjpeg => "mov",
            Format::PngSequence => "png",
            Format::TiffSequence => "tif",
            Format::BmpSequence => "bmp",
            Format::JpegSequence => "jpg",
            Format::DpxSequence => "dpx",
            Format::TargaSequence => "tga",
            Format::Gif => "gif",
            Format::Wav => "wav",
            Format::Aiff => "aif",
            Format::Aac => "m4a",
            Format::MxfOp1a | Format::MxfOpAtom => "mxf",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Format::H264 => "H.264",
            Format::Hevc => "HEVC (H.265)",
            Format::ProRes => "Apple ProRes",
            Format::DnxHr => "Avid DNxHR",
            Format::Mjpeg => "QuickTime (Motion JPEG)",
            Format::PngSequence => "PNG",
            Format::TiffSequence => "TIFF",
            Format::BmpSequence => "BMP",
            Format::JpegSequence => "JPEG",
            Format::DpxSequence => "DPX",
            Format::TargaSequence => "Targa",
            Format::Gif => "Animated GIF",
            Format::Wav => "Waveform Audio",
            Format::Aiff => "AIFF",
            Format::Aac => "AAC Audio",
            Format::MxfOp1a => "MXF OP1a",
            Format::MxfOpAtom => "MXF OP-Atom",
        }
    }
    /// An MXF container format.
    pub fn is_mxf(self) -> bool {
        matches!(self, Format::MxfOp1a | Format::MxfOpAtom)
    }
    /// A long-GOP format whose container the [`Multiplexer`] picks (MP4 or QuickTime): H.264, HEVC.
    pub fn uses_multiplexer(self) -> bool {
        matches!(self, Format::H264 | Format::Hevc)
    }
    pub const ALL: [Format; 17] = [
        Format::H264,
        Format::Hevc,
        Format::ProRes,
        Format::DnxHr,
        Format::Mjpeg,
        Format::PngSequence,
        Format::TiffSequence,
        Format::BmpSequence,
        Format::JpegSequence,
        Format::DpxSequence,
        Format::TargaSequence,
        Format::Gif,
        Format::Wav,
        Format::Aiff,
        Format::Aac,
        Format::MxfOp1a,
        Format::MxfOpAtom,
    ];
}

/// Two-pass state of an H.264 export (set by the exporter, not by callers).
#[derive(Clone, Debug, Default)]
pub enum H264Pass {
    #[default]
    Single,
    First,
    Second(assembly_h264enc::PassStats),
}

/// Every Export-mode setting. Serialized in camelCase; every field is optional on input.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExportSettings {
    pub format: Format,
    pub path: String,
    /// Timeline range (default: In/Out if set, else the whole sequence).
    pub range: Option<TimeRange>,
    /// Output scale (1.0 = sequence frame size).
    pub scale: f32,
    pub include_audio: bool,
    /// Quality 0–100 for lossy codecs.
    pub quality: u8,
    /// Target video bitrate (kbps) for bitrate-driven encoders.
    pub bitrate_kbps: u32,
    /// Burn the visible caption tracks into the picture (Export ▸ Captions ▸ Burn Captions Into
    /// Video).
    pub burn_captions: bool,
    /// This export is one part of a larger job (render previews): the caller owns
    /// `progress.total`, `finished` and the final status; this call only adds to `done`.
    #[serde(default)]
    pub part_of_batch: bool,
    /// ProRes flavour: `proxy`, `lt`, `standard` or `hq` (empty = HQ).
    #[serde(default)]
    pub prores_profile: String,
    /// DNxHR profile: `lb`, `sq`, `hq` or `hqx` (empty = HQ).
    #[serde(default)]
    pub dnx_profile: String,
    /// Video codec of the MXF formats (DNxHR unless set; the ProRes / DNxHR profile fields apply).
    #[serde(default)]
    pub mxf_video_codec: MxfVideoCodec,
    /// Encode display-referred SDR (Rec. 709, tone mapped) even when the sequence works in
    /// Rec. 2100 PQ/HLG. Otherwise H.264 and ProRes exports of an HDR sequence are encoded in the
    /// sequence's HDR space and signal it (VUI / `colr` / `mdcv` / `clli` / SEI).
    #[serde(default)]
    pub sdr: bool,
    /// Output frame size (None = Match Source: the sequence size times `scale`).
    pub frame_size: Option<(u32, u32)>,
    /// Output frame rate (None = Match Source).
    pub frame_rate: Option<FrameRate>,
    /// Export ▸ Video ▸ Time Interpolation when `frame_rate` differs from the sequence's: Frame
    /// Sampling renders each output frame's own time; Frame Blending (and Optical Flow, rendered
    /// as blending for now) cross-fades the two sequence frames around it.
    #[serde(default)]
    pub time_interpolation: assembly_project::TimeInterpolation,
    /// How the picture fills a frame of another aspect ratio.
    pub scaling: Scaling,
    /// Pixel aspect ratio (None = square pixels). Signalled in the H.264 VUI.
    pub pixel_aspect: Option<(u32, u32)>,
    pub field_order: FieldOrder,
    pub h264_profile: H264Profile,
    /// HEVC profile: Main (8-bit) or Main 10 (10-bit), both 4:2:0.
    pub hevc_profile: HevcProfile,
    /// H.264 level × 10 (41 = 4.1); None = the lowest level that fits. A level below what the
    /// stream needs is raised.
    pub h264_level: Option<u8>,
    pub bitrate_mode: BitrateMode,
    /// VBR maximum bitrate (None = 1.5 × target).
    pub max_bitrate_kbps: Option<u32>,
    /// Adaptive bitrate (the Match Source presets): bits per pixel per frame; replaces
    /// `bitrate_kbps` with `width × height × fps × bpp / 1000`.
    pub adaptive_bitrate: Option<f32>,
    /// Frames between keyframes (None = 2 seconds).
    pub keyframe_distance: Option<u32>,
    /// Render at Maximum Depth. Assembly Pro Engine always composites in 32-bit float, so this changes
    /// nothing; it is kept so presets round-trip.
    pub render_at_max_depth: bool,
    /// Use Maximum Render Quality: render at full size and scale with an area filter.
    pub max_render_quality: bool,
    pub audio: AudioSettings,
    pub multiplexer: Multiplexer,
    /// Captions ▸ Create Sidecar File: `srt` or `vtt` next to the output (written by the engine).
    pub caption_sidecar: Option<String>,
    /// Captions ▸ Embed in Output File: a CEA-608 closed-caption track (`c608`) in MOV/MP4.
    pub embed_captions: bool,
    /// The CEA-608 field-1 byte pairs to embed, `(frame at 29.97 fps from the export start, b1,
    /// b2)`, parity-coded, frames ascending (set by the engine from the caption track when
    /// `embed_captions`).
    #[serde(skip)]
    pub cc608: Vec<(i64, u8, u8)>,
    /// Embed in Output File ▸ Format CEA-708: also write a CEA-708 track (`c708`, one SMPTE ST
    /// 334-2 packet per frame carrying the 708 service and the 608 bytes) next to the 608 one.
    pub embed_708: bool,
    /// The CEA-708 packets, `(frame at 29.97 fps from the export start, CDP)`, frames ascending;
    /// each lasts until the next (set by the engine when `embed_708`).
    #[serde(skip)]
    pub cc708: Vec<(i64, Vec<u8>)>,
    pub effects: ExportEffects,
    pub metadata: ExportMetadata,
    /// Export ▸ General ▸ Set Start Timecode: the first exported frame's timecode
    /// ("01:00:00:00", at the output rate). MXF uses it instead of the sequence's; MOV/MP4 get a
    /// QuickTime timecode track. None = off.
    pub start_timecode: Option<String>,
    /// Export ▸ Video ▸ Include Alpha Channel (ProRes 4444 / 4444 XQ): keep the sequence's
    /// transparency in an alpha channel (the reference editor; off = flattened over black, no alpha).
    pub include_alpha: bool,
    /// Export ▸ Video ▸ Hardware encoding: encode H.264, HEVC and ProRes 422 on the operating system's
    /// hardware encoder (VideoToolbox on a Mac, registered by `assembly-platform`) when it takes
    /// the export; otherwise, and when off, Assembly Pro Engine's own encoders (same file on every machine).
    /// On by default.
    pub hardware_encoding: bool,
    /// Export ▸ Video ▸ GPU rendering: Auto composites the frames on the GPU (as playback) when
    /// the host allows a GPU ([`gpu::enable_headless`]) and the picture needs nothing the
    /// compositor does not do (the default; within one code of the CPU renderer, also on real
    /// Y'CbCr footage); Off always renders on the CPU (the reference renderer: byte-exact and
    /// deterministic on every machine, motion graphics included).
    pub gpu: GpuMode,
    /// Export ▸ General ▸ Render Alpha Channel Only: the picture is the alpha channel as grey
    /// (white = opaque).
    pub alpha_only: bool,
    /// Export ▸ General ▸ Use Proxies: render clips from their attached proxies instead of the
    /// full-resolution media (read by the engine when it picks the media provider).
    pub use_proxies: bool,
    /// Export ▸ General ▸ Import into project: the finished file is imported into the project
    /// (done by the engine when the job succeeds).
    pub import_into_project: bool,
    /// Export ▸ Use Previews: frames whose rendered preview is current are taken from the
    /// preview file instead of being rendered again (see [`PreviewFrames`]).
    pub use_previews: bool,
    /// The sequence's rendered previews (set by the engine when `use_previews`).
    #[serde(skip)]
    pub previews: Option<PreviewFrames>,
    /// Two-pass state (set by the exporter).
    #[serde(skip)]
    pub h264_pass: H264Pass,
    /// Colour signalling chosen by [`export`] for the encoders (not set by callers).
    #[serde(skip)]
    pub signal: ColorSignal,
    /// Encode into memory and hand each finished file (path, bytes) to this sink instead of
    /// writing `path` (hosts without a filesystem: the web app offers the file as a download).
    #[serde(skip)]
    pub sink: Option<OutputSink>,
}

/// Rendered preview frames: sequence frame number → the preview picture as straight sRGB RGBA8
/// at the sequence's frame size (None = no current preview for that frame).
#[derive(Clone)]
pub struct PreviewFrames(pub Arc<dyn Fn(i64) -> Option<Vec<u8>> + Send + Sync>);

impl std::fmt::Debug for PreviewFrames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreviewFrames")
    }
}

/// Receives in-memory export output: `(path, bytes)` per finished file.
#[derive(Clone)]
pub struct OutputSink(pub Arc<dyn Fn(&str, Vec<u8>) -> std::io::Result<()> + Send + Sync>);

impl std::fmt::Debug for OutputSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OutputSink")
    }
}

/// An export's output file: on disk, or in memory for an [`OutputSink`].
enum Out {
    File(std::io::BufWriter<std::fs::File>, OutputOwnership),
    Mem(std::io::Cursor<Vec<u8>>),
}

/// Removes only a file successfully created by this attempt until it is complete. `path` is the partial file being
/// written (see [`partial_path`]); `publish` the destination it becomes once finished.
struct OutputOwnership {
    path: String,
    publish: Option<String>,
    complete: bool,
    /// Boxed: `Metadata` is ~200 bytes on Linux x86_64 (statx), which made `Out::File` a large variant.
    identity: Box<std::fs::Metadata>,
}

/// Compare stable file identity, never timestamps or contents. A replacement symlink is not owned.
fn owns_output(path: &str, original: &std::fs::Metadata) -> bool {
    let Ok(current) = std::fs::symlink_metadata(path) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        current.is_file() && current.dev() == original.dev() && current.ino() == original.ino()
    }
    #[cfg(not(unix))]
    {
        // Without a portable stable file ID, leave the file rather than risk deleting user data.
        let _ = (current, original);
        false
    }
}

impl Drop for OutputOwnership {
    fn drop(&mut self) {
        if !self.complete && owns_output(&self.path, &self.identity) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Out {
    fn create(settings: &ExportSettings) -> Result<Out> {
        Out::create_path(settings, &settings.path)
    }

    /// An output file at `path` (OP-Atom exports write several).
    fn create_path(settings: &ExportSettings, path: &str) -> Result<Out> {
        if settings.sink.is_some() {
            return Ok(Out::Mem(std::io::Cursor::new(Vec::new())));
        }
        // The destination itself is only ever a finished file: the output is written to a hidden partial file next to
        // it and renamed on success, so an export killed mid-way (out of memory, a crash) never leaves a broken file
        // that looks like a finished export or blocks the retry.
        if std::fs::symlink_metadata(path).is_ok() {
            return Err(ExportError::Io(format!("{path}: destination already exists; choose a new export filename")));
        }
        let partial = partial_path(path)?;
        let f = create_output_file(&partial)?;
        let identity = f.metadata().map_err(|e| ExportError::Io(e.to_string()))?;
        let owned = OutputOwnership { path: partial, publish: Some(path.into()), complete: false, identity: Box::new(identity) };
        Ok(Out::File(std::io::BufWriter::new(f), owned))
    }

    /// Flush (and hand in-memory output to the sink); returns the file size.
    fn finish(self, settings: &ExportSettings) -> Result<u64> {
        self.finish_path(settings, &settings.path)
    }

    fn finish_path(self, settings: &ExportSettings, path: &str) -> Result<u64> {
        match self {
            Out::File(mut w, mut owned) => {
                let result = w.flush().and_then(|()| w.get_ref().metadata()).map(|metadata| metadata.len());
                // Close the handle before cleanup, including on platforms that lock open files.
                drop(w);
                let bytes = result.map_err(|e| ExportError::Io(e.to_string()))?;
                if let Some(dest) = owned.publish.as_deref() {
                    publish_output(&owned.path, dest)?;
                }
                owned.complete = true;
                Ok(bytes)
            }
            Out::Mem(c) => write_output(settings, path, c.into_inner()),
        }
    }
}

/// The hidden file an output is written to until it is complete: `.<name>.partial` next to `path`. One left by an
/// export that was killed (its lock is gone) is removed; one still locked belongs to a running export.
fn partial_path(path: &str) -> Result<String> {
    let p = std::path::Path::new(path);
    let name = p.file_name().ok_or_else(|| ExportError::Io(format!("{path}: export needs a filename")))?;
    let partial = p.with_file_name(format!(".{}.partial", name.to_string_lossy())).to_string_lossy().into_owned();
    if let Ok(meta) = std::fs::symlink_metadata(&partial) {
        // a filesystem without locks cannot tell: the partial counts as left over
        let stale = meta.is_file() && std::fs::File::open(&partial).is_ok_and(|f| !matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        if !stale {
            return Err(ExportError::Io(format!("{path}: an export to this destination is already running; wait or choose a new export filename")));
        }
        let _ = std::fs::remove_file(&partial);
    }
    Ok(partial)
}

/// Give the finished `partial` its destination name, never replacing a file that appeared there meanwhile (a hard
/// link fails if it exists; a filesystem without hard links gets a checked rename).
fn publish_output(partial: &str, dest: &str) -> Result<()> {
    let taken = || ExportError::Io(format!("{dest}: destination already exists; choose a new export filename"));
    match std::fs::hard_link(partial, dest) {
        Ok(()) => {
            let _ = std::fs::remove_file(partial);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(taken()),
        Err(_) if std::fs::symlink_metadata(dest).is_ok() => Err(taken()),
        Err(_) => std::fs::rename(partial, dest).map_err(|e| ExportError::Io(format!("{dest}: {e}"))),
    }
}

/// Never follow or truncate an existing file, including source-media aliases; the new file is locked (an exclusive
/// advisory lock, released when it closes) so another export can tell it is in use.
fn create_output_file(path: &str) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|error| {
        let message = if error.kind() == std::io::ErrorKind::AlreadyExists {
            "destination already exists; choose a new export filename".to_string()
        } else {
            error.to_string()
        };
        ExportError::Io(format!("{path}: {message}"))
    })?;
    // best effort: a filesystem without locks still exports
    let _ = file.try_lock();
    Ok(file)
}

/// Write one finished output file (to the sink when there is one); returns its size.
fn write_output(settings: &ExportSettings, path: &str, data: Vec<u8>) -> Result<u64> {
    let n = data.len() as u64;
    match &settings.sink {
        Some(sink) => (sink.0)(path, data).map_err(|e| ExportError::Io(e.to_string()))?,
        None => {
            let mut output = Out::create_path(settings, path)?;
            output.write_all(&data).map_err(|e| ExportError::Io(e.to_string()))?;
            output.finish_path(settings, path)?;
        }
    }
    Ok(n)
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::File(w, _) => w.write(buf),
            Out::Mem(w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::File(w, _) => w.flush(),
            Out::Mem(w) => w.flush(),
        }
    }
}

impl std::io::Seek for Out {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        match self {
            Out::File(w, _) => w.seek(pos),
            Out::Mem(w) => w.seek(pos),
        }
    }
}

/// Colour description of the encoded stream (ITU-T H.273 code points).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorSignal {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
}

impl Default for ColorSignal {
    fn default() -> Self {
        ColorSignal { primaries: 1, transfer: 1, matrix: 1 }
    }
}

impl ColorSignal {
    pub const PQ: ColorSignal = ColorSignal { primaries: 9, transfer: 16, matrix: 9 };
    pub const HLG: ColorSignal = ColorSignal { primaries: 9, transfer: 18, matrix: 9 };
    pub fn is_hdr(&self) -> bool {
        matches!(self.transfer, 16 | 18)
    }
    /// (Kr, Kb) of the matrix.
    pub fn kr_kb(&self) -> (f32, f32) {
        if self.matrix == 9 { (0.2627, 0.0593) } else { (0.2126, 0.0722) }
    }
    /// Sample-entry boxes: `colr` (nclx for MP4, nclc for MOV) plus `mdcv`/`clli` for PQ
    /// (mastering display BT.2020/D65, 1000/0.0001 cd/m²; MaxCLL/MaxFALL 0 = unknown).
    pub fn apply_to(&self, e: &mut SampleEntry, mov: bool) {
        if !self.is_hdr() {
            return;
        }
        if let Some(v) = e.video.as_mut() {
            let (p, t, m) = (self.primaries as u16, self.transfer as u16, self.matrix as u16);
            v.color = Some(if mov {
                assembly_isobmff::ColorInfo::Nclc { primaries: p, transfer: t, matrix: m }
            } else {
                assembly_isobmff::ColorInfo::Nclx { primaries: p, transfer: t, matrix: m, full_range: false }
            });
            if self.transfer == 16 {
                v.mastering_display = Some(assembly_isobmff::MasteringDisplay::bt2020(1000.0, 0.0001));
                v.content_light = Some((0, 0));
            }
        }
    }
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            format: Format::H264,
            path: String::new(),
            range: None,
            scale: 1.0,
            include_audio: true,
            quality: 90,
            bitrate_kbps: 20_000,
            burn_captions: false,
            part_of_batch: false,
            prores_profile: String::new(),
            dnx_profile: String::new(),
            mxf_video_codec: MxfVideoCodec::default(),
            sdr: false,
            frame_size: None,
            frame_rate: None,
            time_interpolation: Default::default(),
            scaling: Scaling::default(),
            pixel_aspect: None,
            field_order: FieldOrder::Progressive,
            h264_profile: H264Profile::High,
            hevc_profile: HevcProfile::Main,
            h264_level: None,
            bitrate_mode: BitrateMode::default(),
            max_bitrate_kbps: None,
            adaptive_bitrate: None,
            keyframe_distance: None,
            render_at_max_depth: false,
            max_render_quality: false,
            audio: AudioSettings::default(),
            multiplexer: Multiplexer::Mp4,
            caption_sidecar: None,
            embed_captions: false,
            cc608: Vec::new(),
            embed_708: false,
            cc708: Vec::new(),
            effects: ExportEffects::default(),
            metadata: ExportMetadata::default(),
            start_timecode: None,
            include_alpha: false,
            hardware_encoding: true,
            gpu: GpuMode::Auto,
            alpha_only: false,
            use_proxies: false,
            import_into_project: false,
            use_previews: false,
            previews: None,
            h264_pass: H264Pass::Single,
            signal: ColorSignal::default(),
            sink: None,
        }
    }
}

impl ExportSettings {
    /// Set Start Timecode as a frame number at `rate` (None = off); a bad timecode is an error.
    pub fn start_frame(&self, rate: FrameRate, drop_frame: bool) -> Result<Option<i64>> {
        let Some(tc) = self.start_timecode.as_deref() else { return Ok(None) };
        let f = assembly_time::parse_timecode(tc, rate, drop_frame, 0).map_err(|e| ExportError::Unsupported(format!("start timecode: {}", e.0)))?;
        Ok(Some(f.max(0)))
    }

    /// Reject settings the encoders cannot honour.
    pub fn validate(&self) -> Result<()> {
        if self.field_order != FieldOrder::Progressive && self.has_video() && self.format != Format::ProRes {
            return Err(ExportError::Unsupported(format!("{} field order: only ProRes writes interlaced frames", self.field_order.label())));
        }
        if self.video_format() == Format::Hevc && self.bitrate_mode == BitrateMode::Vbr2Pass {
            return Err(ExportError::Unsupported("HEVC is encoded in one pass: choose CBR or VBR, 1 pass".into()));
        }
        if self.video_format() == Format::Hevc && self.pixel_aspect.is_some_and(|(n, d)| n != d) {
            return Err(ExportError::Unsupported("HEVC exports use square pixels".into()));
        }
        if self.effects.image_overlay.enabled && self.effects.image_overlay.path.trim().is_empty() {
            return Err(ExportError::Unsupported("image overlay: no image file chosen".into()));
        }
        Ok(())
    }
}

/// Export ▸ Video ▸ GPU rendering ([`ExportSettings::gpu`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GpuMode {
    /// The GPU compositor when available and the export allows it, else the CPU (the default).
    #[default]
    Auto,
    /// The CPU renderer only: byte-exact and deterministic, the same file on every machine.
    Off,
}

/// Shared progress/cancel state of an export job.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    pub finished: AtomicBool,
    pub status: Mutex<String>,
    pub error: Mutex<Option<String>>,
    /// What loudness normalization measured (when it ran).
    pub loudness: Mutex<Option<LoudnessReport>>,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let t = self.total.load(Ordering::Relaxed).max(1);
        self.done.load(Ordering::Relaxed) as f32 / t as f32
    }
    fn set_status(&self, s: impl Into<String>) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = s.into();
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub path: String,
    pub frames: u64,
    pub seconds: f64,
    pub bytes: u64,
    pub render_fps: f64,
    /// What composited the frames: `gpu` or `cpu` (empty for audio-only exports).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub renderer: String,
    /// Source requests served by the decode-ahead threads / decoded by the render itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_ahead: Option<(u64, u64)>,
    /// Further files written besides `path` (MXF OP-Atom audio files).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_files: Vec<String>,
}

/// A packet produced by a video encoder.
pub struct EncodedPacket {
    pub data: Vec<u8>,
    pub key: bool,
    /// Duration in encoder timescale units.
    pub duration: u32,
    /// pts − dts in encoder timescale units.
    pub composition_offset: i32,
}

/// Input picture for encoders: straight sRGB RGBA8 (encoders convert to their own YUV), or for
/// HDR exports the encoded R'G'B' (PQ/HLG, BT.2020; 3 floats per pixel, 0..1) in `hdr`.
pub struct EncoderFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
    pub hdr: Option<&'a [f32]>,
    /// The picture already converted on the GPU, in the [`YuvLayout`] the encoder [takes
    /// it in](VideoEncoder::takes_yuv) (`rgba` is empty then).
    pub yuv: Option<&'a [u8]>,
    pub index: u64,
}

pub trait VideoEncoder: Send {
    /// MP4/MOV sample entry (codec config) — may only be complete after the first frame.
    fn sample_entry(&self) -> SampleEntry;
    fn timescale(&self) -> u32;
    fn encode(&mut self, frame: &EncoderFrame) -> Result<Vec<EncodedPacket>>;
    /// Encode consecutive frames in order: each frame's packets. Intra-only encoders whose frames
    /// do not depend on each other (ProRes, Motion-JPEG) code them in parallel, with the same
    /// bytes as one at a time.
    fn encode_frames(&mut self, frames: &[EncoderFrame]) -> Result<Vec<Vec<EncodedPacket>>> {
        frames.iter().map(|f| self.encode(f)).collect()
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>>;
    /// The encoder takes [`EncoderFrame::yuv`] pictures in this layout (a GPU export then
    /// converts on the GPU and hands over no RGBA).
    fn takes_yuv(&self) -> Option<YuvLayout> {
        None
    }
    /// Media start offset for an edit list (B-frame delay), in the encoder timescale.
    fn media_start(&self) -> Option<i64> {
        None
    }
    /// First-pass statistics of a two-pass encode (H.264).
    fn pass_stats(&self) -> Option<assembly_h264enc::PassStats> {
        None
    }
}

/// Y'CbCr picture layouts a GPU export can hand an encoder ([`EncoderFrame::yuv`]): BT.709
/// limited range, from the compositor's straight sRGB, with the math of the CPU conversions
/// (within the GPU's rounding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvLayout {
    /// 8-bit 4:2:0 ([`rgba_to_yuv420_8`]): the Y plane, then interleaved Cb Cr rows (`420v`).
    Nv12,
    /// 10-bit 4:2:2 ([`rgba_to_yuv422_10`]) in the high bits of little-endian 16-bit words: the Y
    /// plane, then interleaved Cb Cr rows (`v210`'s unpacked sibling, CoreVideo `P210` / `x422`).
    P210,
}

impl YuvLayout {
    /// Bytes of a `w`×`h` picture.
    pub fn len(self, w: usize, h: usize) -> usize {
        match self {
            YuvLayout::Nv12 => w * h * 3 / 2,
            YuvLayout::P210 => w * h * 4,
        }
    }
}

/// Audio encoder (AAC) plugged in by codec crates; PCM is built in.
pub trait AudioEncoder: Send {
    fn sample_entry(&self) -> SampleEntry;
    fn encode(&mut self, planar: &[Vec<f32>]) -> Result<Vec<Vec<u8>>>;
    fn flush(&mut self) -> Result<Vec<Vec<u8>>>;
    /// Encoder delay (priming) in samples.
    fn priming(&self) -> u32;
    /// Samples per access unit (1024 for AAC).
    fn frame_size(&self) -> u32;
}

pub type EncoderFactory = fn(format: Format, width: u32, height: u32, rate: FrameRate, settings: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>>;
pub type AudioEncoderFactory = fn(format: Format, sample_rate: u32, channels: u32, settings: &ExportSettings) -> Option<Result<Box<dyn AudioEncoder>>>;

fn video_factories() -> &'static RwLock<Vec<EncoderFactory>> {
    static F: OnceLock<RwLock<Vec<EncoderFactory>>> = OnceLock::new();
    F.get_or_init(|| RwLock::new(vec![h264_factory, hevc_factory, prores_factory, dnx_factory, mjpeg_factory]))
}
fn audio_factories() -> &'static RwLock<Vec<AudioEncoderFactory>> {
    static F: OnceLock<RwLock<Vec<AudioEncoderFactory>>> = OnceLock::new();
    F.get_or_init(|| RwLock::new(vec![aac_factory]))
}

pub fn register_encoder(f: EncoderFactory) {
    video_factories().write().unwrap_or_else(|e| e.into_inner()).insert(0, f);
}
/// Assembly Pro Engine's own encoder for `format` (what an export with Hardware encoding off uses): the
/// fallback a hardware encoder switches to when it fails before taking a frame. Registered
/// hardware factories decline because `hardware_encoding` is cleared here.
pub fn software_encoder(format: Format, w: u32, h: u32, rate: FrameRate, settings: &ExportSettings) -> Result<Box<dyn VideoEncoder>> {
    let s = ExportSettings { hardware_encoding: false, ..settings.clone() };
    video_factories()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find_map(|fac| fac(format, w, h, rate, &s))
        .ok_or_else(|| ExportError::Unsupported(format!("{} encoder not available yet", format.label())))?
}
pub fn register_audio_encoder(f: AudioEncoderFactory) {
    audio_factories().write().unwrap_or_else(|e| e.into_inner()).insert(0, f);
}

/// Whether a format can currently be exported. Every [`Format`] has a built-in encoder; this stays
/// as the hook for formats whose encoders are registered at runtime.
pub fn available(format: Format) -> bool {
    Format::ALL.contains(&format)
}

#[derive(Clone)]
struct MjpegEncoder {
    w: u16,
    h: u16,
    quality: u8,
    rate: FrameRate,
}

impl VideoEncoder for MjpegEncoder {
    fn sample_entry(&self) -> SampleEntry {
        SampleEntry::jpeg(self.w, self.h)
    }
    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        let rgb: Vec<u8> = f.rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, self.quality);
        enc.encode(&rgb, f.width, f.height, image::ExtendedColorType::Rgb8).map_err(|e| ExportError::Encode(e.to_string()))?;
        Ok(vec![EncodedPacket { data: out, key: true, duration: self.rate.den as u32, composition_offset: 0 }])
    }
    fn encode_frames(&mut self, frames: &[EncoderFrame]) -> Result<Vec<Vec<EncodedPacket>>> {
        // stateless: every frame on its own core
        frames.par_iter().map(|f| self.clone().encode(f)).collect()
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        Ok(Vec::new())
    }
}

fn mjpeg_factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    (format == Format::Mjpeg).then(|| Ok(Box::new(MjpegEncoder { w: w as u16, h: h as u16, quality: s.quality.clamp(1, 100), rate }) as Box<dyn VideoEncoder>))
}

/// AAC-LC (our encoder), 320 kbps stereo by default.
struct AacEncoder {
    enc: assembly_aac::Encoder,
    rate: u32,
    channels: u32,
}

impl AudioEncoder for AacEncoder {
    fn sample_entry(&self) -> SampleEntry {
        SampleEntry::aac(self.enc.audio_specific_config(), self.channels, self.rate)
    }
    fn encode(&mut self, planar: &[Vec<f32>]) -> Result<Vec<Vec<u8>>> {
        let refs: Vec<&[f32]> = if planar.len() == 6 {
            // ours: L, R, C, LFE, Ls, Rs → AAC channel configuration 6: C, L, R, Ls, Rs, LFE
            [2usize, 0, 1, 4, 5, 3].iter().map(|&c| planar[c].as_slice()).collect()
        } else {
            planar.iter().map(Vec::as_slice).collect()
        };
        Ok(self.enc.encode(&refs))
    }
    fn flush(&mut self) -> Result<Vec<Vec<u8>>> {
        Ok(self.enc.flush())
    }
    fn priming(&self) -> u32 {
        self.enc.priming_samples()
    }
    fn frame_size(&self) -> u32 {
        1024
    }
}

fn aac_factory(_format: Format, sample_rate: u32, channels: u32, s: &ExportSettings) -> Option<Result<Box<dyn AudioEncoder>>> {
    let bps = s.audio.bitrate_kbps.clamp(32, 512) * 1000;
    Some(
        assembly_aac::Encoder::new(assembly_aac::EncoderConfig::cbr(sample_rate, channels as usize, bps))
            .map(|enc| Box::new(AacEncoder { enc, rate: sample_rate, channels }) as Box<dyn AudioEncoder>)
            .map_err(|e| ExportError::Encode(e.to_string())),
    )
}

/// ProRes 422 encoder (HQ unless the settings pick another flavour): sRGB/709 RGBA8 → 10-bit limited-range BT.709 4:2:2.
#[derive(Clone)]
struct ProResEncoder {
    enc: assembly_prores::Encoder,
    profile: assembly_prores::Profile,
    w: u32,
    h: u32,
    rate: FrameRate,
    signal: ColorSignal,
    /// EXP-036: Upper / Lower First code each frame as two fields (ProRes interlace mode + `fiel`).
    interlace: assembly_prores::Interlace,
    /// 4444 / 4444 XQ: code the frame's alpha (Include Alpha Channel).
    alpha: bool,
}

impl VideoEncoder for ProResEncoder {
    fn sample_entry(&self) -> SampleEntry {
        let mut e = SampleEntry::prores(assembly_isobmff::FourCc(self.profile.fourcc()), self.w as u16, self.h as u16);
        if let Some(v) = e.video.as_mut().filter(|_| !self.alpha) {
            v.depth = 24;
        }
        self.signal.apply_to(&mut e, true);
        // QuickTime `fiel`: 2 fields; detail 1 = top field displayed (and coded) first, 6 = bottom
        let detail = match self.interlace {
            assembly_prores::Interlace::TopFieldFirst => Some(1),
            assembly_prores::Interlace::BottomFieldFirst => Some(6),
            assembly_prores::Interlace::Progressive => None,
        };
        if let (Some(detail), Some(v)) = (detail, e.video.as_mut()) {
            v.field_info = Some(assembly_isobmff::FieldInfo { fields: 2, detail });
        }
        e
    }
    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        if self.profile.chroma() == assembly_prores::ChromaFormat::Yuv444 {
            // 4444 / 4444 XQ: full-resolution chroma plus the frame's alpha
            let mut fr = assembly_prores::Frame::new(f.width, f.height, assembly_prores::ChromaFormat::Yuv444, 10, self.alpha);
            fr.interlace = self.interlace;
            match f.hdr {
                Some(rgb) => {
                    let (kr, kb) = self.signal.kr_kb();
                    rgbf_to_yuv444_10(rgb, f.width as usize, f.height as usize, kr, kb, &mut fr.y, &mut fr.cb, &mut fr.cr);
                }
                None => {
                    rgba_to_yuv444_10(f.rgba, f.width as usize, f.height as usize, &mut fr.y, &mut fr.cb, &mut fr.cr);
                    if let Some(a) = fr.alpha.as_mut() {
                        for (d, px) in a.iter_mut().zip(f.rgba.chunks_exact(4)) {
                            *d = ((u32::from(px[3]) * 1023 + 127) / 255) as u16;
                        }
                    }
                }
            }
            let data = self.enc.encode(&fr).map_err(|e| ExportError::Encode(e.to_string()))?;
            return Ok(vec![EncodedPacket { data, key: true, duration: self.rate.den as u32, composition_offset: 0 }]);
        }
        let mut fr = assembly_prores::Frame::new(f.width, f.height, assembly_prores::ChromaFormat::Yuv422, 10, false);
        fr.interlace = self.interlace;
        match f.hdr {
            Some(rgb) => {
                let (kr, kb) = self.signal.kr_kb();
                rgbf_to_yuv422_10(rgb, f.width as usize, f.height as usize, kr, kb, &mut fr.y, &mut fr.cb, &mut fr.cr)
            }
            None => rgba_to_yuv422_10(f.rgba, f.width as usize, f.height as usize, &mut fr.y, &mut fr.cb, &mut fr.cr),
        }
        let data = self.enc.encode(&fr).map_err(|e| ExportError::Encode(e.to_string()))?;
        Ok(vec![EncodedPacket { data, key: true, duration: self.rate.den as u32, composition_offset: 0 }])
    }
    fn encode_frames(&mut self, frames: &[EncoderFrame]) -> Result<Vec<Vec<EncodedPacket>>> {
        // every ProRes frame is coded on its own (no rate state between frames)
        frames.par_iter().map(|f| self.clone().encode(f)).collect()
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        Ok(Vec::new())
    }
}

/// BT.709 limited-range 10-bit 4:2:2 from straight RGBA8 (chroma averaged horizontally).
pub fn rgba_to_yuv422_10(rgba: &[u8], w: usize, h: usize, y: &mut [u16], cb: &mut [u16], cr: &mut [u16]) {
    let cw = w.div_ceil(2);
    debug_assert!(y.len() >= w * h && rgba.len() >= w * h * 4);
    y.par_chunks_mut(w).zip(cb.par_chunks_mut(cw).zip(cr.par_chunks_mut(cw))).enumerate().for_each(|(row, (yr, (cbr, crr)))| {
        let src = &rgba[row * w * 4..(row + 1) * w * 4];
        let mut us = vec![0f32; w];
        let mut vs = vec![0f32; w];
        for x in 0..w {
            let (r, g, b) = (src[x * 4] as f32 / 255.0, src[x * 4 + 1] as f32 / 255.0, src[x * 4 + 2] as f32 / 255.0);
            let yy = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            yr[x] = (64.0 + 876.0 * yy).round().clamp(4.0, 1019.0) as u16;
            us[x] = (b - yy) / 1.8556;
            vs[x] = (r - yy) / 1.5748;
        }
        for cx in 0..cw {
            let a = cx * 2;
            let b2 = (a + 1).min(w - 1);
            let u = (us[a] + us[b2]) * 0.5;
            let v = (vs[a] + vs[b2]) * 0.5;
            cbr[cx] = (512.0 + 896.0 * u).round().clamp(4.0, 1019.0) as u16;
            crr[cx] = (512.0 + 896.0 * v).round().clamp(4.0, 1019.0) as u16;
        }
    });
}

/// BT.709 limited-range 10-bit 4:4:4 from straight RGBA8 (ProRes 4444).
pub fn rgba_to_yuv444_10(rgba: &[u8], w: usize, h: usize, y: &mut [u16], cb: &mut [u16], cr: &mut [u16]) {
    let n = w.saturating_mul(h);
    for (i, px) in rgba.chunks_exact(4).take(n).enumerate() {
        let (r, g, b) = (px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0);
        let yy = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if let (Some(yo), Some(cbo), Some(cro)) = (y.get_mut(i), cb.get_mut(i), cr.get_mut(i)) {
            *yo = (64.0 + 876.0 * yy).round().clamp(4.0, 1019.0) as u16;
            *cbo = (512.0 + 896.0 * (b - yy) / 1.8556).round().clamp(4.0, 1019.0) as u16;
            *cro = (512.0 + 896.0 * (r - yy) / 1.5748).round().clamp(4.0, 1019.0) as u16;
        }
    }
}

/// Limited-range 10-bit 4:4:4 from encoded R'G'B' floats with matrix (Kr, Kb).
#[allow(clippy::too_many_arguments)]
pub fn rgbf_to_yuv444_10(rgb: &[f32], w: usize, h: usize, kr: f32, kb: f32, y: &mut [u16], cb: &mut [u16], cr: &mut [u16]) {
    let kg = 1.0 - kr - kb;
    let (sb, sr) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
    for (i, px) in rgb.chunks_exact(3).take(w.saturating_mul(h)).enumerate() {
        let (r, g, b) = (px[0], px[1], px[2]);
        let yy = kr * r + kg * g + kb * b;
        if let (Some(yo), Some(cbo), Some(cro)) = (y.get_mut(i), cb.get_mut(i), cr.get_mut(i)) {
            *yo = (64.0 + 876.0 * yy).round().clamp(4.0, 1019.0) as u16;
            *cbo = (512.0 + 896.0 * (b - yy) / sb).round().clamp(4.0, 1019.0) as u16;
            *cro = (512.0 + 896.0 * (r - yy) / sr).round().clamp(4.0, 1019.0) as u16;
        }
    }
}

/// The ProRes profile named by [`ExportSettings::prores_profile`].
pub fn prores_profile(name: &str) -> assembly_prores::Profile {
    use assembly_prores::Profile;
    match name.to_ascii_lowercase().as_str() {
        "proxy" => Profile::Proxy,
        "lt" => Profile::Lt,
        "standard" | "422" => Profile::Standard,
        "4444" => Profile::P4444,
        "4444xq" | "4444 xq" | "xq" => Profile::P4444Xq,
        _ => Profile::Hq,
    }
}

/// Limited-range 10-bit 4:2:2 from encoded R'G'B' floats with matrix (Kr, Kb).
#[allow(clippy::too_many_arguments)]
pub fn rgbf_to_yuv422_10(rgb: &[f32], w: usize, h: usize, kr: f32, kb: f32, y: &mut [u16], cb: &mut [u16], cr: &mut [u16]) {
    let cw = w.div_ceil(2);
    debug_assert!(rgb.len() >= w * h * 3 && y.len() >= w * h);
    let kg = 1.0 - kr - kb;
    let (sb, sr) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
    y.par_chunks_mut(w).zip(cb.par_chunks_mut(cw).zip(cr.par_chunks_mut(cw))).enumerate().for_each(|(row, (yr, (cbr, crr)))| {
        let src = &rgb[row * w * 3..(row + 1) * w * 3];
        let mut us = vec![0f32; w];
        let mut vs = vec![0f32; w];
        for x in 0..w {
            let (r, g, b) = (src[x * 3], src[x * 3 + 1], src[x * 3 + 2]);
            let yy = kr * r + kg * g + kb * b;
            yr[x] = (64.0 + 876.0 * yy).round().clamp(4.0, 1019.0) as u16;
            us[x] = (b - yy) / sb;
            vs[x] = (r - yy) / sr;
        }
        for cx in 0..cw {
            let a = cx * 2;
            let b2 = (a + 1).min(w - 1);
            cbr[cx] = (512.0 + 896.0 * (us[a] + us[b2]) * 0.5).round().clamp(4.0, 1019.0) as u16;
            crr[cx] = (512.0 + 896.0 * (vs[a] + vs[b2]) * 0.5).round().clamp(4.0, 1019.0) as u16;
        }
    });
}

fn prores_factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    (format == Format::ProRes).then(|| {
        let profile = prores_profile(&s.prores_profile);
        let mut cfg = assembly_prores::EncoderConfig::new(profile, w, h);
        cfg.encode_alpha = s.include_alpha;
        if s.signal.is_hdr() {
            cfg.color = assembly_prores::ColorInfo { primaries: s.signal.primaries, transfer: s.signal.transfer, matrix: s.signal.matrix };
        }
        // ponytail: both fields come from the same rendered frame (no temporal field rendering);
        // render each field at its own half-frame time if interlaced motion is ever needed.
        let interlace = match s.field_order {
            FieldOrder::Progressive => assembly_prores::Interlace::Progressive,
            FieldOrder::UpperFirst => assembly_prores::Interlace::TopFieldFirst,
            FieldOrder::LowerFirst => assembly_prores::Interlace::BottomFieldFirst,
        };
        Ok(
            Box::new(ProResEncoder {
                enc: assembly_prores::Encoder::with_config(cfg),
                profile,
                w,
                h,
                rate,
                signal: s.signal,
                interlace,
                alpha: s.include_alpha,
            }) as Box<dyn VideoEncoder>,
        )
    })
}

/// The DNxHR profile named by [`ExportSettings::dnx_profile`].
pub fn dnx_profile(name: &str) -> assembly_dnx::Profile {
    use assembly_dnx::Profile;
    match name.to_ascii_lowercase().as_str() {
        "lb" => Profile::Lb,
        "sq" => Profile::Sq,
        "hqx" => Profile::Hqx,
        "444" => Profile::R444,
        _ => Profile::Hq,
    }
}

/// DNxHR encoder (RGBA8 or HDR floats → BT.709 / BT.2020 limited-range 4:2:2, or 4:4:4 for
/// DNxHR 444; 8-bit for LB/SQ/HQ, 10-bit for HQX and 444).
struct DnxEncoder {
    enc: assembly_dnx::Encoder,
    chroma: assembly_dnx::ChromaFormat,
    w: u32,
    h: u32,
    rate: FrameRate,
    signal: ColorSignal,
}

impl VideoEncoder for DnxEncoder {
    fn sample_entry(&self) -> SampleEntry {
        let mut e = SampleEntry::dnx(assembly_isobmff::FourCc(*b"AVdh"), self.w as u16, self.h as u16);
        self.signal.apply_to(&mut e, true);
        e
    }
    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        let mut fr = assembly_dnx::Frame::new(f.width, f.height, self.chroma, 10, false);
        let (w, h) = (f.width as usize, f.height as usize);
        let full = self.chroma == assembly_dnx::ChromaFormat::Yuv444;
        match f.hdr {
            Some(rgb) => {
                let (kr, kb) = self.signal.kr_kb();
                if full {
                    rgbf_to_yuv444_10(rgb, w, h, kr, kb, &mut fr.y, &mut fr.cb, &mut fr.cr)
                } else {
                    rgbf_to_yuv422_10(rgb, w, h, kr, kb, &mut fr.y, &mut fr.cb, &mut fr.cr)
                }
            }
            None if full => rgba_to_yuv444_10(f.rgba, w, h, &mut fr.y, &mut fr.cb, &mut fr.cr),
            None => rgba_to_yuv422_10(f.rgba, w, h, &mut fr.y, &mut fr.cb, &mut fr.cr),
        }
        // the encoder rescales 10-bit input to its coded depth
        let data = self.enc.encode(&fr).map_err(|e| ExportError::Encode(e.to_string()))?;
        Ok(vec![EncodedPacket { data, key: true, duration: self.rate.den as u32, composition_offset: 0 }])
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        Ok(Vec::new())
    }
}

fn dnx_factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    (format == Format::DnxHr).then(|| {
        let mut cfg = assembly_dnx::EncoderConfig::new(dnx_profile(&s.dnx_profile), w, h);
        if s.signal.primaries == 9 {
            cfg.color_volume = assembly_dnx::ColorVolume::Bt2020Ncl;
        }
        let chroma = cfg.chroma();
        let enc = assembly_dnx::Encoder::with_config(cfg).map_err(|e| ExportError::Encode(e.to_string()))?;
        Ok(Box::new(DnxEncoder { enc, chroma, w, h, rate, signal: s.signal }) as Box<dyn VideoEncoder>)
    })
}

/// H.264 High (our encoder): sRGB/709 RGBA8 → 8-bit limited-range BT.709 4:2:0, VBR at the
/// requested bitrate, length-prefixed samples with the `avcC` in the sample entry.
struct H264Encoder {
    enc: assembly_h264enc::Encoder,
    w: u32,
    h: u32,
    rate: FrameRate,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    signal: ColorSignal,
}

impl H264Encoder {
    fn packets(&self, ps: Vec<assembly_h264enc::Packet>) -> Vec<EncodedPacket> {
        ps.into_iter()
            .map(|p| EncodedPacket { data: p.data, key: p.keyframe, duration: self.rate.den as u32, composition_offset: (p.pts - p.dts) as i32 })
            .collect()
    }
}

impl VideoEncoder for H264Encoder {
    fn sample_entry(&self) -> SampleEntry {
        let cfg = assembly_isobmff::AvcConfig::parse(&self.enc.avcc()).unwrap_or_else(|_| {
            let (sps, pps) = self.enc.sps_pps();
            assembly_isobmff::AvcConfig::new(vec![sps], vec![pps], 4)
        });
        let mut e = SampleEntry::avc(cfg, self.w as u16, self.h as u16);
        self.signal.apply_to(&mut e, false);
        e
    }
    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        match f.hdr {
            Some(rgb) => {
                let (kr, kb) = self.signal.kr_kb();
                rgbf_to_yuv420_8(rgb, f.width as usize, f.height as usize, kr, kb, &mut self.y, &mut self.u, &mut self.v)
            }
            None => rgba_to_yuv420_8(f.rgba, f.width as usize, f.height as usize, &mut self.y, &mut self.u, &mut self.v),
        }
        let cw = (f.width as usize).div_ceil(2);
        let frame = assembly_h264enc::YuvFrame { y: &self.y, u: &self.u, v: &self.v, y_stride: f.width as usize, uv_stride: cw };
        let ps = self.enc.try_encode(&frame, f.index as i64 * self.rate.den).map_err(|e| ExportError::Encode(e.to_string()))?;
        Ok(self.packets(ps))
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        let ps = self.enc.flush();
        Ok(self.packets(ps))
    }
    fn media_start(&self) -> Option<i64> {
        // With B-frames the first DTS is one frame before the first PTS.
        (self.enc.delay() > 0).then_some(self.rate.den)
    }
    fn pass_stats(&self) -> Option<assembly_h264enc::PassStats> {
        self.enc.pass_stats()
    }
}

/// BT.709 limited-range 8-bit 4:2:0 from straight RGBA8 (2×2 chroma average).
pub fn rgba_to_yuv420_8(rgba: &[u8], w: usize, h: usize, y: &mut Vec<u8>, u: &mut Vec<u8>, v: &mut Vec<u8>) {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    y.resize(w * h, 0);
    u.resize(cw * ch, 0);
    v.resize(cw * ch, 0);
    y.par_chunks_mut(w * 2).zip(u.par_chunks_mut(cw).zip(v.par_chunks_mut(cw))).enumerate().for_each(|(cy, (yr, (ur, vr)))| {
        let rows = yr.len() / w;
        let mut us = vec![0f32; cw];
        let mut vs = vec![0f32; cw];
        let mut cnt = vec![0f32; cw];
        for dy in 0..rows {
            let row = cy * 2 + dy;
            let src = &rgba[row * w * 4..(row + 1) * w * 4];
            for x in 0..w {
                let (r, g, b) = (src[x * 4] as f32 / 255.0, src[x * 4 + 1] as f32 / 255.0, src[x * 4 + 2] as f32 / 255.0);
                let yy = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                yr[dy * w + x] = (16.0 + 219.0 * yy).round().clamp(1.0, 254.0) as u8;
                us[x / 2] += (b - yy) / 1.8556;
                vs[x / 2] += (r - yy) / 1.5748;
                cnt[x / 2] += 1.0;
            }
        }
        for cx in 0..cw {
            ur[cx] = (128.0 + 224.0 * us[cx] / cnt[cx]).round().clamp(1.0, 254.0) as u8;
            vr[cx] = (128.0 + 224.0 * vs[cx] / cnt[cx]).round().clamp(1.0, 254.0) as u8;
        }
    });
}

/// Limited-range 8-bit 4:2:0 from encoded R'G'B' floats with matrix (Kr, Kb).
#[allow(clippy::too_many_arguments)]
pub fn rgbf_to_yuv420_8(rgb: &[f32], w: usize, h: usize, kr: f32, kb: f32, y: &mut Vec<u8>, u: &mut Vec<u8>, v: &mut Vec<u8>) {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let kg = 1.0 - kr - kb;
    let (sb, sr) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
    y.resize(w * h, 0);
    u.resize(cw * ch, 0);
    v.resize(cw * ch, 0);
    y.par_chunks_mut(w * 2).zip(u.par_chunks_mut(cw).zip(v.par_chunks_mut(cw))).enumerate().for_each(|(cy, (yr, (ur, vr)))| {
        let rows = yr.len() / w;
        let mut us = vec![0f32; cw];
        let mut vs = vec![0f32; cw];
        let mut cnt = vec![0f32; cw];
        for dy in 0..rows {
            let row = cy * 2 + dy;
            let src = &rgb[row * w * 3..(row + 1) * w * 3];
            for x in 0..w {
                let (r, g, b) = (src[x * 3], src[x * 3 + 1], src[x * 3 + 2]);
                let yy = kr * r + kg * g + kb * b;
                yr[dy * w + x] = (16.0 + 219.0 * yy).round().clamp(1.0, 254.0) as u8;
                us[x / 2] += (b - yy) / sb;
                vs[x / 2] += (r - yy) / sr;
                cnt[x / 2] += 1.0;
            }
        }
        for cx in 0..cw {
            ur[cx] = (128.0 + 224.0 * us[cx] / cnt[cx]).round().clamp(1.0, 254.0) as u8;
            vr[cx] = (128.0 + 224.0 * vs[cx] / cnt[cx]).round().clamp(1.0, 254.0) as u8;
        }
    });
}

/// Slices per H.264 picture: one per four macroblock rows. The encoder's default follows the core
/// count, which would make the stream (and every decoded picture) depend on the machine; this is
/// what it picks on a machine with enough cores.
pub(crate) fn h264_slices(height: u32) -> usize {
    (height.div_ceil(16) as usize).div_ceil(4).max(1)
}

fn h264_factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    if format != Format::H264 {
        return None;
    }
    let mut cfg = assembly_h264enc::EncoderConfig::new(w, h, rate.num as u32, rate.den as u32);
    // MXF carries the Annex B byte stream (ST 381-3) with in-band parameter sets
    cfg.format = if s.format.is_mxf() { assembly_h264enc::PacketFormat::AnnexB } else { assembly_h264enc::PacketFormat::LengthPrefixed };
    cfg.aud = s.format.is_mxf();
    cfg.keyint = s.keyframe_distance.filter(|k| *k > 0).unwrap_or_else(|| (rate.num as f64 / rate.den as f64 * 2.0).round().max(1.0) as u32);
    cfg.slices = h264_slices(h);
    let kbps = s.bitrate_kbps.max(100);
    let max = s.max_bitrate_kbps.filter(|m| *m >= kbps).unwrap_or_else(|| kbps.saturating_add(kbps / 2));
    cfg.rate = match s.bitrate_mode {
        BitrateMode::Cbr => assembly_h264enc::RateControl::Cbr { kbps },
        _ => assembly_h264enc::RateControl::Vbr { target_kbps: kbps, max_kbps: max },
    };
    cfg.pass = match &s.h264_pass {
        H264Pass::Single => assembly_h264enc::Pass::Single,
        H264Pass::First => assembly_h264enc::Pass::First,
        H264Pass::Second(st) => assembly_h264enc::Pass::Second(st.clone()),
    };
    cfg.profile = match s.h264_profile {
        H264Profile::Baseline => assembly_h264enc::Profile::Baseline,
        H264Profile::Main => assembly_h264enc::Profile::Main,
        H264Profile::High => assembly_h264enc::Profile::High,
    };
    cfg.level = s.h264_level;
    if let Some((n, d)) = s.pixel_aspect {
        cfg.sar = (n.clamp(1, 65535) as u16, d.clamp(1, 65535) as u16);
    }
    if s.signal.is_hdr() {
        cfg.color = assembly_h264enc::ColorConfig { primaries: s.signal.primaries, transfer: s.signal.transfer, matrix: s.signal.matrix, full_range: false };
        if s.signal.transfer == 16 {
            let md = assembly_isobmff::MasteringDisplay::bt2020(1000.0, 0.0001).to_bytes();
            let mut b = [0u8; 24];
            b.copy_from_slice(&md);
            cfg.mastering_display = Some(b);
            cfg.content_light = Some((0, 0));
        }
    }
    Some(
        assembly_h264enc::Encoder::new(cfg)
            .map(|enc| Box::new(H264Encoder { enc, w, h, rate, y: Vec::new(), u: Vec::new(), v: Vec::new(), signal: s.signal }) as Box<dyn VideoEncoder>)
            .map_err(|e| ExportError::Encode(e.to_string())),
    )
}

/// HEVC on the motion engine's pure-Rust encoder (`assembly-motion-hevcenc`): Main / Main 10 4:2:0, I and P
/// pictures in presentation order, the target bitrate as an average. The software fallback of the
/// hardware encoders (VideoToolbox on a Mac); the same file on every machine.
struct HevcEncoder {
    enc: assembly_motion_hevcenc::Encoder,
    w: u32,
    h: u32,
    rate: FrameRate,
    ten_bit: bool,
    y8: Vec<u8>,
    u8_: Vec<u8>,
    v8: Vec<u8>,
    y: Vec<u16>,
    u: Vec<u16>,
    v: Vec<u16>,
    signal: ColorSignal,
}

impl VideoEncoder for HevcEncoder {
    fn sample_entry(&self) -> SampleEntry {
        let cfg = assembly_isobmff::HevcConfig::parse(&self.enc.hvcc()).unwrap_or_default();
        let mut e = SampleEntry::hevc(cfg, self.w as u16, self.h as u16);
        self.signal.apply_to(&mut e, false);
        e
    }
    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        let (w, h) = (f.width as usize, f.height as usize);
        if self.ten_bit {
            rgba_to_yuv420_10(f.rgba, w, h, &mut self.y, &mut self.u, &mut self.v);
        } else {
            rgba_to_yuv420_8(f.rgba, w, h, &mut self.y8, &mut self.u8_, &mut self.v8);
            for (d, s) in [(&mut self.y, &self.y8), (&mut self.u, &self.u8_), (&mut self.v, &self.v8)] {
                d.clear();
                d.extend(s.iter().map(|v| u16::from(*v)));
            }
        }
        let frame = assembly_motion_hevcenc::Frame { y: &self.y, u: &self.u, v: &self.v, y_stride: w, uv_stride: w.div_ceil(2) };
        let p = self.enc.encode(&frame);
        Ok(vec![EncodedPacket { data: p.data, key: p.keyframe, duration: self.rate.den as u32, composition_offset: 0 }])
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        Ok(Vec::new())
    }
}

fn hevc_factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    if format != Format::Hevc {
        return None;
    }
    use assembly_motion_hevcenc as he;
    let mut cfg = he::EncoderConfig::new(w, h, rate.num as u32, rate.den as u32);
    cfg.profile = match s.hevc_profile {
        HevcProfile::Main => he::Profile::Main,
        HevcProfile::Main10 => he::Profile::Main10,
    };
    cfg.rate = he::RateControl::Bitrate { kbps: s.bitrate_kbps.max(100) };
    cfg.keyint = s.keyframe_distance.filter(|k| *k > 0).unwrap_or_else(|| (rate.num as f64 / rate.den as f64 * 2.0).round().max(1.0) as u32);
    let ten_bit = s.hevc_profile == HevcProfile::Main10;
    Some(
        he::Encoder::new(cfg)
            .map(|enc| {
                Box::new(HevcEncoder {
                    enc,
                    w,
                    h,
                    rate,
                    ten_bit,
                    y8: Vec::new(),
                    u8_: Vec::new(),
                    v8: Vec::new(),
                    y: Vec::new(),
                    u: Vec::new(),
                    v: Vec::new(),
                    signal: s.signal,
                }) as Box<dyn VideoEncoder>
            })
            .map_err(|e| ExportError::Encode(format!("HEVC: {e}"))),
    )
}

/// BT.709 limited-range 10-bit 4:2:0 from straight RGBA8 (2×2 chroma average): the 8-bit
/// converter's maths ([`rgba_to_yuv420_8`]) at four times the precision.
pub fn rgba_to_yuv420_10(rgba: &[u8], w: usize, h: usize, y: &mut Vec<u16>, u: &mut Vec<u16>, v: &mut Vec<u16>) {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    y.resize(w * h, 0);
    u.resize(cw * ch, 0);
    v.resize(cw * ch, 0);
    y.par_chunks_mut(w * 2).zip(u.par_chunks_mut(cw).zip(v.par_chunks_mut(cw))).enumerate().for_each(|(cy, (yr, (ur, vr)))| {
        let rows = yr.len() / w;
        let mut us = vec![0f32; cw];
        let mut vs = vec![0f32; cw];
        let mut cnt = vec![0f32; cw];
        for dy in 0..rows {
            let row = cy * 2 + dy;
            let src = &rgba[row * w * 4..(row + 1) * w * 4];
            for x in 0..w {
                let (r, g, b) = (src[x * 4] as f32 / 255.0, src[x * 4 + 1] as f32 / 255.0, src[x * 4 + 2] as f32 / 255.0);
                let yy = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                yr[dy * w + x] = (4.0 * (16.0 + 219.0 * yy)).round().clamp(4.0, 1019.0) as u16;
                us[x / 2] += (b - yy) / 1.8556;
                vs[x / 2] += (r - yy) / 1.5748;
                cnt[x / 2] += 1.0;
            }
        }
        for cx in 0..cw {
            ur[cx] = (4.0 * (128.0 + 224.0 * us[cx] / cnt[cx])).round().clamp(4.0, 1019.0) as u16;
            vr[cx] = (4.0 * (128.0 + 224.0 * vs[cx] / cnt[cx])).round().clamp(4.0, 1019.0) as u16;
        }
    });
}

/// The range to export (settings → In/Out → whole sequence).
pub fn export_range(project: &Project, seq: ItemId, settings: &ExportSettings) -> Result<TimeRange> {
    let q = project.sequence(seq).ok_or(ExportError::NoSequence)?;
    if let Some(r) = settings.range {
        return Ok(r);
    }
    let fd = q.settings.frame_rate.frame_duration();
    let a = q.mark_in.unwrap_or(Tick::ZERO);
    let b = q.mark_out.map(|o| o + fd).unwrap_or(q.duration());
    Ok(TimeRange::from_bounds(a, b.max(a + fd)))
}

/// Output frames `[f0, f1)` of `range` at `rate` (frame `f` is at `rate.tick_of(f)`): from the frame
/// on screen at the start, to the last frame the range covers at least half of. So a range given in
/// seconds that ends a hair into the next frame (5.5 s to 5.5334 s at 30 fps) is one frame, not
/// two; a non-empty range is at least one frame.
pub fn frame_span(rate: FrameRate, range: TimeRange) -> (i64, i64) {
    let f0 = rate.frame_at(range.start);
    let f1 = rate.frame_at(rate.snap_nearest(range.end()) - Tick(1)) + 1;
    (f0, if range.is_empty() { f0 } else { f1.max(f0 + 1) })
}

/// An in-memory writer that stays reachable after the encoder that owns a clone is dropped.
#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// AAC audio only (`.m4a`): planar samples through our AAC encoder into an MP4 audio file.
// ponytail: `isom` brand (not `M4A `); players accept it. Switch brands if a tool insists.
fn write_m4a(planar: &[Vec<f32>], sr: u32, settings: &ExportSettings) -> Result<Vec<u8>> {
    use assembly_isobmff::{Brand, Mp4Writer, TrackConfig, WriteSample, WriterOptions};
    let io = |e: assembly_isobmff::Error| ExportError::Io(e.to_string());
    let channels = planar.len().max(1) as u32;
    let mut enc = aac_factory(Format::Aac, sr, channels, settings).ok_or_else(|| ExportError::Unsupported("AAC encoder not available".into()))??;
    let mut opts = WriterOptions::new(Brand::Mp4);
    opts.metadata = settings.metadata.udta();
    let mut mux = Mp4Writer::new(std::io::Cursor::new(Vec::new()), opts).map_err(io)?;
    let mut cfg = TrackConfig::new(enc.sample_entry(), sr);
    cfg.media_start = Some(enc.priming() as i64);
    let at = mux.add_track(cfg).map_err(io)?;
    let fs = enc.frame_size();
    let mut aus = enc.encode(planar)?;
    aus.extend(enc.flush()?);
    for au in aus {
        mux.write_sample(at, WriteSample { data: &au, duration: fs, composition_offset: 0, is_sync: true }).map_err(io)?;
    }
    Ok(mux.finish().map_err(io)?.into_inner())
}

/// Encode straight sRGB RGBA8 pixels as a PNG file (thumbnails, previews).
pub fn encode_png(rgba: Vec<u8>, w: u32, h: u32) -> Result<Vec<u8>> {
    encode_still(Format::PngSequence, rgba, w, h)
}

/// Encode one still of an image sequence (also Export Frame).
pub fn encode_still(format: Format, rgba: Vec<u8>, w: u32, h: u32) -> Result<Vec<u8>> {
    let enc = |e: image::ImageError| ExportError::Encode(e.to_string());
    let mut out = std::io::Cursor::new(Vec::new());
    match format {
        Format::PngSequence => {
            image::ImageEncoder::write_image(image::codecs::png::PngEncoder::new(&mut out), &rgba, w, h, image::ExtendedColorType::Rgba8).map_err(enc)?
        }
        Format::TiffSequence | Format::BmpSequence => {
            let img = image::RgbaImage::from_raw(w, h, rgba).ok_or_else(|| ExportError::Encode("frame size".into()))?;
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            let f = if format == Format::TiffSequence { image::ImageFormat::Tiff } else { image::ImageFormat::Bmp };
            rgb.write_to(&mut out, f).map_err(enc)?
        }
        // a single JPEG still (Export Frame) or a JPEG sequence frame; Motion JPEG frames are the same codec
        Format::Mjpeg | Format::JpegSequence => {
            let img = image::RgbaImage::from_raw(w, h, rgba).ok_or_else(|| ExportError::Encode("frame size".into()))?;
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            image::ImageEncoder::write_image(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92), &rgb, w, h, image::ExtendedColorType::Rgb8)
                .map_err(enc)?
        }
        Format::TargaSequence => {
            image::ImageEncoder::write_image(image::codecs::tga::TgaEncoder::new(&mut out), &rgba, w, h, image::ExtendedColorType::Rgba8).map_err(enc)?
        }
        Format::DpxSequence => return encode_dpx(&rgba, w, h),
        _ => return Err(ExportError::Unsupported(format!("{} is not an image sequence", format.label()))),
    }
    Ok(out.into_inner())
}

/// One DPX still (SMPTE 268M, public spec): 2048-byte header, then 10-bit RGB packed "method A"
/// (one big-endian 32-bit word per pixel: R<<22 | G<<12 | B<<2), Rec. 709 transfer.
fn encode_dpx(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    const HEADER: usize = 2048;
    let pixels = (w as usize).checked_mul(h as usize).filter(|n| rgba.len() >= n * 4).ok_or_else(|| ExportError::Encode("frame size".into()))?;
    let size = HEADER + pixels * 4;
    let mut out = vec![0u8; HEADER];
    let put = |o: &mut Vec<u8>, at: usize, b: &[u8]| o[at..at + b.len()].copy_from_slice(b);
    put(&mut out, 0, b"SDPX");
    put(&mut out, 4, &(HEADER as u32).to_be_bytes());
    put(&mut out, 8, b"V2.0");
    put(&mut out, 16, &u32::try_from(size).unwrap_or(u32::MAX).to_be_bytes());
    put(&mut out, 20, &1u32.to_be_bytes()); // ditto key: new frame
    put(&mut out, 24, &1664u32.to_be_bytes()); // generic header: file + image + orientation
    put(&mut out, 28, &384u32.to_be_bytes()); // industry header: film + television
    put(&mut out, 160, b"Assembly Pro");
    put(&mut out, 660, &u32::MAX.to_be_bytes()); // not encrypted
    put(&mut out, 770, &1u16.to_be_bytes()); // one image element
    put(&mut out, 772, &w.to_be_bytes());
    put(&mut out, 776, &h.to_be_bytes());
    // image element 1 (72 bytes at 780)
    put(&mut out, 780 + 8, &1023u32.to_be_bytes()); // reference high code
    put(&mut out, 780 + 20, &[50, 6, 6, 10]); // descriptor RGB, transfer + colorimetry Rec. 709, 10-bit
    put(&mut out, 780 + 24, &1u16.to_be_bytes()); // packing: filled, method A
    put(&mut out, 780 + 28, &(HEADER as u32).to_be_bytes());
    out.reserve(pixels * 4);
    let ten = |v: u8| ((v as u32) << 2) | ((v as u32) >> 6);
    for px in rgba.chunks_exact(4).take(pixels) {
        out.extend_from_slice(&((ten(px[0]) << 22) | (ten(px[1]) << 12) | (ten(px[2]) << 2)).to_be_bytes());
    }
    Ok(out)
}

/// Run an export (blocking; call from a worker thread).
pub fn export(project: &Arc<Project>, seq: ItemId, settings: &ExportSettings, sources: &dyn SourceProvider, progress: &Progress) -> Result<Report> {
    settings.validate()?;
    // exact decoding for the whole export (see `Exporter`'s field: stepped exports hold it there)
    let _exact = assembly_media::cancel::exact_decoding();
    let _cpu = (settings.gpu == GpuMode::Off).then(assembly_media::cancel::cpu_rendering);
    if stepped(settings.format) {
        let mut ex = Exporter::new(project.clone(), seq, settings, progress)?;
        loop {
            match ex.step(sources, progress)? {
                Step::Progress => {}
                Step::Done(mut r) => {
                    if settings.metadata.sidecar {
                        let path = std::path::Path::new(&settings.path).with_extension("xmp").to_string_lossy().into_owned();
                        r.bytes += write_output(settings, &path, settings.metadata.xmp().into_bytes())?;
                        r.extra_files.push(path);
                    }
                    return Ok(r);
                }
                // only asynchronous (web) sources defer; a blocking export cannot wait for them
                Step::Pending => return Err(ExportError::Io("media data is still loading; run the export as a stepped job".into())),
            }
        }
    }
    let t0 = web_time::Instant::now();
    let range = export_range(project, seq, settings)?;
    let cancelled = || progress.cancel.load(Ordering::Relaxed);
    let batch = rayon::current_num_threads().clamp(2, 16) as i64;
    let (bytes, nframes) = match settings.format {
        Format::Wav | Format::Aiff | Format::Aac => {
            if cancelled() {
                return Err(ExportError::Cancelled);
            }
            if !settings.part_of_batch {
                progress.total.store(1, Ordering::Relaxed);
                progress.set_status(format!("Exporting audio ({})", settings.format.label()));
            }
            let mut a = audio_out::AudioOut::new(project.clone(), seq, settings, range)?;
            a.measure(settings, sources, &cancelled)?;
            if cancelled() {
                return Err(ExportError::Cancelled);
            }
            *progress.loudness.lock().unwrap_or_else(|e| e.into_inner()) = a.loudness;
            let planar = a.rest(sources)?.unwrap_or_else(|| vec![Vec::new(); a.channels]);
            if cancelled() {
                return Err(ExportError::Cancelled);
            }
            let inter = audio_out::interleave(&planar);
            let (ch, sr, bits) = (a.channels as u16, a.sr, settings.audio.bits);
            let data = match settings.format {
                Format::Wav => pcm::write_wav(&inter, ch, sr, bits),
                Format::Aac => write_m4a(&planar, sr, settings)?,
                _ => pcm::write_aiff(&inter, ch, sr, bits),
            };
            if cancelled() {
                return Err(ExportError::Cancelled);
            }
            let n = write_output(settings, &settings.path, data)?;
            progress.done.store(1, Ordering::Relaxed);
            (n, planar.first().map_or(0, Vec::len) as u64)
        }
        Format::PngSequence | Format::TiffSequence | Format::BmpSequence | Format::JpegSequence | Format::DpxSequence | Format::TargaSequence | Format::Gif => {
            let pipe = pipeline::Pipeline::new(project.clone(), seq, settings, false)?;
            let (f0, f1) = frame_span(pipe.rate, range);
            let count = (f1 - f0) as u64;
            let (w, h) = (pipe.w, pipe.h);
            if !settings.part_of_batch {
                progress.total.store(count, Ordering::Relaxed);
                progress.set_status(format!("Exporting {count} frames ({})", settings.format.label()));
            }
            let mut total = 0u64;
            let gif_buf = SharedBuf::default();
            let mut gif = if settings.format == Format::Gif {
                let mut enc = image::codecs::gif::GifEncoder::new_with_speed(gif_buf.clone(), 10);
                enc.set_repeat(image::codecs::gif::Repeat::Infinite).map_err(|e| ExportError::Encode(e.to_string()))?;
                Some(enc)
            } else {
                None
            };
            let delay = image::Delay::from_numer_denom_ms((1000 * pipe.rate.den) as u32, pipe.rate.num as u32);
            let render_frame = |fi| -> Result<Vec<u8>> {
                // Nested Rayon work may render another frame on this worker.
                let prior = assembly_media::pending::take();
                let rgba = pipe.frame(fi, sources).0;
                let this_pending = assembly_media::pending::take();
                if prior {
                    assembly_media::pending::mark();
                }
                if this_pending {
                    return Err(ExportError::MediaPending);
                }
                Ok(rgba)
            };
            let mut f = f0;
            while f < f1 {
                if cancelled() {
                    return Err(ExportError::Cancelled);
                }
                let end = (f + batch).min(f1);
                if let Some(enc) = gif.as_mut() {
                    let frames: Vec<Result<Vec<u8>>> = (f..end).into_par_iter().map(&render_frame).collect();
                    for rgba in frames {
                        if cancelled() {
                            return Err(ExportError::Cancelled);
                        }
                        let rgba = rgba?;
                        let img = image::RgbaImage::from_raw(w, h, rgba).ok_or_else(|| ExportError::Encode("frame".into()))?;
                        enc.encode_frame(image::Frame::from_parts(img, 0, 0, delay)).map_err(|e| ExportError::Encode(e.to_string()))?;
                    }
                } else {
                    let written: Vec<Result<u64>> = (f..end)
                        .into_par_iter()
                        .map(|fi| {
                            if cancelled() {
                                return Err(ExportError::Cancelled);
                            }
                            let data = encode_still(settings.format, render_frame(fi)?, w, h)?;
                            if cancelled() {
                                return Err(ExportError::Cancelled);
                            }
                            write_output(settings, &pcm::image_sequence_path(&settings.path, (fi - f0) as u64, count), data)
                        })
                        .collect();
                    for r in written {
                        total += r?;
                    }
                }
                if cancelled() {
                    return Err(ExportError::Cancelled);
                }
                progress.done.fetch_add((end - f) as u64, Ordering::Relaxed);
                f = end;
            }
            if let Some(enc) = gif {
                let buf = gif_buf.clone();
                drop(enc);
                let data = std::mem::take(&mut *buf.0.lock().unwrap_or_else(|e| e.into_inner()));
                if cancelled() {
                    return Err(ExportError::Cancelled);
                }
                total = write_output(settings, &settings.path, data)?;
            }
            (total, count)
        }
        Format::H264 | Format::Hevc | Format::ProRes | Format::DnxHr | Format::Mjpeg | Format::MxfOp1a | Format::MxfOpAtom => {
            // Handled by the stepped exporter above; reaching here would be a dispatch bug.
            return Err(ExportError::Unsupported(format!("{:?} must run as a stepped export", settings.format)));
        }
    };
    let secs = t0.elapsed().as_secs_f64();
    if !settings.part_of_batch {
        progress.finished.store(true, Ordering::Relaxed);
        progress.set_status(format!("Done in {secs:.1}s"));
    }
    Ok(Report {
        path: settings.path.clone(),
        frames: nframes,
        seconds: secs,
        bytes,
        render_fps: nframes as f64 / secs.max(1e-6),
        renderer: if settings.has_video() { "cpu".into() } else { String::new() },
        decode_ahead: None,
        extra_files: Vec::new(),
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod surround_tests;

#[cfg(test)]
mod mxf_tests;

#[cfg(test)]
mod determinism_tests;

#[cfg(test)]
mod gpu_tests;
