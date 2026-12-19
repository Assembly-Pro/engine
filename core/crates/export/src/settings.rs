//! Export settings beyond the basics: the Video / Audio / Multiplexer / Effects / Metadata
//! sections of Export mode, as plain serde data (every field has a default so older settings and
//! presets keep loading), plus the derived values (output size, rate, bitrate) and the estimated
//! file size.

use assembly_time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};

use crate::{ExportSettings, Format};

/// How the sequence picture is fitted into a different output frame size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scaling {
    /// Whole picture visible, black bars where the aspect ratios differ.
    #[default]
    ScaleToFit,
    /// Frame filled, the picture cropped where the aspect ratios differ.
    ScaleToFill,
    /// Frame filled, the picture distorted.
    StretchToFill,
}

/// Field order of the encoded video (interlaced: ProRes only; the other encoders are progressive).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldOrder {
    #[default]
    Progressive,
    UpperFirst,
    LowerFirst,
}

impl FieldOrder {
    pub fn label(self) -> &'static str {
        match self {
            FieldOrder::Progressive => "Progressive",
            FieldOrder::UpperFirst => "Upper First",
            FieldOrder::LowerFirst => "Lower First",
        }
    }
}

/// H.264 profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum H264Profile {
    Baseline,
    Main,
    #[default]
    High,
}

impl H264Profile {
    pub fn label(self) -> &'static str {
        match self {
            H264Profile::Baseline => "Baseline",
            H264Profile::Main => "Main",
            H264Profile::High => "High",
        }
    }
}

/// HEVC profile (4:2:0 both).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HevcProfile {
    /// 8-bit.
    #[default]
    Main,
    /// 10-bit.
    Main10,
}

impl HevcProfile {
    pub fn label(self) -> &'static str {
        match self {
            HevcProfile::Main => "Main",
            HevcProfile::Main10 => "Main 10",
        }
    }
}

/// Bitrate encoding of bitrate-driven codecs (H.264, HEVC; HEVC is one pass only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BitrateMode {
    /// Constant bitrate.
    Cbr,
    /// Variable bitrate, one pass.
    #[default]
    Vbr1Pass,
    /// Variable bitrate, two passes (the picture is rendered and analysed first).
    Vbr2Pass,
}

impl BitrateMode {
    pub fn label(self) -> &'static str {
        match self {
            BitrateMode::Cbr => "CBR",
            BitrateMode::Vbr1Pass => "VBR, 1 pass",
            BitrateMode::Vbr2Pass => "VBR, 2 pass",
        }
    }
}

/// Container of H.264 and HEVC exports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Multiplexer {
    #[default]
    Mp4,
    /// QuickTime.
    Mov,
}

/// Video codec of an MXF export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MxfVideoCodec {
    /// Avid DNxHR (VC-3, SMPTE ST 2019-4 mapping).
    #[default]
    Dnxhr,
    /// Apple ProRes (RDD 44 mapping).
    ProRes,
    /// H.264 long GOP (ST 381-3 byte-stream mapping).
    H264,
}

impl MxfVideoCodec {
    pub const ALL: [MxfVideoCodec; 3] = [MxfVideoCodec::Dnxhr, MxfVideoCodec::ProRes, MxfVideoCodec::H264];
    pub fn label(self) -> &'static str {
        match self {
            MxfVideoCodec::Dnxhr => "Avid DNxHR",
            MxfVideoCodec::ProRes => "Apple ProRes",
            MxfVideoCodec::H264 => "H.264",
        }
    }
    /// The export format whose encoder this codec uses.
    pub fn encoder_format(self) -> Format {
        match self {
            MxfVideoCodec::Dnxhr => Format::DnxHr,
            MxfVideoCodec::ProRes => Format::ProRes,
            MxfVideoCodec::H264 => Format::H264,
        }
    }
}

/// Audio codec. `Auto` = AAC in MP4, PCM in QuickTime / WAV / AIFF.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioCodec {
    #[default]
    Auto,
    Aac,
    Pcm,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub codec: AudioCodec,
    /// Output sample rate (None = the sequence's).
    pub sample_rate: Option<u32>,
    /// 1 (mono), 2 (stereo) or 6 (5.1: L, R, C, LFE, Ls, Rs).
    pub channels: u32,
    /// AAC bitrate.
    pub bitrate_kbps: u32,
    /// PCM sample size: 16 or 24.
    pub bits: u16,
    /// Output ceiling (dBTP): a transparent look-ahead true-peak limiter on the final mix keeps the
    /// exported audio at or under it, after AAC encoding too. `None` (JSON `null`) turns it off.
    pub true_peak_ceiling_dbtp: Option<f64>,
}

/// The default output ceiling: online delivery wants about -1 dBTP, so a lossy encode cannot clip.
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f64 = -1.0;
/// The output limiter holds its samples at its ceiling, but its gain ramps and that final clip put inter-sample peaks
/// back over it on loud transient mixes (a 171 s recipe mix: -0.78 dBTP from a -1.0 ceiling, 2026-12-03). It runs this
/// much under the ceiling asked for, so the delivered true peak stays at or under it.
pub const LIMITER_TRUE_PEAK_MARGIN_DB: f64 = 0.5;
/// Headroom the limiter keeps under the ceiling when the audio is AAC, for the encoder's own overshoot.
/// Measured worst case (a limited full-scale square wave; speech + music mixes overshoot less): 0.6 dB from
/// 96 kbps per channel up, 1 dB from 48, 2.6 dB below.
pub fn aac_true_peak_margin_db(bitrate_kbps: u32, channels: u32) -> f64 {
    match bitrate_kbps / channels.max(1) {
        96.. => 0.75,
        48.. => 1.5,
        _ => 3.0,
    }
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings {
            codec: AudioCodec::Auto,
            sample_rate: None,
            channels: 2,
            bitrate_kbps: 320,
            bits: 16,
            true_peak_ceiling_dbtp: Some(DEFAULT_TRUE_PEAK_CEILING_DBTP),
        }
    }
}

/// Where an overlay sits in the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Placement {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    #[default]
    BottomCenter,
    BottomRight,
}

impl Placement {
    pub const ALL: [Placement; 9] = [
        Placement::TopLeft,
        Placement::TopCenter,
        Placement::TopRight,
        Placement::CenterLeft,
        Placement::Center,
        Placement::CenterRight,
        Placement::BottomLeft,
        Placement::BottomCenter,
        Placement::BottomRight,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Placement::TopLeft => "Top Left",
            Placement::TopCenter => "Top Center",
            Placement::TopRight => "Top Right",
            Placement::CenterLeft => "Center Left",
            Placement::Center => "Center",
            Placement::CenterRight => "Center Right",
            Placement::BottomLeft => "Bottom Left",
            Placement::BottomCenter => "Bottom Center",
            Placement::BottomRight => "Bottom Right",
        }
    }
    /// (x, y) anchor fractions: 0 = left/top, 0.5 = centre, 1 = right/bottom.
    pub fn anchor(self) -> (f32, f32) {
        let i = Placement::ALL.iter().position(|p| *p == self).unwrap_or(7);
        ((i % 3) as f32 * 0.5, (i / 3) as f32 * 0.5)
    }
}

/// Export ▸ Effects ▸ Image Overlay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageOverlay {
    pub enabled: bool,
    /// PNG / JPEG file.
    pub path: String,
    pub placement: Placement,
    /// Offset in output pixels.
    pub offset: (f32, f32),
    /// Width as a percentage of the output width (the image keeps its aspect ratio).
    pub size_percent: f32,
    /// 0–100.
    pub opacity: f32,
}

impl Default for ImageOverlay {
    fn default() -> Self {
        ImageOverlay { enabled: false, path: String::new(), placement: Placement::TopRight, offset: (0.0, 0.0), size_percent: 15.0, opacity: 100.0 }
    }
}

/// Export ▸ Effects ▸ Name Overlay / Timecode Overlay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextOverlay {
    pub enabled: bool,
    /// Name overlay: the text (prefix + suffix in one). Timecode overlay: an optional prefix.
    pub text: String,
    pub placement: Placement,
    pub offset: (f32, f32),
    /// Text height as a percentage of the output height.
    pub size_percent: f32,
    /// 0–100 (the text and its backing box).
    pub opacity: f32,
}

impl Default for TextOverlay {
    fn default() -> Self {
        TextOverlay { enabled: false, text: String::new(), placement: Placement::BottomCenter, offset: (0.0, 0.0), size_percent: 5.0, opacity: 100.0 }
    }
}

/// Export ▸ Effects ▸ Video Limiter: keeps luma inside a legal range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoLimiter {
    pub enabled: bool,
    /// Luma floor and ceiling in percent of the video range (0 % = black, 100 % = white).
    pub min_percent: f32,
    pub max_percent: f32,
}

impl Default for VideoLimiter {
    fn default() -> Self {
        VideoLimiter { enabled: false, min_percent: 0.0, max_percent: 100.0 }
    }
}

/// Export ▸ Effects ▸ Loudness Normalization (ITU-R BS.1770-4 integrated loudness).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoudnessNormalization {
    pub enabled: bool,
    /// Target integrated loudness (LUFS).
    pub target_lufs: f64,
    /// True-peak ceiling (dBTP) enforced by a look-ahead limiter.
    pub true_peak_dbtp: f64,
    /// Measured loudness within ± this many LU of the target is left alone (0 = always normalize,
    /// the behaviour of settings saved before tolerance existed).
    pub tolerance_lu: f64,
}

impl Default for LoudnessNormalization {
    fn default() -> Self {
        LoudnessNormalization { enabled: false, target_lufs: -23.0, true_peak_dbtp: -2.0, tolerance_lu: 0.0 }
    }
}

/// Loudness Standard presets: (name, target LUFS, tolerance LU, max true peak dBTP). Values from the
/// public standards (EBU R128: -23 LUFS, -1 dBTP; ATSC A/85: -24 LKFS ±2 dB, -2 dBTP) and the
/// common podcast / streaming delivery targets.
pub const LOUDNESS_STANDARDS: [(&str, f64, f64, f64); 4] = [
    ("EBU R128", -23.0, 1.0, -1.0),
    ("ATSC A/85", -24.0, 2.0, -2.0),
    ("Streaming / Podcast (-16 LUFS)", -16.0, 1.0, -1.0),
    ("Streaming (-14 LUFS)", -14.0, 1.0, -1.0),
];

impl LoudnessNormalization {
    /// The gain (dB) normalization applies for a measured integrated loudness.
    pub fn gain_db(&self, measured_lufs: f64) -> f64 {
        let g = assembly_audio_dsp::normalize_gain_db(measured_lufs, self.target_lufs);
        if g.abs() <= self.tolerance_lu.max(0.0) { 0.0 } else { g }
    }

    /// The preset these values match, if any.
    pub fn standard(&self) -> Option<&'static str> {
        LOUDNESS_STANDARDS.iter().find(|p| (p.1, p.2, p.3) == (self.target_lufs, self.tolerance_lu, self.true_peak_dbtp)).map(|p| p.0)
    }

    /// Apply a preset by name; false (unchanged) for an unknown name.
    pub fn set_standard(&mut self, name: &str) -> bool {
        let Some(p) = LOUDNESS_STANDARDS.iter().find(|p| p.0 == name) else { return false };
        (self.target_lufs, self.tolerance_lu, self.true_peak_dbtp) = (p.1, p.2, p.3);
        true
    }
}

/// Export ▸ Effects ▸ colour grade Look / LUT (EXP-049): a LUT applied to the finished SDR picture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportLut {
    pub enabled: bool,
    /// `builtin:<id>` / `lib:<id>` (a built-in look or the project's LUT library, as colour grade
    /// stores them) or the path of a `.cube` / `.3dl` file.
    pub lut: String,
}

/// Export ▸ Effects.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportEffects {
    pub lut: ExportLut,
    pub image_overlay: ImageOverlay,
    pub name_overlay: TextOverlay,
    pub timecode_overlay: TextOverlay,
    pub video_limiter: VideoLimiter,
    pub loudness: LoudnessNormalization,
}

impl ExportEffects {
    pub fn any_video(&self) -> bool {
        self.lut.enabled || self.image_overlay.enabled || self.name_overlay.enabled || self.timecode_overlay.enabled || self.video_limiter.enabled
    }
}

/// Export ▸ Metadata (written to the MP4 / QuickTime `udta`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportMetadata {
    pub title: String,
    pub creator: String,
    pub copyright: String,
    pub description: String,
    pub comment: String,
    /// Export ▸ Metadata ▸ Create Sidecar File: also write these fields to `<name>.xmp` next to
    /// the output.
    pub sidecar: bool,
}

impl ExportMetadata {
    /// The fields as an XMP packet (Dublin Core title / creator / rights / description, the
    /// comment as `xmpDM:logComment`, the creator tool).
    pub fn xmp(&self) -> String {
        fn esc(s: &str) -> String {
            s.trim().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
        }
        let alt = |tag: &str, v: &str| {
            if v.trim().is_empty() {
                String::new()
            } else {
                format!("   <dc:{tag}><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:{tag}>\n", esc(v))
            }
        };
        let mut body = alt("title", &self.title);
        if !self.creator.trim().is_empty() {
            body += &format!("   <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>\n", esc(&self.creator));
        }
        body += &alt("rights", &self.copyright);
        body += &alt("description", &self.description);
        if !self.comment.trim().is_empty() {
            body += &format!("   <xmpDM:logComment>{}</xmpDM:logComment>\n", esc(&self.comment));
        }
        format!(
            "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:xmpDM=\"http://ns.adobe.com/xmp/1.0/DynamicMedia/\">\n   <xmp:CreatorTool>Assembly Pro {}</xmp:CreatorTool>\n{body}  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>\n",
            env!("CARGO_PKG_VERSION")
        )
    }
    /// `udta` items (QuickTime `©xxx` keys) plus the encoder name.
    pub fn udta(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> =
            [("©nam", &self.title), ("©ART", &self.creator), ("©cpy", &self.copyright), ("©des", &self.description), ("©cmt", &self.comment)]
                .into_iter()
                .filter(|(_, s)| !s.trim().is_empty())
                .map(|(k, s)| (k.to_string(), s.trim().to_string()))
                .collect();
        v.push(("©too".into(), format!("Assembly Pro {}", env!("CARGO_PKG_VERSION"))));
        v
    }
}

/// Values derived from settings + sequence at export time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resolved {
    /// Output frame size (even for chroma-subsampled codecs).
    pub width: u32,
    pub height: u32,
    pub rate: FrameRate,
    pub sample_rate: u32,
    pub channels: u32,
    /// Video target / max bitrate (kbps) for bitrate-driven codecs.
    pub target_kbps: u32,
    pub max_kbps: u32,
    /// Keyframe distance (frames).
    pub keyint: u32,
}

impl ExportSettings {
    /// The format whose video encoder runs: the MXF video codec for MXF exports, else the format.
    pub fn video_format(&self) -> Format {
        if self.format.is_mxf() { self.mxf_video_codec.encoder_format() } else { self.format }
    }

    /// Whether the output is a numbered image sequence.
    pub fn is_image_sequence(&self) -> bool {
        matches!(
            self.format,
            Format::PngSequence | Format::TiffSequence | Format::BmpSequence | Format::JpegSequence | Format::DpxSequence | Format::TargaSequence
        )
    }

    /// Output size, rate, audio format and bitrate for a sequence of `seq_w`×`seq_h` at `seq_rate`.
    pub fn resolve(&self, seq_w: u32, seq_h: u32, seq_rate: FrameRate, seq_sr: u32) -> Resolved {
        let (mut w, mut h) = match self.frame_size {
            Some((w, h)) => (w.max(2), h.max(2)),
            None => (((seq_w as f32 * self.scale).round() as u32).max(2), ((seq_h as f32 * self.scale).round() as u32).max(2)),
        };
        if !self.is_image_sequence() && self.format != Format::Gif {
            w &= !1;
            h &= !1;
        }
        let rate = self.frame_rate.filter(|r| r.num > 0 && r.den > 0).unwrap_or(seq_rate);
        let fps = rate.num as f64 / rate.den as f64;
        let target = match self.adaptive_bitrate {
            Some(bpp) if bpp > 0.0 => ((w as f64 * h as f64 * fps * bpp as f64) / 1000.0).round() as u32,
            _ => self.bitrate_kbps,
        }
        .max(100);
        let max = match self.bitrate_mode {
            BitrateMode::Cbr => target,
            _ => self.max_bitrate_kbps.filter(|m| *m >= target).unwrap_or_else(|| target.saturating_add(target / 2)),
        };
        let keyint = self.keyframe_distance.filter(|k| *k > 0).unwrap_or_else(|| (fps * 2.0).round().max(1.0) as u32);
        let channels = match self.audio.channels {
            0 | 1 => 1,
            6.. => 6,
            _ => 2,
        };
        Resolved {
            width: w,
            height: h,
            rate,
            sample_rate: self.audio.sample_rate.filter(|r| (8000..=192_000).contains(r)).unwrap_or(seq_sr),
            channels,
            target_kbps: target,
            max_kbps: max,
            keyint,
        }
    }

    /// The audio codec actually used.
    pub fn audio_codec(&self) -> AudioCodec {
        match (self.format, self.audio.codec) {
            (Format::Wav | Format::Aiff | Format::MxfOp1a | Format::MxfOpAtom, _) => AudioCodec::Pcm,
            (Format::Aac, _) => AudioCodec::Aac,
            (f, _) if f.uses_multiplexer() && self.multiplexer == Multiplexer::Mp4 => AudioCodec::Aac,
            (f, AudioCodec::Auto) if f.uses_multiplexer() => AudioCodec::Aac,
            (_, AudioCodec::Auto) => AudioCodec::Pcm,
            (_, c) => c,
        }
    }

    /// The true-peak ceiling the export holds its audio to (dBTP): the output ceiling, or Loudness
    /// Normalization's when that is on and lower; `None` = no limiter on the output.
    pub fn true_peak_ceiling_dbtp(&self) -> Option<f64> {
        let ln = &self.effects.loudness;
        [self.audio.true_peak_ceiling_dbtp, ln.enabled.then_some(ln.true_peak_dbtp)].into_iter().flatten().filter(|v| v.is_finite()).reduce(f64::min)
    }

    /// The ceiling the output limiter runs at (dBTP): [`Self::true_peak_ceiling_dbtp`] less
    /// [`LIMITER_TRUE_PEAK_MARGIN_DB`] (the limiter's own inter-sample overshoot) and, for AAC, the encoder margin.
    pub fn limiter_ceiling_dbtp(&self) -> Option<f64> {
        let aac = if self.audio_codec() == AudioCodec::Aac { aac_true_peak_margin_db(self.audio.bitrate_kbps, self.audio.channels) } else { 0.0 };
        let margin = LIMITER_TRUE_PEAK_MARGIN_DB + aac;
        self.true_peak_ceiling_dbtp().map(|c| (c - margin).clamp(-24.0, 0.0))
    }

    /// Whether the format carries audio at all.
    pub fn has_audio(&self) -> bool {
        self.include_audio && !self.is_image_sequence() && self.format != Format::Gif
    }

    /// Whether the format carries video.
    pub fn has_video(&self) -> bool {
        !matches!(self.format, Format::Wav | Format::Aiff | Format::Aac)
    }

    /// File extension of the output.
    pub fn extension(&self) -> &'static str {
        if self.format.uses_multiplexer() && self.multiplexer == Multiplexer::Mov { "mov" } else { self.format.extension() }
    }

    /// Estimated output size in bytes for `duration` of a sequence (`seq_w`×`seq_h` at `seq_rate`).
    pub fn estimate_bytes(&self, seq_w: u32, seq_h: u32, seq_rate: FrameRate, seq_sr: u32, duration: Tick) -> u64 {
        let r = self.resolve(seq_w, seq_h, seq_rate, seq_sr);
        let secs = duration.seconds().max(0.0);
        let fps = r.rate.num as f64 / r.rate.den as f64;
        let px = r.width as f64 * r.height as f64;
        let video_bps = match self.video_format() {
            Format::H264 | Format::Hevc => r.target_kbps as f64 * 1000.0,
            Format::ProRes => crate::prores_profile(&self.prores_profile).nominal_mbps_1080p30() * 1e6 * px / (1920.0 * 1080.0) * fps / 29.97,
            Format::DnxHr => {
                // nominal 1080p29.97 data rates of the DNxHR profiles (Mb/s)
                let mbps = match self.dnx_profile.to_ascii_lowercase().as_str() {
                    "lb" => 45.0,
                    "sq" => 145.0,
                    "hqx" => 220.0,
                    "444" => 440.0,
                    _ => 220.0,
                };
                mbps * 1e6 * px / (1920.0 * 1080.0) * fps / 29.97
            }
            Format::Mjpeg | Format::JpegSequence => px * 8.0 * (0.4 + self.quality as f64 / 100.0 * 2.0) * fps / 8.0,
            Format::PngSequence => px * 4.0 * 0.45 * 8.0 * fps,
            Format::TiffSequence | Format::BmpSequence => px * if self.format == Format::BmpSequence { 3.0 } else { 4.0 } * 8.0 * fps,
            Format::DpxSequence | Format::TargaSequence => px * 4.0 * 8.0 * fps,
            Format::Gif => px * 0.6 * 8.0 * fps,
            Format::Wav | Format::Aiff | Format::Aac | Format::MxfOp1a | Format::MxfOpAtom => 0.0,
        };
        let audio_bps = if self.has_audio() || !self.has_video() {
            match self.audio_codec() {
                AudioCodec::Aac => self.audio.bitrate_kbps as f64 * 1000.0,
                _ => r.sample_rate as f64 * r.channels as f64 * if self.audio.bits >= 24 { 24.0 } else { 16.0 },
            }
        } else {
            0.0
        };
        ((video_bps + audio_bps) * secs / 8.0).round() as u64
    }
}

/// The Export-mode Summary panel: one line each for the output video, audio and format.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Summary {
    pub format: String,
    pub video: String,
    pub audio: String,
    pub estimated_bytes: u64,
    pub estimated_size: String,
}

impl ExportSettings {
    /// Summary lines for a sequence of `seq_w`×`seq_h` at `seq_rate` / `seq_sr` exporting `duration`.
    pub fn summary(&self, seq_w: u32, seq_h: u32, seq_rate: FrameRate, seq_sr: u32, duration: Tick) -> Summary {
        let r = self.resolve(seq_w, seq_h, seq_rate, seq_sr);
        let mbps = |k: u32| format!("{:.2} Mbps", k as f64 / 1000.0);
        let video = if !self.has_video() {
            "No video".to_string()
        } else {
            let par = self.pixel_aspect.map(|(n, d)| format!("{:.2}", n.max(1) as f64 / d.max(1) as f64)).unwrap_or_else(|| "1.0".into());
            let mut v = format!("{}x{} ({par}), {} fps, {}", r.width, r.height, r.rate.label(), self.field_order.label());
            match self.video_format() {
                Format::H264 => {
                    v += &format!(
                        ", {} {}, {}",
                        self.h264_profile.label(),
                        self.h264_level.map(|l| format!("L{}.{}", l / 10, l % 10)).unwrap_or_else(|| "auto level".into()),
                        self.bitrate_mode.label()
                    );
                    v += &match self.bitrate_mode {
                        BitrateMode::Cbr => format!(", {}", mbps(r.target_kbps)),
                        _ => format!(", Target {}, Max {}", mbps(r.target_kbps), mbps(r.max_kbps)),
                    };
                    v += &format!(", keyframe every {} frames", r.keyint);
                }
                Format::Hevc => {
                    v += &format!(", {}, {}", self.hevc_profile.label(), self.bitrate_mode.label());
                    v += &match self.bitrate_mode {
                        BitrateMode::Cbr => format!(", {}", mbps(r.target_kbps)),
                        _ => format!(", Target {}", mbps(r.target_kbps)),
                    };
                    v += &format!(", keyframe every {} frames", r.keyint);
                }
                Format::ProRes => {
                    use assembly_prores::Profile;
                    v += match crate::prores_profile(&self.prores_profile) {
                        Profile::Proxy => ", ProRes 422 Proxy",
                        Profile::Lt => ", ProRes 422 LT",
                        Profile::Standard => ", ProRes 422",
                        _ => ", ProRes 422 HQ",
                    }
                }
                Format::DnxHr => v += &format!(", DNxHR {}", if self.dnx_profile.is_empty() { "HQ".into() } else { self.dnx_profile.to_ascii_uppercase() }),
                Format::Mjpeg => v += &format!(", quality {}", self.quality),
                _ => {}
            }
            v
        };
        let audio = if self.has_audio() || !self.has_video() {
            let ch = match r.channels {
                1 => "Mono",
                6 => "5.1",
                _ => "Stereo",
            };
            match self.audio_codec() {
                AudioCodec::Aac => format!("AAC, {} kbps, {} Hz, {ch}", self.audio.bitrate_kbps, r.sample_rate),
                _ => format!("Uncompressed {}-bit PCM, {} Hz, {ch}", if self.audio.bits >= 24 { 24 } else { 16 }, r.sample_rate),
            }
        } else {
            "No audio".to_string()
        };
        let container = match self.format {
            f if f.uses_multiplexer() && self.multiplexer == Multiplexer::Mov => "QuickTime",
            Format::H264 | Format::Hevc => "MP4",
            Format::ProRes | Format::DnxHr | Format::Mjpeg => "QuickTime",
            Format::MxfOp1a | Format::MxfOpAtom => self.mxf_video_codec.label(),
            Format::PngSequence | Format::TiffSequence | Format::BmpSequence | Format::JpegSequence | Format::DpxSequence | Format::TargaSequence => {
                "Image sequence"
            }
            _ => "",
        };
        let format = if container.is_empty() { self.format.label().to_string() } else { format!("{} ({container})", self.format.label()) };
        let estimated_bytes = self.estimate_bytes(seq_w, seq_h, seq_rate, seq_sr, duration);
        Summary { format, video, audio, estimated_bytes, estimated_size: format_bytes(estimated_bytes) }
    }
}

/// `1.2 GB`, `350 MB`, `12 KB`.
pub fn format_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.0))
    }
}
